//! Safe extraction for `.zip`, `.7z`, and `.rar` archive sets (including multi-volume sets).

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use observerdl_core::sanitize::{
    resolve_safe_child_path, sanitize_filename, to_windows_long_path,
};
use sevenz_rust2::{ArchiveReader, Password};
use thiserror::Error;
use unrar::error::{Code as RarCode, UnrarError};
use zip::ZipArchive;
use zip::result::ZipError;

use super::detect::{ArchiveKind, ArchiveSet};

/// Errors returned while validating or extracting an archive set.
#[derive(Debug, Error)]
pub enum ArchiveError {
    #[error("archive requires a password")]
    PasswordRequired,
    #[error("wrong archive password")]
    WrongPassword,
    #[error("archive is missing volume(s): {0:?}")]
    IncompleteVolumes(Vec<String>),
    #[error("unsafe path in archive: {0}")]
    PathTraversal(String),
    #[error("corrupt or unsupported archive: {0}")]
    Corrupt(String),
    #[error("i/o error: {0}")]
    Io(String),
}

/// Options controlling archive extraction behavior.
#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub dest_dir: PathBuf,
    pub password: Option<String>,
    pub delete_archives_after_extract: bool,
}

/// Summary of a successful archive extraction.
#[derive(Debug, Clone)]
pub struct ExtractResult {
    pub output_dir: PathBuf,
    pub extracted_files: Vec<PathBuf>,
    pub deleted_volumes: Vec<PathBuf>,
}

struct VolumeSegment {
    file: File,
    start: u64,
    end: u64,
    cursor: u64,
}

/// Sequential `Read + Seek` reader concatenating split archive volumes (`.001`, `.002`, ...).
struct MultiVolumeReader {
    segments: Vec<VolumeSegment>,
    total_len: u64,
    pos: u64,
}

impl MultiVolumeReader {
    fn open(volumes: &[PathBuf]) -> Result<Self, ArchiveError> {
        let mut segments = Vec::with_capacity(volumes.len());
        let mut offset = 0u64;

        for path in volumes {
            let long_path = to_windows_long_path(path);
            let file = File::open(&long_path).map_err(|e| {
                ArchiveError::Io(format!("failed to open volume {}: {e}", path.display()))
            })?;
            let len = file
                .metadata()
                .map_err(|e| {
                    ArchiveError::Io(format!("failed to stat volume {}: {e}", path.display()))
                })?
                .len();
            let end = offset.saturating_add(len);
            segments.push(VolumeSegment {
                file,
                start: offset,
                end,
                cursor: 0,
            });
            offset = end;
        }

        Ok(Self {
            segments,
            total_len: offset,
            pos: 0,
        })
    }
}

impl Seek for MultiVolumeReader {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let new_pos = match style {
            SeekFrom::Start(off) => Some(off),
            SeekFrom::End(delta) => self.total_len.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        };
        let Some(pos) = new_pos else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek before start of multi-volume stream",
            ));
        };
        self.pos = pos;
        Ok(pos)
    }
}

impl Read for MultiVolumeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total_len {
            return Ok(0);
        }

        let seg_idx = self.segments.partition_point(|seg| seg.end <= self.pos);
        let Some(seg) = self.segments.get_mut(seg_idx) else {
            return Ok(0);
        };

        let offset_in_seg = self.pos - seg.start;
        if seg.cursor != offset_in_seg {
            seg.file.seek(SeekFrom::Start(offset_in_seg))?;
            seg.cursor = offset_in_seg;
        }

        let avail = usize::try_from(seg.end - self.pos).unwrap_or(usize::MAX);
        let to_read = buf.len().min(avail);
        let read = seg.file.read(&mut buf[..to_read])?;
        seg.cursor += read as u64;
        self.pos += read as u64;
        Ok(read)
    }
}

#[derive(Debug, Clone)]
struct ValidatedEntry {
    segments: Vec<String>,
    is_dir: bool,
}

