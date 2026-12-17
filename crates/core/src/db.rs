//! SQLite WAL queue and segment-checkpoint persistence.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard};

use anyhow::Context;
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::model::{
    BackendKind, DownloadId, DownloadRecord, DownloadState, NewDownload, NewPackage, PackageId,
    PackageRecord, SegmentState,
};

const SCHEMA_VERSION: i32 = 1;

/// Thread-safe handle to the ObserverDL SQLite state database.
pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    /// Opens (or creates) the SQLite database at `path`, enables WAL + FULL sync pragmas,
    /// and applies any pending schema migrations.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create database directory {}", parent.display())
                })?;
            }
        }

        let mut conn = Connection::open(path)
            .with_context(|| format!("failed to open SQLite database at {}", path.display()))?;

        conn.execute_batch(
            "
            PRAGMA busy_timeout = 5000;
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = FULL;
            PRAGMA foreign_keys = ON;
            ",
        )
        .context("failed to apply SQLite connection pragmas")?;

        migrate(&mut conn)?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> anyhow::Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|err| anyhow::anyhow!("database mutex poisoned: {err}"))
    }

    /// Creates a new package row and returns its assigned [`PackageId`].
    pub fn create_package(&self, pkg: &NewPackage) -> anyhow::Result<PackageId> {
        let conn = self.lock()?;
        let dest_dir = pkg
            .dest_dir
            .to_str()
            .context("package destination path is not valid UTF-8")?;
        let now = Utc::now().to_rfc3339();

        conn.execute(
            "INSERT INTO packages (name, dest_dir, auto_extract, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![pkg.name, dest_dir, bool_to_int(pkg.auto_extract), now, now],
        )
        .context("failed to insert package")?;

        Ok(PackageId(conn.last_insert_rowid()))
    }

    /// Fetches a single package by [`PackageId`].
    pub fn get_package(&self, id: PackageId) -> anyhow::Result<Option<PackageRecord>> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT id, name, dest_dir, auto_extract, created_at, updated_at
             FROM packages
             WHERE id = ?1",
            params![id.0],
            row_to_package,
        )
        .optional()
        .context("failed to query package")
    }

    /// Lists all persisted packages ordered by insertion ID.
    pub fn list_packages(&self) -> anyhow::Result<Vec<PackageRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, name, dest_dir, auto_extract, created_at, updated_at
                 FROM packages
                 ORDER BY id ASC",
            )
            .context("failed to prepare list_packages query")?;

        let rows = stmt
            .query_map([], row_to_package)
            .context("failed to execute list_packages query")?;

        let mut packages = Vec::new();
        for row in rows {
            packages.push(row?);
        }
        Ok(packages)
    }

    /// Inserts a new download into `downloads` and returns its assigned [`DownloadId`].
    pub fn add_download(&self, dl: &NewDownload) -> anyhow::Result<DownloadId> {
        let conn = self.lock()?;
        let total_bytes = dl
            .total_bytes
            .map(u64_to_i64)
            .transpose()
            .context("total_bytes exceeds SQLite integer range")?;
        let now = Utc::now().to_rfc3339();

        conn.execute(
            "INSERT INTO downloads (
                package_id, url, filename, backend, state,
                total_bytes, downloaded_bytes, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8)",
            params![
                dl.package_id.0,
                dl.url,
                dl.filename,
                dl.backend.as_str(),
                dl.state.as_str(),
                total_bytes,
                now,
                now,
            ],
        )
        .context("failed to insert download")?;

        Ok(DownloadId(conn.last_insert_rowid()))
    }

    /// Fetches a single download record by [`DownloadId`].
    pub fn get_download(&self, id: DownloadId) -> anyhow::Result<Option<DownloadRecord>> {
        let conn = self.lock()?;
        let row = conn
            .query_row(
                "SELECT id, package_id, url, filename, backend, state,
                        total_bytes, downloaded_bytes, etag, last_modified, error,
                        created_at, updated_at
                 FROM downloads
                 WHERE id = ?1",
                params![id.0],
                row_to_download,
            )
            .optional()
            .context("failed to query download")?;

        row.transpose()
    }

    /// Lists all persisted downloads ordered by insertion ID.
    pub fn list_downloads(&self) -> anyhow::Result<Vec<DownloadRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, package_id, url, filename, backend, state,
                        total_bytes, downloaded_bytes, etag, last_modified, error,
                        created_at, updated_at
                 FROM downloads
                 ORDER BY id ASC",
            )
            .context("failed to prepare list_downloads query")?;

        let rows = stmt
            .query_map([], row_to_download)
            .context("failed to execute list_downloads query")?;

        let mut downloads = Vec::new();
        for row in rows {
            downloads.push(row??);
        }
        Ok(downloads)
    }

    /// Lists all persisted downloads belonging to `package_id`, ordered by insertion ID.
    pub fn list_downloads_for_package(
        &self,
        package_id: PackageId,
    ) -> anyhow::Result<Vec<DownloadRecord>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, package_id, url, filename, backend, state,
                        total_bytes, downloaded_bytes, etag, last_modified, error,
                        created_at, updated_at
                 FROM downloads
                 WHERE package_id = ?1
                 ORDER BY id ASC",
            )
            .context("failed to prepare list_downloads_for_package query")?;

        let rows = stmt
            .query_map(params![package_id.0], row_to_download)
            .context("failed to execute list_downloads_for_package query")?;

        let mut downloads = Vec::new();
        for row in rows {
            downloads.push(row??);
        }
        Ok(downloads)
    }

    /// Updates probed remote metadata (`total_bytes`, `etag`, `last_modified`, `filename`).
    ///
    /// Any `None` argument preserves the existing column value.
    pub fn update_download_metadata(
        &self,
        id: DownloadId,
        total_bytes: Option<u64>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        filename: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        let total_bytes = total_bytes
            .map(u64_to_i64)
            .transpose()
            .context("total_bytes exceeds SQLite integer range")?;
        let now = Utc::now().to_rfc3339();

        let affected = conn
            .execute(
                "UPDATE downloads
                 SET total_bytes = COALESCE(?1, total_bytes),
                     etag = COALESCE(?2, etag),
                     last_modified = COALESCE(?3, last_modified),
                     filename = COALESCE(?4, filename),
                     updated_at = ?5
                 WHERE id = ?6",
                params![total_bytes, etag, last_modified, filename, now, id.0],
            )
            .context("failed to update download metadata")?;

        anyhow::ensure!(affected > 0, "download {} not found", id.0);
        Ok(())
    }

    /// Replaces probed remote metadata (`total_bytes`, `etag`, `last_modified`) directly,
    /// allowing `None` to clear stale values, while preserving `filename` when `None`.
    pub fn replace_download_probe_metadata(
        &self,
        id: DownloadId,
        total_bytes: Option<u64>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        filename: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        let total_bytes = total_bytes
            .map(u64_to_i64)
            .transpose()
            .context("total_bytes exceeds SQLite integer range")?;
        let now = Utc::now().to_rfc3339();

        let affected = conn
            .execute(
                "UPDATE downloads
                 SET total_bytes = ?1,
                     etag = ?2,
                     last_modified = ?3,
                     filename = COALESCE(?4, filename),
                     updated_at = ?5
                 WHERE id = ?6",
                params![total_bytes, etag, last_modified, filename, now, id.0],
            )
            .context("failed to replace download probe metadata")?;

        anyhow::ensure!(affected > 0, "download {} not found", id.0);
        Ok(())
    }

    /// Updates a package's destination directory and auto-extract flag.
    pub fn update_package(
        &self,
        id: PackageId,
        dest_dir: &Path,
        auto_extract: bool,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        let dest_dir = dest_dir
            .to_str()
            .context("package destination path is not valid UTF-8")?;
        let now = Utc::now().to_rfc3339();
        let affected = conn
            .execute(
                "UPDATE packages
                 SET dest_dir = ?1, auto_extract = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![dest_dir, bool_to_int(auto_extract), now, id.0],
            )
            .context("failed to update package")?;
        anyhow::ensure!(affected > 0, "package {} not found", id.0);
        Ok(())
    }

    /// Updates a package's display name.
    pub fn update_package_name(&self, id: PackageId, name: &str) -> anyhow::Result<()> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let affected = conn
            .execute(
                "UPDATE packages
                 SET name = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![name, now, id.0],
            )
            .context("failed to update package name")?;
        anyhow::ensure!(affected > 0, "package {} not found", id.0);
        Ok(())
    }

    /// Deletes a package and (via `ON DELETE CASCADE`) all of its downloads and segments.
    ///
    /// Never touches downloaded files on disk.
    pub fn delete_package(&self, id: PackageId) -> anyhow::Result<bool> {
        let conn = self.lock()?;
        let affected = conn
            .execute("DELETE FROM packages WHERE id = ?1", params![id.0])
            .context("failed to delete package")?;
        Ok(affected > 0)
    }

    /// Deletes a single download row and its segment checkpoints without touching files on disk.
    pub fn delete_download(&self, id: DownloadId) -> anyhow::Result<bool> {
        let conn = self.lock()?;
        let affected = conn
            .execute("DELETE FROM downloads WHERE id = ?1", params![id.0])
            .context("failed to delete download")?;
        Ok(affected > 0)
    }

    /// Updates a download's lifecycle state and error message.
    pub fn update_download_state(
        &self,
        id: DownloadId,
        state: DownloadState,
        error: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();

        let affected = conn
            .execute(
                "UPDATE downloads
                 SET state = ?1,
                     error = ?2,
                     updated_at = ?3
                 WHERE id = ?4",
                params![state.as_str(), error, now, id.0],
            )
            .context("failed to update download state")?;

        anyhow::ensure!(affected > 0, "download {} not found", id.0);
        Ok(())
    }

    /// Atomically replaces all segment rows for `id` and updates `downloads.downloaded_bytes`.
    pub fn save_segments(
        &self,
        id: DownloadId,
        segments: &[SegmentState],
        downloaded_bytes: u64,
    ) -> anyhow::Result<()> {
        let mut conn = self.lock()?;
        let downloaded_i64 = u64_to_i64(downloaded_bytes)
            .context("downloaded_bytes exceeds SQLite integer range")?;
        let now = Utc::now().to_rfc3339();

        let tx = conn
            .transaction()
            .context("failed to start save_segments transaction")?;

        let affected = tx
            .execute(
                "UPDATE downloads
                 SET downloaded_bytes = ?1,
                     updated_at = ?2
                 WHERE id = ?3",
                params![downloaded_i64, now, id.0],
            )
            .context("failed to update downloaded_bytes")?;

        anyhow::ensure!(affected > 0, "download {} not found", id.0);

        tx.execute("DELETE FROM segments WHERE download_id = ?1", params![id.0])
            .context("failed to clear previous segments")?;

        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO segments (
                        download_id, segment_index, start_byte, end_byte, downloaded_bytes, done
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .context("failed to prepare segment insert")?;

            for seg in segments {
                let start = u64_to_i64(seg.start_byte)
                    .context("segment start_byte exceeds SQLite integer range")?;
                let end = u64_to_i64(seg.end_byte)
                    .context("segment end_byte exceeds SQLite integer range")?;
                let done_bytes = u64_to_i64(seg.downloaded_bytes)
                    .context("segment downloaded_bytes exceeds SQLite integer range")?;

                stmt.execute(params![
                    id.0,
                    i64::from(seg.index),
                    start,
                    end,
                    done_bytes,
                    bool_to_int(seg.done),
                ])
                .context("failed to insert segment checkpoint")?;
            }
        }

        tx.commit()
            .context("failed to commit save_segments transaction")?;
        Ok(())
    }

    /// Loads persisted segment checkpoints for `id`, ordered by `segment_index`.
    pub fn load_segments(&self, id: DownloadId) -> anyhow::Result<Vec<SegmentState>> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT segment_index, start_byte, end_byte, downloaded_bytes, done
                 FROM segments
                 WHERE download_id = ?1
                 ORDER BY segment_index ASC",
            )
            .context("failed to prepare load_segments query")?;

        let rows = stmt
            .query_map(params![id.0], |row| {
                let idx: i64 = row.get(0)?;
                let start: i64 = row.get(1)?;
                let end: i64 = row.get(2)?;
                let downloaded: i64 = row.get(3)?;
                let done: i64 = row.get(4)?;
                Ok((idx, start, end, downloaded, done))
            })
            .context("failed to execute load_segments query")?;

        let mut segments = Vec::new();
        for row in rows {
            let (idx, start, end, downloaded, done) = row?;
            segments.push(SegmentState {
                index: u32::try_from(idx).context("negative segment_index in database")?,
                start_byte: i64_to_u64(start, "start_byte")?,
                end_byte: i64_to_u64(end, "end_byte")?,
                downloaded_bytes: i64_to_u64(downloaded, "downloaded_bytes")?,
                done: done != 0,
            });
        }
        Ok(segments)
    }

    /// Transitions any interrupted `Downloading` or `Extracting` downloads to `Paused`.
    ///
    /// Returns the number of rows recovered.
    pub fn recover_interrupted_downloads(&self) -> anyhow::Result<usize> {
        let conn = self.lock()?;
        let now = Utc::now().to_rfc3339();
        let affected = conn
            .execute(
                "UPDATE downloads
                 SET state = ?1,
                     updated_at = ?2
                 WHERE state IN (?3, ?4)",
                params![
                    DownloadState::Paused.as_str(),
                    now,
                    DownloadState::Downloading.as_str(),
                    DownloadState::Extracting.as_str(),
                ],
            )
            .context("failed to recover interrupted downloads")?;
        Ok(affected)
    }
}

