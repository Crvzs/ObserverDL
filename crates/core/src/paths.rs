//! Portable and OS-standard directory resolution for ObserverDL.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::branding;

/// Resolved configuration and data directories for an ObserverDL instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// True when `portable.flag` exists beside the executable.
    pub is_portable: bool,
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl AppPaths {
    /// Resolves paths relative to `exe_dir`, enabling portable mode if `portable.flag` is present.
    pub fn resolve_for_exe(exe_dir: &Path) -> anyhow::Result<Self> {
        let is_portable = exe_dir.join("portable.flag").exists();
        if is_portable {
            let data = exe_dir.join("data");
            return Ok(Self {
                is_portable: true,
                config_dir: data.clone(),
                data_dir: data,
            });
        }

        let proj_dirs =
            directories::ProjectDirs::from("", branding::APP_SLUG, branding::APP_NAME)
                .context("unable to determine OS project directories")?;

        Ok(Self {
            is_portable: false,
            config_dir: proj_dirs.config_dir().to_path_buf(),
            data_dir: proj_dirs.data_dir().to_path_buf(),
        })
    }

    /// Resolves paths relative to the current running executable's directory.
    pub fn resolve_default() -> anyhow::Result<Self> {
        let exe = std::env::current_exe().context("unable to locate current executable")?;
        let exe_dir = exe
            .parent()
            .context("current executable has no parent directory")?;
        Self::resolve_for_exe(exe_dir)
    }

    /// Builds an explicit non-portable layout rooted at `data_dir`.
    ///
    /// Used by the desktop app's `--data-dir` override and deterministic tests so
    /// configuration, SQLite state, resolver bundles, and tools all live under one
    /// caller-supplied directory.
    pub fn from_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        Self {
            is_portable: false,
            config_dir: data_dir.clone(),
            data_dir,
        }
    }

    /// Directory containing configuration files (`settings.json`).
    pub fn config_dir(&self) -> PathBuf {
        self.config_dir.clone()
    }

    /// Directory containing runtime data (`state.db`, `resolvers/`, `tools/`).
    pub fn data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }

    /// Path to the SQLite state database.
    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("state.db")
    }

    /// Path to the serialized settings file.
    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// Directory containing site resolver scripts/plugins.
    pub fn resolvers_dir(&self) -> PathBuf {
        self.data_dir.join("resolvers")
    }

    /// Directory containing managed external helper tools (e.g., ffmpeg, 7z).
    pub fn tools_dir(&self) -> PathBuf {
        self.data_dir.join("tools")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_non_portable_uses_roaming_data_dir_and_subpaths() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::resolve_for_exe(dir.path()).unwrap();
        assert!(!paths.is_portable);

        let proj_dirs =
            directories::ProjectDirs::from("", branding::APP_SLUG, branding::APP_NAME).unwrap();
        assert_eq!(paths.config_dir(), proj_dirs.config_dir().to_path_buf());
        assert_eq!(paths.data_dir(), proj_dirs.data_dir().to_path_buf());
        assert_eq!(
            paths.settings_path(),
            proj_dirs.config_dir().join("settings.json")
        );
        assert_eq!(paths.db_path(), proj_dirs.data_dir().join("state.db"));
        assert_eq!(
            paths.resolvers_dir(),
            proj_dirs.data_dir().join("resolvers")
        );
        assert_eq!(paths.tools_dir(), proj_dirs.data_dir().join("tools"));

        if cfg!(windows) {
            assert_eq!(paths.config_dir().parent(), paths.data_dir().parent());
        }
    }

    #[test]
    fn test_portable_exposes_config_resolvers_and_tools_dirs() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("portable.flag"), b"").unwrap();
        let paths = AppPaths::resolve_for_exe(dir.path()).unwrap();
        assert!(paths.is_portable);

        let expected_data = dir.path().join("data");
        assert_eq!(paths.config_dir(), expected_data);
        assert_eq!(paths.data_dir(), expected_data);
        assert_eq!(paths.resolvers_dir(), expected_data.join("resolvers"));
        assert_eq!(paths.tools_dir(), expected_data.join("tools"));
    }
}