impl ValidatedEntry {
    fn normalized_rel(&self) -> String {
        self.segments.join("/")
    }
}

fn has_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn validate_entry_path(
    raw_name: &str,
    is_dir: bool,
    is_symlink: bool,
    probe_base: &Path,
) -> Result<Option<ValidatedEntry>, ArchiveError> {
    if is_symlink {
        return Err(ArchiveError::PathTraversal(format!(
            "symlink entries are not allowed: {raw_name}"
        )));
    }
    if raw_name.contains('\0') {
        return Err(ArchiveError::PathTraversal(format!(
            "NUL byte in entry path: {raw_name}"
        )));
    }
    if raw_name.starts_with('/') || raw_name.starts_with('\\') || has_windows_drive_prefix(raw_name)
    {
        return Err(ArchiveError::PathTraversal(raw_name.to_string()));
    }

    let mut segments = Vec::new();
    for part in raw_name.split(['/', '\\']) {
        if part == ".." {
            return Err(ArchiveError::PathTraversal(raw_name.to_string()));
        }
        if part.is_empty() || part == "." {
            continue;
        }
        segments.push(part.to_string());
    }

    if segments.is_empty() {
        if is_dir {
            return Ok(None);
        }
        return Err(ArchiveError::PathTraversal(raw_name.to_string()));
    }

    let rel = segments.join("/");
    resolve_safe_child_path(probe_base, &rel)
        .map_err(|_| ArchiveError::PathTraversal(raw_name.to_string()))?;

    Ok(Some(ValidatedEntry { segments, is_dir }))
}

struct ExtractionPlan {
    extract_root: PathBuf,
    output_dir: PathBuf,
}

fn plan_destination(dest_dir: &Path, stem: &str, entries: &[Option<ValidatedEntry>]) -> ExtractionPlan {
    let mut single_top_dir: Option<String> = None;
    let mut use_single_top_dir = false;

    for entry in entries.iter().flatten() {
        // Any loose root-level file disables top-dir unwrapping.
        if !entry.is_dir && entry.segments.len() == 1 {
            use_single_top_dir = false;
            break;
        }
        let top = &entry.segments[0];
        match &single_top_dir {
            None => {
                single_top_dir = Some(top.clone());
                use_single_top_dir = true;
            }
            Some(existing) if existing == top => {}
            Some(_) => {
                use_single_top_dir = false;
                break;
            }
        }
    }

    match (use_single_top_dir, single_top_dir) {
        (true, Some(top)) => ExtractionPlan {
            extract_root: dest_dir.to_path_buf(),
            output_dir: dest_dir.join(sanitize_filename(&top)),
        },
        _ => {
            let sub = dest_dir.join(sanitize_filename(stem));
            ExtractionPlan {
                extract_root: sub.clone(),
                output_dir: sub,
            }
        }
    }
}

fn create_dir_all_long(path: &Path) -> Result<(), ArchiveError> {
    fs::create_dir_all(to_windows_long_path(path))
        .map_err(|e| ArchiveError::Io(format!("failed to create directory {}: {e}", path.display())))
}

fn map_zip_error(err: ZipError, had_password: bool) -> ArchiveError {
    match err {
        ZipError::InvalidPassword => {
            if had_password {
                ArchiveError::WrongPassword
            } else {
                ArchiveError::PasswordRequired
            }
        }
        ZipError::UnsupportedArchive(msg) if msg == ZipError::PASSWORD_REQUIRED => {
            ArchiveError::PasswordRequired
        }
        ZipError::Io(e) => ArchiveError::Io(e.to_string()),
        ZipError::InvalidArchive(msg) => ArchiveError::Corrupt(msg.to_string()),
        ZipError::UnsupportedArchive(msg) => ArchiveError::Corrupt(msg.to_string()),
        other => ArchiveError::Corrupt(other.to_string()),
    }
}

