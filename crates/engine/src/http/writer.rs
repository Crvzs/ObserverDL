//! Crash-safe random-access `.part` file writer with Windows NTFS sparse support.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use observerdl_core::sanitize::{to_windows_long_path, unique_path};

/// Thread-safe positioned `.part` file writer.
///
/// Uses OS positioned I/O (`seek_write` on Windows, `write_all_at` on Unix) so
/// multiple segment workers can write disjoint byte ranges concurrently without
/// holding a userspace seek lock.
pub struct PartFileWriter {
    file: File,
}

impl PartFileWriter {
    /// Opens an existing `.part` file or creates a new one, optionally configuring
    /// NTFS sparse allocation and pre-sizing when `total_bytes` is known.
    pub fn open_or_create(part_path: &Path, total_bytes: Option<u64>) -> io::Result<Self> {
        if let Some(parent) = part_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(to_windows_long_path(parent))?;
            }
        }

        let long_part = to_windows_long_path(part_path);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&long_part)?;

        if let Some(total) = total_bytes {
            enable_sparse_if_supported(&file);
            if file.metadata()?.len() != total {
                file.set_len(total)?;
            }
        }

        Ok(Self { file })
    }

    /// Truncates or extends the `.part` file to `len` bytes (e.g. `0` when resetting stale state).
    pub fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }

    /// Writes `data` at exact byte `offset`, looping until all bytes are written.
    pub fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }

        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            let mut written = 0usize;
            while written < data.len() {
                let n = self
                    .file
                    .seek_write(&data[written..], offset + written as u64)?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "failed to write whole buffer to .part file",
                    ));
                }
                written += n;
            }
            Ok(())
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.write_all_at(data, offset)
        }
    }

    /// Flushes dirty OS file buffers to disk (`sync_data`) prior to SQLite checkpointing.
    pub fn flush_all(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    /// Atomically renames `part_path` onto a collision-free path derived from `final_path`.
    ///
    /// Callers MUST drop any open [`PartFileWriter`] handle before calling this on Windows,
    /// because renaming an open file fails with a sharing violation.
    pub fn finalize_rename(part_path: &Path, final_path: &Path) -> io::Result<PathBuf> {
        if let Some(parent) = final_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(to_windows_long_path(parent))?;
            }
        }

        let target = unique_path(final_path);
        let long_part = to_windows_long_path(part_path);
        let long_target = to_windows_long_path(&target);
        std::fs::rename(&long_part, &long_target)?;
        Ok(target)
    }
}

#[cfg(windows)]
fn enable_sparse_if_supported(file: &File) {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;

    let mut bytes_returned: u32 = 0;
    // SAFETY: `file.as_raw_handle()` yields a valid open Win32 file handle for the
    // duration of this call; `FSCTL_SET_SPARSE` takes no input or output buffers.
    let _ = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as HANDLE,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut::<c_void>(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
}

#[cfg(not(windows))]
fn enable_sparse_if_supported(_file: &File) {}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_part_file_writer_positioned_writes_and_finalize_rename() {
        let dir = tempdir().unwrap();
        let part_path = dir.path().join("sample.bin.part");
        let final_path = dir.path().join("sample.bin");

        {
            let writer = PartFileWriter::open_or_create(&part_path, Some(10)).unwrap();
            writer.write_at(5, b"world").unwrap();
            writer.write_at(0, b"hello").unwrap();
            writer.flush_all().unwrap();
        }

        let renamed = PartFileWriter::finalize_rename(&part_path, &final_path).unwrap();
        assert_eq!(renamed, final_path);
        assert!(!part_path.exists());
        assert_eq!(std::fs::read(&renamed).unwrap(), b"helloworld");

        // Second finalize onto existing file resolves collision via unique_path.
        {
            let writer = PartFileWriter::open_or_create(&part_path, Some(3)).unwrap();
            writer.write_at(0, b"abc").unwrap();
            writer.flush_all().unwrap();
        }
        let renamed_dup = PartFileWriter::finalize_rename(&part_path, &final_path).unwrap();
        assert_eq!(renamed_dup, dir.path().join("sample (1).bin"));
        assert_eq!(std::fs::read(&renamed_dup).unwrap(), b"abc");
    }
}