fn migrate(conn: &mut Connection) -> anyhow::Result<()> {
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .context("failed to read SQLite schema user_version")?;

    if version < SCHEMA_VERSION {
        let tx = conn
            .transaction()
            .context("failed to start schema migration transaction")?;

        if version < 1 {
            tx.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS packages (
                    id           INTEGER PRIMARY KEY AUTOINCREMENT,
                    name         TEXT NOT NULL,
                    dest_dir     TEXT NOT NULL,
                    auto_extract INTEGER NOT NULL,
                    created_at   TEXT NOT NULL,
                    updated_at   TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS downloads (
                    id               INTEGER PRIMARY KEY AUTOINCREMENT,
                    package_id       INTEGER NOT NULL REFERENCES packages(id) ON DELETE CASCADE,
                    url              TEXT NOT NULL,
                    filename         TEXT NOT NULL,
                    backend          TEXT NOT NULL,
                    state            TEXT NOT NULL,
                    total_bytes      INTEGER,
                    downloaded_bytes INTEGER NOT NULL DEFAULT 0,
                    etag             TEXT,
                    last_modified    TEXT,
                    error            TEXT,
                    created_at       TEXT NOT NULL,
                    updated_at       TEXT NOT NULL
                );

                CREATE INDEX IF NOT EXISTS idx_downloads_package_id ON downloads(package_id);
                CREATE INDEX IF NOT EXISTS idx_downloads_state ON downloads(state);

                CREATE TABLE IF NOT EXISTS segments (
                    download_id      INTEGER NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
                    segment_index    INTEGER NOT NULL,
                    start_byte       INTEGER NOT NULL,
                    end_byte         INTEGER NOT NULL,
                    downloaded_bytes INTEGER NOT NULL,
                    done             INTEGER NOT NULL,
                    PRIMARY KEY (download_id, segment_index)
                );

                PRAGMA user_version = 1;
                ",
            )
            .context("failed to apply v1 SQLite schema migration")?;
        }

        tx.commit()
            .context("failed to commit schema migration transaction")?;
    }

    Ok(())
}