fn extract_zip(set: &ArchiveSet, opts: &ExtractOptions) -> Result<ExtractResult, ArchiveError> {
    let reader = MultiVolumeReader::open(&set.all_volumes)?;
    let mut archive =
        ZipArchive::new(reader).map_err(|e| map_zip_error(e, opts.password.is_some()))?;

    // Pass 1: validate every entry BEFORE writing any file to disk.
    let mut validated = Vec::with_capacity(archive.len());
    let mut any_encrypted = false;
    for idx in 0..archive.len() {
        let entry = archive
            .by_index_data(idx)
            .map_err(|e| map_zip_error(e, opts.password.is_some()))?;
        if entry.encrypted() && !entry.is_dir() {
            any_encrypted = true;
        }
        let raw_name = entry
            .name()
            .map_err(|e| map_zip_error(e, opts.password.is_some()))?;
        let parsed = validate_entry_path(
            &raw_name,
            entry.is_dir(),
            entry.is_symlink(),
            &opts.dest_dir,
        )?;
        validated.push(parsed);
    }

    if any_encrypted && opts.password.is_none() {
        return Err(ArchiveError::PasswordRequired);
    }

    let plan = plan_destination(&opts.dest_dir, &set.stem, &validated);
    create_dir_all_long(&plan.output_dir)?;

    let mut extracted_files = Vec::new();
    for (idx, parsed_opt) in validated.into_iter().enumerate() {
        let Some(parsed) = parsed_opt else {
            continue;
        };
        let target = resolve_safe_child_path(&plan.extract_root, &parsed.normalized_rel())
            .map_err(|e| ArchiveError::PathTraversal(e.to_string()))?;

        if parsed.is_dir {
            create_dir_all_long(&target)?;
            continue;
        }

        if let Some(parent) = target.parent() {
            create_dir_all_long(parent)?;
        }

        let is_encrypted = archive
            .by_index_data(idx)
            .map_err(|e| map_zip_error(e, opts.password.is_some()))?
            .encrypted();

        let mut zfile = match (&opts.password, is_encrypted) {
            (Some(pw), true) => archive
                .by_index_decrypt(idx, pw.as_bytes())
                .map_err(|e| map_zip_error(e, true))?,
            (None, true) => return Err(ArchiveError::PasswordRequired),
            _ => archive
                .by_index(idx)
                .map_err(|e| map_zip_error(e, opts.password.is_some()))?,
        };

        let target_long = to_windows_long_path(&target);
        let mut out = File::create(&target_long).map_err(|e| {
            ArchiveError::Io(format!("failed to create {}: {e}", target.display()))
        })?;

        if let Err(err) = io::copy(&mut zfile, &mut out) {
            drop(out);
            let _ = fs::remove_file(&target_long);
            if is_encrypted && err.kind() == io::ErrorKind::InvalidData {
                return Err(ArchiveError::WrongPassword);
            }
            return Err(ArchiveError::Io(format!(
                "failed to extract {}: {err}",
                target.display()
            )));
        }

        extracted_files.push(target);
    }

    Ok(ExtractResult {
        output_dir: plan.output_dir,
        extracted_files,
        deleted_volumes: Vec::new(),
    })
}

fn is_7z_symlink(entry: &sevenz_rust2::ArchiveEntry) -> bool {
    if !entry.has_windows_attributes {
        return false;
    }
    let attrs = entry.windows_attributes;
    let is_reparse_point = (attrs & 0x0400) != 0;
    let is_unix_symlink = (attrs & 0x8000) != 0 && ((attrs >> 16) & 0xF000) == 0xA000;
    is_reparse_point || is_unix_symlink
}

