//! Safe Windows Explorer launch helpers (`Open Folder` / `Reveal File`).
//!
//! Always invokes `explorer.exe` directly with canonicalized, validated paths.
//! Never shells out through `cmd /c start` and never interpolates paths into a
//! command string.

use std::path::{Path, PathBuf};
use std::process::Command;

/// A pre-validated `explorer.exe` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplorerCommand {
    /// Executable name (`explorer.exe`).
    pub program: String,
    /// Explicit argv entries passed without shell interpolation.
    pub args: Vec<String>,
}

impl ExplorerCommand {
    /// Spawns `explorer.exe` directly with the prepared arguments.
    pub fn spawn(&self) -> std::io::Result<std::process::Child> {
        Command::new(&self.program).args(&self.args).spawn()
    }
}

/// Builds a validated command that opens an existing directory in File Explorer.
pub fn build_open_folder(dir: &Path) -> anyhow::Result<ExplorerCommand> {
    let canonical = canonicalize_existing(dir)?;
    anyhow::ensure!(
        canonical.is_dir(),
        "cannot open folder: {} is not a directory",
        dir.display()
    );
    Ok(ExplorerCommand {
        program: "explorer.exe".to_string(),
        args: vec![display_path(&canonical)],
    })
}

/// Builds a validated command that reveals an existing file in File Explorer.
pub fn build_reveal_file(file: &Path) -> anyhow::Result<ExplorerCommand> {
    let canonical = canonicalize_existing(file)?;
    anyhow::ensure!(
        canonical.is_file(),
        "cannot reveal file: {} is not a file",
        file.display()
    );
    Ok(ExplorerCommand {
        program: "explorer.exe".to_string(),
        args: vec!["/select,".to_string(), display_path(&canonical)],
    })
}

/// Opens `dir` in Explorer.
pub fn open_folder(dir: &Path) -> anyhow::Result<()> {
    build_open_folder(dir)?.spawn()?;
    Ok(())
}

/// Reveals `file` in Explorer.
pub fn reveal_file(file: &Path) -> anyhow::Result<()> {
    build_reveal_file(file)?.spawn()?;
    Ok(())
}

fn canonicalize_existing(path: &Path) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(!path.as_os_str().is_empty(), "path must not be empty");
    let raw = path.to_string_lossy();
    anyhow::ensure!(!raw.contains('\0'), "path must not contain NUL bytes");
    let canonical = std::fs::canonicalize(path).map_err(|err| {
        anyhow::anyhow!(
            "path does not exist or is inaccessible ({}): {err}",
            path.display()
        )
    })?;
    Ok(canonical)
}

fn display_path(canonical: &Path) -> String {
    let raw = canonical.to_string_lossy();
    // `canonicalize` on Windows yields `\\?\C:\...`; Explorer expects a normal path.
    if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{stripped}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        raw.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_folder_builds_direct_explorer_command() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = build_open_folder(dir.path()).unwrap();
        assert_eq!(cmd.program, "explorer.exe");
        assert_eq!(cmd.args.len(), 1);
        assert!(!cmd.args[0].starts_with(r"\\?\"));
        assert!(!cmd.args.join(" ").contains("cmd.exe"));
        assert!(!cmd.args.join(" ").contains("/c"));
    }

    #[test]
    fn reveal_file_uses_select_argument_without_shell() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("report.zip");
        std::fs::write(&file, b"x").unwrap();
        let cmd = build_reveal_file(&file).unwrap();
        assert_eq!(cmd.program, "explorer.exe");
        assert_eq!(cmd.args.len(), 2);
        assert_eq!(cmd.args[0], "/select,");
        assert!(cmd.args[1].ends_with("report.zip"));
        assert!(!cmd.args[1].contains("cmd"));
    }

    #[test]
    fn rejects_missing_invalid_or_wrong_kind_targets() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        assert!(build_open_folder(&missing).is_err());
        assert!(build_reveal_file(&missing).is_err());
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(build_open_folder(&file).is_err());
        assert!(build_reveal_file(dir.path()).is_err());
        assert!(build_open_folder(Path::new("")).is_err());
    }

    #[test]
    fn strips_verbatim_prefix_for_display() {
        assert_eq!(
            display_path(Path::new(r"\\?\C:\Users\a b\file.txt")),
            r"C:\Users\a b\file.txt"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\file.txt")),
            r"\\server\share\file.txt"
        );
    }
}
