//! Filename sanitization, path-traversal prevention, Windows long-path handling, and collision resolution.

use std::path::{Component, Path, PathBuf};

use anyhow::bail;

const WINDOWS_LONG_PATH_THRESHOLD: usize = 240;

fn is_forbidden_filename_char(ch: char) -> bool {
    matches!(
        ch,
        '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
    ) || ('\x00'..='\x1F').contains(&ch)
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let trimmed = stem.trim_end_matches(' ');
    let upper = trimmed.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Sanitizes an untrusted filename for safe storage on Windows and POSIX filesystems.
pub fn sanitize_filename(raw: &str) -> String {
    let mut no_dotdot = raw.to_string();
    while no_dotdot.contains("..") {
        no_dotdot = no_dotdot.replace("..", "");
    }

    let mut cleaned: String = no_dotdot
        .chars()
        .map(|ch| {
            if is_forbidden_filename_char(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();

    let trimmed = cleaned.trim_end_matches([' ', '.']);
    cleaned = trimmed.to_string();

    if cleaned.is_empty() {
        return "download".to_string();
    }

    let stem = cleaned.split('.').next().unwrap_or("");
    if is_windows_reserved_stem(stem) {
        return format!("_{cleaned}");
    }

    cleaned
}

/// Resolves a relative path inside `base_dir`, rejecting traversal or rooted paths and sanitizing segments.
pub fn resolve_safe_child_path(base_dir: &Path, relative: &str) -> anyhow::Result<PathBuf> {
    if relative.contains('\0') {
        bail!("path contains NUL byte");
    }

    let mut resolved = base_dir.to_path_buf();
    let mut pushed_segment = false;

    for component in Path::new(relative).components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => {
                bail!("unsafe path component in relative path: {relative}");
            }
            Component::CurDir => {}
            Component::Normal(seg) => {
                let seg_str = seg.to_string_lossy();
                let sanitized = sanitize_filename(&seg_str);
                resolved.push(sanitized);
                pushed_segment = true;
            }
        }
    }

    if !pushed_segment || !resolved.starts_with(base_dir) {
        bail!("relative path does not resolve to a safe child under base_dir: {relative}");
    }

    Ok(resolved)
}

/// Prepends `\\?\` (or `\\?\UNC\` for UNC paths) on Windows when an absolute path is >= 240 chars.
///
/// Lexically normalizes `/` separators, `.`, and `..` segments before applying verbatim prefixes,
/// because Windows `\\?\` paths bypass Win32 path normalization.
pub fn to_windows_long_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::Prefix;

        if !path.is_absolute() {
            return path.to_path_buf();
        }

        let mut prefix_kind = None;
        let mut segments: Vec<String> = Vec::new();

        for component in path.components() {
            match component {
                Component::Prefix(p) => match p.kind() {
                    Prefix::Verbatim(_)
                    | Prefix::VerbatimUNC(_, _)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::DeviceNS(_) => return path.to_path_buf(),
                    kind => prefix_kind = Some(kind),
                },
                Component::RootDir | Component::CurDir => {}
                Component::ParentDir => {
                    segments.pop();
                }
                Component::Normal(seg) => {
                    segments.push(seg.to_string_lossy().into_owned());
                }
            }
        }

        match prefix_kind {
            Some(Prefix::Disk(drive_byte)) => {
                let drive = drive_byte as char;
                let normalized = if segments.is_empty() {
                    format!(r"{drive}:\")
                } else {
                    format!(r"{drive}:\{}", segments.join(r"\"))
                };
                if normalized.len() < WINDOWS_LONG_PATH_THRESHOLD {
                    return path.to_path_buf();
                }
                PathBuf::from(format!(r"\\?\{normalized}"))
            }
            Some(Prefix::UNC(server, share)) => {
                let server = server.to_string_lossy();
                let share = share.to_string_lossy();
                let tail = if segments.is_empty() {
                    format!(r"{server}\{share}")
                } else {
                    format!(r"{server}\{share}\{}", segments.join(r"\"))
                };
                if 2 + tail.len() < WINDOWS_LONG_PATH_THRESHOLD {
                    return path.to_path_buf();
                }
                PathBuf::from(format!(r"\\?\UNC\{tail}"))
            }
            _ => path.to_path_buf(),
        }
    }

    #[cfg(not(windows))]
    {
        let _ = WINDOWS_LONG_PATH_THRESHOLD;
        path.to_path_buf()
    }
}

/// Splits a leaf filename into `(stem, Some(".ext"))` when it ends with a recognized
/// file extension (including compound archive suffixes like `.tar.gz`), or `(leaf, None)`
/// when it has no extension (or is a dotfile / version string like `Release v2.0`).
pub fn split_filename_extension(leaf: &str) -> (&str, Option<&str>) {
    const COMPOUND_EXTS: &[&str] = &[".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4"];
    let lower = leaf.to_ascii_lowercase();
    for compound in COMPOUND_EXTS {
        if lower.ends_with(compound) && leaf.len() > compound.len() {
            let split_at = leaf.len() - compound.len();
            let stem = &leaf[..split_at];
            if !stem.is_empty() && !stem.ends_with('.') {
                return (stem, Some(&leaf[split_at..]));
            }
        }
    }

    let Some(dot) = leaf.rfind('.') else {
        return (leaf, None);
    };
    if dot == 0 {
        return (leaf, None);
    }
    let stem = &leaf[..dot];
    let ext_with_dot = &leaf[dot..];
    let ext_body = &leaf[dot + 1..];
    if stem.is_empty() || stem.ends_with('.') || ext_body.is_empty() || ext_body.len() > 10 {
        return (leaf, None);
    }
    if !ext_body.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return (leaf, None);
    }
    let has_alpha = ext_body.bytes().any(|b| b.is_ascii_alphabetic());
    let is_split_volume = ext_body.len() == 3 && ext_body.bytes().all(|b| b.is_ascii_digit());
    if has_alpha || is_split_volume {
        (stem, Some(ext_with_dot))
    } else {
        (leaf, None)
    }
}

/// Combines an edited filename stem with an optional locked extension (e.g. `".mp4"`),
/// avoiding duplicated suffixes if the user typed the extension themselves.
///
/// Returns an empty string when the edited stem is blank so callers can reject empty renames.
pub fn combine_stem_with_extension(stem: &str, locked_ext: Option<&str>) -> String {
    let trimmed = stem.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(ext) = locked_ext else {
        return trimmed.to_string();
    };
    if trimmed.len() > ext.len()
        && trimmed[trimmed.len() - ext.len()..].eq_ignore_ascii_case(ext)
    {
        let base = trimmed[..trimmed.len() - ext.len()].trim_end();
        if base.is_empty() {
            return String::new();
        }
        return format!("{base}{ext}");
    }
    format!("{trimmed}{ext}")
}

/// Returns `path` if it does not exist, or appends ` (1)`, ` (2)`, etc. before the extension until unique.
pub fn unique_path(path: &Path) -> PathBuf {
    if !to_windows_long_path(path).exists() {
        return path.to_path_buf();
    }

    let parent = path.parent();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned());

    for n in 1u64.. {
        let candidate_name = match &ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = match parent {
            Some(p) if !p.as_os_str().is_empty() => p.join(candidate_name),
            _ => PathBuf::from(candidate_name),
        };
        if !to_windows_long_path(&candidate).exists() {
            return candidate;
        }
    }

    unreachable!("u64 counter exhausted")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_unique_path_increments_cleanly() {
        let dir = tempdir().unwrap();
        let first = dir.path().join("file.zip");
        assert_eq!(unique_path(&first), first);

        std::fs::write(&first, b"1").unwrap();
        let second = dir.path().join("file (1).zip");
        assert_eq!(unique_path(&first), second);

        std::fs::write(&second, b"2").unwrap();
        let third = dir.path().join("file (2).zip");
        assert_eq!(unique_path(&first), third);
    }

    #[test]
    fn test_unique_path_handles_windows_long_paths() {
        let dir = tempdir().unwrap();
        let long_parent = dir.path().join("a".repeat(130)).join("b".repeat(130));
        std::fs::create_dir_all(to_windows_long_path(&long_parent)).unwrap();

        let first = long_parent.join("payload.bin");
        assert!(first.to_string_lossy().len() >= 260);
        assert_eq!(unique_path(&first), first);

        std::fs::write(to_windows_long_path(&first), b"existing").unwrap();
        let second = long_parent.join("payload (1).bin");
        assert_eq!(unique_path(&first), second);
    }

    #[test]
    fn test_split_and_combine_filename_extension() {
        assert_eq!(split_filename_extension("clip.mp4"), ("clip", Some(".mp4")));
        assert_eq!(split_filename_extension("Archive.7z"), ("Archive", Some(".7z")));
        assert_eq!(
            split_filename_extension("backup.tar.gz"),
            ("backup", Some(".tar.gz"))
        );
        assert_eq!(
            split_filename_extension("volume.001"),
            ("volume", Some(".001"))
        );
        assert_eq!(split_filename_extension("photo-42"), ("photo-42", None));
        assert_eq!(
            split_filename_extension("Release v2.0"),
            ("Release v2.0", None)
        );
        assert_eq!(split_filename_extension(".gitignore"), (".gitignore", None));

        assert_eq!(
            combine_stem_with_extension("My Clip", Some(".mp4")),
            "My Clip.mp4"
        );
        assert_eq!(
            combine_stem_with_extension("My Clip.MP4", Some(".mp4")),
            "My Clip.mp4"
        );
        assert_eq!(combine_stem_with_extension("   ", Some(".mp4")), "");
        assert_eq!(combine_stem_with_extension("photo-42", None), "photo-42");
    }

    #[test]
    fn test_windows_long_path_prefixing() {
        let short = Path::new(r"C:\downloads\short.bin");
        assert_eq!(to_windows_long_path(short), short);

        let relative_long = format!("downloads/{}.bin", "a".repeat(250));
        assert_eq!(
            to_windows_long_path(Path::new(&relative_long)),
            Path::new(&relative_long)
        );

        let long_str = format!(r"C:\downloads\{}.bin", "a".repeat(250));
        let long_path = Path::new(&long_str);
        let converted = to_windows_long_path(long_path);
        if cfg!(windows) {
            assert_eq!(converted, PathBuf::from(format!(r"\\?\{long_str}")));
            assert_eq!(to_windows_long_path(&converted), converted);

            let forward_unnorm = format!("C:/downloads/./sub/../{}.bin", "b".repeat(250));
            let expected_norm = format!(r"\\?\C:\downloads\{}.bin", "b".repeat(250));
            assert_eq!(
                to_windows_long_path(Path::new(&forward_unnorm)),
                PathBuf::from(expected_norm)
            );

            let collapsed_short = format!(r"C:\{}\..\..\short.bin", "c".repeat(250));
            assert_eq!(
                to_windows_long_path(Path::new(&collapsed_short)),
                Path::new(&collapsed_short)
            );

            let unc_forward = format!("//fileserver/share/sub/../{}.bin", "u".repeat(240));
            let expected_unc = format!(r"\\?\UNC\fileserver\share\{}.bin", "u".repeat(240));
            assert_eq!(
                to_windows_long_path(Path::new(&unc_forward)),
                PathBuf::from(expected_unc)
            );
        }
    }
}