fn map_7z_error(
    err: sevenz_rust2::Error,
    had_password: bool,
    encrypted_context: bool,
) -> ArchiveError {
    match err {
        sevenz_rust2::Error::PasswordRequired => ArchiveError::PasswordRequired,
        sevenz_rust2::Error::MaybeBadPassword(inner) => {
            if encrypted_context {
                if had_password {
                    ArchiveError::WrongPassword
                } else {
                    ArchiveError::PasswordRequired
                }
            } else {
                ArchiveError::Corrupt(format!("7z decompression failed: {inner}"))
            }
        }
        sevenz_rust2::Error::ChecksumVerificationFailed
        | sevenz_rust2::Error::BadTerminatedStreamsInfo(_)
        | sevenz_rust2::Error::BadTerminatedUnpackInfo
        | sevenz_rust2::Error::BadTerminatedPackInfo(_)
        | sevenz_rust2::Error::BadTerminatedSubStreamsInfo
        | sevenz_rust2::Error::BadTerminatedHeader(_)
        | sevenz_rust2::Error::Other(_)
            if had_password && encrypted_context =>
        {
            ArchiveError::WrongPassword
        }
        sevenz_rust2::Error::Io(e, msg) => {
            if had_password
                && encrypted_context
                && matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
                )
            {
                return ArchiveError::WrongPassword;
            }
            if msg.is_empty() {
                ArchiveError::Io(e.to_string())
            } else {
                ArchiveError::Io(format!("{msg}: {e}"))
            }
        }
        sevenz_rust2::Error::FileOpen(e, path) => ArchiveError::Io(format!("{path}: {e}")),
        other => ArchiveError::Corrupt(other.to_string()),
    }
}

fn sevenz_header_requires_password(volumes: &[PathBuf]) -> bool {
    let Ok(probe_reader) = MultiVolumeReader::open(volumes) else {
        return false;
    };
    matches!(
        ArchiveReader::new(probe_reader, Password::empty()),
        Err(sevenz_rust2::Error::PasswordRequired)
    )
}

fn extract_7z(set: &ArchiveSet, opts: &ExtractOptions) -> Result<ExtractResult, ArchiveError> {
    let reader = MultiVolumeReader::open(&set.all_volumes)?;
    let had_password = opts.password.is_some();
    let password = match &opts.password {
        Some(pw) => Password::from(pw.as_str()),
        None => Password::empty(),
    };

    let mut archive_reader = match ArchiveReader::new(reader, password) {
        Ok(r) => r,
        Err(e) => {
            let encrypted_header = sevenz_header_requires_password(&set.all_volumes);
            return Err(map_7z_error(e, had_password, encrypted_header));
        }
    };

    // Pass 1: validate every entry BEFORE writing any file.
    let mut validated = Vec::with_capacity(archive_reader.archive().files.len());
    let mut any_encrypted = false;
    for (idx, entry) in archive_reader.archive().files.iter().enumerate() {
        if !entry.is_directory() && archive_reader.archive().is_file_encrypted(idx) {
            any_encrypted = true;
            if !had_password {
                return Err(ArchiveError::PasswordRequired);
            }
        }
        let parsed = validate_entry_path(
            entry.name(),
            entry.is_directory(),
            is_7z_symlink(entry),
            &opts.dest_dir,
        )?;
        validated.push(parsed);
    }

    let plan = plan_destination(&opts.dest_dir, &set.stem, &validated);
    create_dir_all_long(&plan.output_dir)?;

    let mut extracted_files = Vec::new();
    let mut io_err: Option<ArchiveError> = None;

    let res = archive_reader.for_each_entries(|entry, data| {
        if entry.is_anti_item() {
            return Ok(true);
        }
        let parsed_res = validate_entry_path(
            entry.name(),
            entry.is_directory(),
            is_7z_symlink(entry),
            &opts.dest_dir,
        );
        let parsed = match parsed_res {
            Ok(Some(p)) => p,
            Ok(None) => return Ok(true),
            Err(e) => {
                io_err = Some(e);
                return Err(sevenz_rust2::Error::Other("aborted on unsafe path".into()));
            }
        };

        let target = match resolve_safe_child_path(&plan.extract_root, &parsed.normalized_rel()) {
            Ok(p) => p,
            Err(e) => {
                io_err = Some(ArchiveError::PathTraversal(e.to_string()));
                return Err(sevenz_rust2::Error::Other("aborted on unsafe path".into()));
            }
        };

        if entry.is_directory() {
            if let Err(e) = create_dir_all_long(&target) {
                io_err = Some(e);
                return Err(sevenz_rust2::Error::Other("aborted on dir creation".into()));
            }
            return Ok(true);
        }

        if let Some(parent) = target.parent() {
            if let Err(e) = create_dir_all_long(parent) {
                io_err = Some(e);
                return Err(sevenz_rust2::Error::Other("aborted on parent dir creation".into()));
            }
        }

        let target_long = to_windows_long_path(&target);
        let mut out = match File::create(&target_long) {
            Ok(f) => f,
            Err(e) => {
                io_err = Some(ArchiveError::Io(format!(
                    "failed to create {}: {e}",
                    target.display()
                )));
                return Err(sevenz_rust2::Error::Other("aborted on file creation".into()));
            }
        };

        use std::io::Write;
        let mut buf = [0u8; 64 * 1024];
        loop {
            match data.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Err(e) = out.write_all(&buf[..n]) {
                        drop(out);
                        let _ = fs::remove_file(&target_long);
                        io_err = Some(ArchiveError::Io(format!(
                            "failed to write {}: {e}",
                            target.display()
                        )));
                        return Err(sevenz_rust2::Error::Other("aborted on file write".into()));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    drop(out);
                    let _ = fs::remove_file(&target_long);
                    return Err(sevenz_rust2::Error::Io(
                        e,
                        format!("extracting {}", target.display()).into(),
                    ));
                }
            }
        }

        extracted_files.push(target);
        Ok(true)
    });

    if let Some(err) = io_err {
        return Err(err);
    }
    res.map_err(|e| map_7z_error(e, had_password, any_encrypted))?;

    Ok(ExtractResult {
        output_dir: plan.output_dir,
        extracted_files,
        deleted_volumes: Vec::new(),
    })
}