fn row_to_package(row: &Row<'_>) -> rusqlite::Result<PackageRecord> {
    let id: i64 = row.get(0)?;
    let name: String = row.get(1)?;
    let dest_dir: String = row.get(2)?;
    let auto_extract: i64 = row.get(3)?;
    let created_at: String = row.get(4)?;
    let updated_at: String = row.get(5)?;

    Ok(PackageRecord {
        id: PackageId(id),
        name,
        dest_dir: PathBuf::from(dest_dir),
        auto_extract: auto_extract != 0,
        created_at,
        updated_at,
    })
}

fn row_to_download(row: &Row<'_>) -> rusqlite::Result<anyhow::Result<DownloadRecord>> {
    let id: i64 = row.get(0)?;
    let package_id: i64 = row.get(1)?;
    let url: String = row.get(2)?;
    let filename: String = row.get(3)?;
    let backend_str: String = row.get(4)?;
    let state_str: String = row.get(5)?;
    let total_bytes: Option<i64> = row.get(6)?;
    let downloaded_bytes: i64 = row.get(7)?;
    let etag: Option<String> = row.get(8)?;
    let last_modified: Option<String> = row.get(9)?;
    let error: Option<String> = row.get(10)?;
    let created_at: String = row.get(11)?;
    let updated_at: String = row.get(12)?;

    Ok((|| {
        Ok(DownloadRecord {
            id: DownloadId(id),
            package_id: PackageId(package_id),
            url,
            filename,
            backend: BackendKind::from_str(&backend_str)?,
            state: DownloadState::from_str(&state_str)?,
            total_bytes: total_bytes
                .map(|v| i64_to_u64(v, "total_bytes"))
                .transpose()?,
            downloaded_bytes: i64_to_u64(downloaded_bytes, "downloaded_bytes")?,
            etag,
            last_modified,
            error,
            created_at,
            updated_at,
        })
    })())
}