fn is_rar_symlink(file_attr: u32) -> bool {
    let is_reparse_point = (file_attr & 0x0400) != 0;
    let is_unix_symlink = (file_attr & 0xF000) == 0xA000;
    is_reparse_point || is_unix_symlink
}

fn map_rar_error(err: UnrarError) -> ArchiveError {
    match err.code {
        RarCode::MissingPassword => ArchiveError::PasswordRequired,
        RarCode::BadPassword => ArchiveError::WrongPassword,
        RarCode::EOpen | RarCode::ECreate | RarCode::EClose | RarCode::ERead | RarCode::EWrite => {
            ArchiveError::Io(err.to_string())
        }
        _ => ArchiveError::Corrupt(err.to_string()),
    }
}

fn open_rar_archive<'a>(
    entry_volume: &'a Path,
    password: &'a Option<String>,
) -> unrar::Archive<'a> {
    match password {
        Some(pw) => unrar::Archive::with_password(entry_volume, pw),
        None => unrar::Archive::new(entry_volume),
    }
}

fn extract_rar(set: &ArchiveSet, opts: &ExtractOptions) -> Result<ExtractResult, ArchiveError> {
    let entry_long = to_windows_long_path(&set.entry_volume);

    // Pass 1: validate every entry BEFORE writing any file to disk.
    let mut validated = Vec::new();
    {
        let mut cursor = open_rar_archive(&entry_long, &opts.password)
            .open_for_listing()
            .map_err(map_rar_error)?;

        while let Some(next) = cursor.read_header().map_err(map_rar_error)? {
            let entry = next.entry();
            if entry.is_encrypted() && opts.password.is_none() {
                return Err(ArchiveError::PasswordRequired);
            }
            let raw_name = entry.filename.to_string_lossy();
            let parsed = validate_entry_path(
                &raw_name,
                entry.is_directory(),
                is_rar_symlink(entry.file_attr),
                &opts.dest_dir,
            )?;
            validated.push(parsed);
            cursor = next.skip().map_err(map_rar_error)?;
        }
    }

    let plan = plan_destination(&opts.dest_dir, &set.stem, &validated);
    create_dir_all_long(&plan.output_dir)?;

    // Pass 2: extract entries sequentially into validated destination paths.
    let mut extracted_files = Vec::new();
    let mut cursor = open_rar_archive(&entry_long, &opts.password)
        .open_for_processing()
        .map_err(map_rar_error)?;

    while let Some(next) = cursor.read_header().map_err(map_rar_error)? {
        let entry = next.entry();
        if entry.is_encrypted() && opts.password.is_none() {
            return Err(ArchiveError::PasswordRequired);
        }

        let raw_name = entry.filename.to_string_lossy().into_owned();
        let is_dir = entry.is_directory();
        let is_sym = is_rar_symlink(entry.file_attr);
        let Some(parsed) = validate_entry_path(&raw_name, is_dir, is_sym, &opts.dest_dir)? else {
            cursor = next.skip().map_err(map_rar_error)?;
            continue;
        };

        let target = resolve_safe_child_path(&plan.extract_root, &parsed.normalized_rel())
            .map_err(|e| ArchiveError::PathTraversal(e.to_string()))?;

        if is_dir {
            create_dir_all_long(&target)?;
            cursor = next.skip().map_err(map_rar_error)?;
            continue;
        }

        if let Some(parent) = target.parent() {
            create_dir_all_long(parent)?;
        }

        let target_long = to_windows_long_path(&target);
        match next.extract_to(&target_long) {
            Ok(next_cursor) => {
                cursor = next_cursor;
                extracted_files.push(target);
            }
            Err(err) => {
                let _ = fs::remove_file(&target_long);
                return Err(map_rar_error(err));
            }
        }
    }

    Ok(ExtractResult {
        output_dir: plan.output_dir,
        extracted_files,
        deleted_volumes: Vec::new(),
    })
}