fn bool_to_int(v: bool) -> i64 {
    if v {
        1
    } else {
        0
    }
}

fn u64_to_i64(v: u64) -> anyhow::Result<i64> {
    i64::try_from(v).context("unsigned integer exceeds i64::MAX")
}

fn i64_to_u64(v: i64, field: &str) -> anyhow::Result<u64> {
    u64::try_from(v).with_context(|| format!("negative {field} ({v}) in database"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_open_creates_parent_dirs_pragmas_and_idempotent_migrations() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("nested").join("dir").join("state.db");

        {
            let db = Database::open(&db_path).unwrap();
            let conn = db.lock().unwrap();
            let journal_mode: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            let synchronous: i64 = conn
                .query_row("PRAGMA synchronous", [], |r| r.get(0))
                .unwrap();
            let foreign_keys: i64 = conn
                .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
                .unwrap();
            let busy_timeout: i64 = conn
                .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
                .unwrap();
            let user_version: i32 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();

            assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
            assert_eq!(synchronous, 2); // FULL = 2
            assert_eq!(foreign_keys, 1);
            assert_eq!(busy_timeout, 5000);
            assert_eq!(user_version, 1);
        }

        // Reopening existing DB must be idempotent and preserve schema version.
        let db2 = Database::open(&db_path).unwrap();
        let conn2 = db2.lock().unwrap();
        let user_version: i32 = conn2
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(user_version, 1);
    }

    #[test]
    fn test_packages_downloads_state_error_and_segments_lifecycle() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("state.db")).unwrap();

        let pkg_id = db
            .create_package(&NewPackage {
                name: "Bundle".into(),
                dest_dir: dir.path().to_path_buf(),
                auto_extract: true,
            })
            .unwrap();

        let pkg = db.get_package(pkg_id).unwrap().unwrap();
        assert_eq!(pkg.name, "Bundle");
        assert!(pkg.auto_extract);
        assert_eq!(db.list_packages().unwrap().len(), 1);
        assert!(db.get_package(PackageId(9999)).unwrap().is_none());

        let dl_id = db
            .add_download(&NewDownload {
                package_id: pkg_id,
                url: "https://example.test/archive.zip".into(),
                filename: "archive.zip".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        db.update_download_state(dl_id, DownloadState::Failed, Some("network timeout"))
            .unwrap();
        let failed = db.get_download(dl_id).unwrap().unwrap();
        assert_eq!(failed.state, DownloadState::Failed);
        assert_eq!(failed.error.as_deref(), Some("network timeout"));

        db.update_download_state(dl_id, DownloadState::Downloading, None)
            .unwrap();
        let resumed = db.get_download(dl_id).unwrap().unwrap();
        assert_eq!(resumed.state, DownloadState::Downloading);
        assert!(resumed.error.is_none());

        // Replace segments twice to verify atomic replacement.
        let segs_v1 = vec![
            SegmentState {
                index: 0,
                start_byte: 0,
                end_byte: 99,
                downloaded_bytes: 50,
                done: false,
            },
            SegmentState {
                index: 1,
                start_byte: 100,
                end_byte: 199,
                downloaded_bytes: 100,
                done: true,
            },
        ];
        db.save_segments(dl_id, &segs_v1, 150).unwrap();
        assert_eq!(db.load_segments(dl_id).unwrap(), segs_v1);

        let segs_v2 = vec![SegmentState {
            index: 0,
            start_byte: 0,
            end_byte: 199,
            downloaded_bytes: 200,
            done: true,
        }];
        db.save_segments(dl_id, &segs_v2, 200).unwrap();
        assert_eq!(db.load_segments(dl_id).unwrap(), segs_v2);
        assert_eq!(
            db.get_download(dl_id).unwrap().unwrap().downloaded_bytes,
            200
        );
        assert_eq!(db.list_downloads().unwrap().len(), 1);
    }

    #[test]
    fn test_recover_interrupted_downloads_resets_downloading_and_extracting_only() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("state.db")).unwrap();
        let pkg = db
            .create_package(&NewPackage {
                name: "Recovery".into(),
                dest_dir: dir.path().to_path_buf(),
                auto_extract: false,
            })
            .unwrap();

        let make = |name: &str, state: DownloadState| {
            db.add_download(&NewDownload {
                package_id: pkg,
                url: format!("https://example.test/{name}"),
                filename: name.into(),
                backend: BackendKind::HttpSegmented,
                state,
                total_bytes: None,
            })
            .unwrap()
        };

        let d_downloading = make("a.bin", DownloadState::Downloading);
        let d_extracting = make("b.zip", DownloadState::Extracting);
        let d_queued = make("c.bin", DownloadState::Queued);
        let d_quota = make("d.bin", DownloadState::PausedQuota);
        let d_completed = make("e.bin", DownloadState::Completed);
        let d_failed = make("f.bin", DownloadState::Failed);

        let recovered = db.recover_interrupted_downloads().unwrap();
        assert_eq!(recovered, 2);

        assert_eq!(
            db.get_download(d_downloading).unwrap().unwrap().state,
            DownloadState::Paused
        );
        assert_eq!(
            db.get_download(d_extracting).unwrap().unwrap().state,
            DownloadState::Paused
        );
        assert_eq!(
            db.get_download(d_queued).unwrap().unwrap().state,
            DownloadState::Queued
        );
        assert_eq!(
            db.get_download(d_quota).unwrap().unwrap().state,
            DownloadState::PausedQuota
        );
        assert_eq!(
            db.get_download(d_completed).unwrap().unwrap().state,
            DownloadState::Completed
        );
        assert_eq!(
            db.get_download(d_failed).unwrap().unwrap().state,
            DownloadState::Failed
        );
    }

    #[test]
    fn test_update_package_name_updates_existing_package() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("state.db")).unwrap();
        let pkg = db
            .create_package(&NewPackage {
                name: "original.zip".into(),
                dest_dir: dir.path().join("downloads"),
                auto_extract: false,
            })
            .unwrap();

        db.update_package_name(pkg, "renamed.zip").unwrap();
        assert_eq!(db.get_package(pkg).unwrap().unwrap().name, "renamed.zip");
        assert!(db.update_package_name(PackageId(9999), "missing").is_err());
    }

    #[test]
    fn test_foreign_key_constraint_rejects_missing_package() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("state.db")).unwrap();
        let err = db.add_download(&NewDownload {
            package_id: PackageId(42),
            url: "https://example.test/orphan.bin".into(),
            filename: "orphan.bin".into(),
            backend: BackendKind::HttpSegmented,
            state: DownloadState::Queued,
            total_bytes: None,
        });
        assert!(err.is_err());
    }

    #[test]
    fn test_replace_download_probe_metadata_clears_stale_validators_on_none() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("state.db")).unwrap();
        let pkg = db
            .create_package(&NewPackage {
                name: "Meta".into(),
                dest_dir: dir.path().to_path_buf(),
                auto_extract: false,
            })
            .unwrap();
        let dl = db
            .add_download(&NewDownload {
                package_id: pkg,
                url: "https://example.test/file.bin".into(),
                filename: "initial.bin".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        db.replace_download_probe_metadata(
            dl,
            Some(1024),
            Some("\"v1\""),
            Some("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some("probed.bin"),
        )
        .unwrap();
        let first = db.get_download(dl).unwrap().unwrap();
        assert_eq!(first.total_bytes, Some(1024));
        assert_eq!(first.etag.as_deref(), Some("\"v1\""));
        assert_eq!(
            first.last_modified.as_deref(),
            Some("Wed, 21 Oct 2015 07:28:00 GMT")
        );
        assert_eq!(first.filename, "probed.bin");

        // Fresh probe on mutated remote clears stale validators/size when None,
        // while preserving filename when None is passed.
        db.replace_download_probe_metadata(dl, None, None, None, None)
            .unwrap();
        let mutated = db.get_download(dl).unwrap().unwrap();
        assert_eq!(mutated.total_bytes, None);
        assert_eq!(mutated.etag, None);
        assert_eq!(mutated.last_modified, None);
        assert_eq!(mutated.filename, "probed.bin");
    }

    #[test]
    fn test_open_waits_for_concurrent_write_lock_via_busy_timeout() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("concurrent.db");
        let _seed = Database::open(&db_path).unwrap();

        let mut raw = Connection::open(&db_path).unwrap();
        let tx = raw
            .transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)
            .unwrap();
        tx.execute(
            "INSERT INTO packages (name, dest_dir, auto_extract, created_at, updated_at)
             VALUES ('lock', 'C:\\tmp', 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();

        let opener_path = db_path.clone();
        let handle = std::thread::spawn(move || Database::open(&opener_path));

        std::thread::sleep(std::time::Duration::from_millis(120));
        tx.commit().unwrap();

        let opened = handle.join().unwrap();
        assert!(
            opened.is_ok(),
            "Database::open should wait via busy_timeout: {:?}",
            opened.err()
        );
    }

    #[test]
    fn test_list_downloads_for_package_filters_and_orders_by_id() {
        let dir = tempdir().unwrap();
        let db = Database::open(&dir.path().join("pkg_filter.db")).unwrap();
        let pkg_a = db
            .create_package(&NewPackage {
                name: "PkgA".into(),
                dest_dir: dir.path().join("a"),
                auto_extract: true,
            })
            .unwrap();
        let pkg_b = db
            .create_package(&NewPackage {
                name: "PkgB".into(),
                dest_dir: dir.path().join("b"),
                auto_extract: false,
            })
            .unwrap();

        let a1 = db
            .add_download(&NewDownload {
                package_id: pkg_a,
                url: "https://example.test/a1".into(),
                filename: "a1.zip".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Completed,
                total_bytes: None,
            })
            .unwrap();
        let _b1 = db
            .add_download(&NewDownload {
                package_id: pkg_b,
                url: "https://example.test/b1".into(),
                filename: "b1.zip".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Completed,
                total_bytes: None,
            })
            .unwrap();
        let a2 = db
            .add_download(&NewDownload {
                package_id: pkg_a,
                url: "https://example.test/a2".into(),
                filename: "a2.zip".into(),
                backend: BackendKind::HttpSegmented,
                state: DownloadState::Queued,
                total_bytes: None,
            })
            .unwrap();

        let list_a = db.list_downloads_for_package(pkg_a).unwrap();
        assert_eq!(list_a.len(), 2);
        assert_eq!(list_a[0].id, a1);
        assert_eq!(list_a[1].id, a2);
        assert_eq!(db.list_downloads_for_package(pkg_b).unwrap().len(), 1);
        assert!(db.list_downloads_for_package(PackageId(9999)).unwrap().is_empty());
    }
}