/// Validates and extracts an [`ArchiveSet`] to `opts.dest_dir`.
///
/// Guarantees that source archive volumes are NEVER deleted unless extraction succeeds completely.
pub fn extract_archive_set(
    set: &ArchiveSet,
    opts: &ExtractOptions,
) -> Result<ExtractResult, ArchiveError> {
    if !set.missing_volumes.is_empty() {
        return Err(ArchiveError::IncompleteVolumes(set.missing_volumes.clone()));
    }
    if set.all_volumes.is_empty() {
        return Err(ArchiveError::IncompleteVolumes(vec![
            "no archive volumes provided".to_string(),
        ]));
    }

    let mut result = match set.kind {
        ArchiveKind::Zip => extract_zip(set, opts)?,
        ArchiveKind::SevenZip => extract_7z(set, opts)?,
        ArchiveKind::Rar => extract_rar(set, opts)?,
    };

    if opts.delete_archives_after_extract {
        for volume in &set.all_volumes {
            let long_vol = to_windows_long_path(volume);
            fs::remove_file(&long_vol).map_err(|e| {
                ArchiveError::Io(format!(
                    "failed to delete archive volume {}: {e}",
                    volume.display()
                ))
            })?;
            result.deleted_volumes.push(volume.clone());
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_7z_maybe_bad_password_only_prompts_when_archive_is_encrypted() {
        let err = sevenz_rust2::Error::MaybeBadPassword(io::Error::new(
            io::ErrorKind::InvalidData,
            "decode error",
        ));
        assert!(matches!(
            map_7z_error(err, false, false),
            ArchiveError::Corrupt(_)
        ));

        let err2 = sevenz_rust2::Error::MaybeBadPassword(io::Error::new(
            io::ErrorKind::InvalidData,
            "decode error",
        ));
        assert!(matches!(
            map_7z_error(err2, false, true),
            ArchiveError::PasswordRequired
        ));

        let err3 = sevenz_rust2::Error::MaybeBadPassword(io::Error::new(
            io::ErrorKind::InvalidData,
            "decode error",
        ));
        assert!(matches!(
            map_7z_error(err3, true, true),
            ArchiveError::WrongPassword
        ));
    }
}
