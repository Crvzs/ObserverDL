//! Unprivileged `HKCU\...\Run` Windows startup registration for ObserverDL.
//!
//! Every registry write targets `HKEY_CURRENT_USER` only so enabling "Launch on
//! startup" never triggers UAC. Tests pass an isolated `subkey` under
//! `Software\ObserverDLTests\<unique>` so the real user startup list is never
//! modified during `cargo test`.

use std::path::Path;

use anyhow::{bail, Context};
use observerdl_core::branding;

/// Standard per-user Windows Run subkey under `HKEY_CURRENT_USER`.
pub const RUN_REGISTRY_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Builds the quoted startup command line launching ObserverDL hidden in the tray.
pub fn format_startup_command(exe_path: &Path) -> String {
    format!("\"{}\" --start-minimized", exe_path.display())
}

fn validate_exe_path(exe_path: &Path) -> anyhow::Result<()> {
    let raw = exe_path.to_string_lossy();
    if raw.trim().is_empty() {
        bail!("startup executable path must not be empty");
    }
    if raw.contains('"') || raw.contains('\0') {
        bail!("startup executable path contains forbidden characters");
    }
    Ok(())
}

/// Returns `true` when the per-user Windows Run entry for ObserverDL is present.
pub fn is_launch_on_startup_enabled() -> bool {
    get_launch_on_startup_in(RUN_REGISTRY_SUBKEY, branding::APP_NAME)
        .ok()
        .flatten()
        .is_some_and(|value| !value.trim().is_empty())
}

/// Enables or disables per-user Windows startup for the currently running executable.
pub fn set_launch_on_startup(enabled: bool) -> anyhow::Result<()> {
    let exe_path =
        std::env::current_exe().context("failed to determine current executable path")?;
    set_launch_on_startup_in(RUN_REGISTRY_SUBKEY, branding::APP_NAME, &exe_path, enabled)
}

/// Reads the Run registry value at `HKCU\<subkey>\<value_name>`, if present.
#[cfg(windows)]
pub fn get_launch_on_startup_in(subkey: &str, value_name: &str) -> anyhow::Result<Option<String>> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
        REG_SZ, REG_VALUE_TYPE,
    };

    let subkey_w = wide_string(subkey);
    let value_w = wide_string(value_name);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `subkey_w` is NUL-terminated.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        bail!("unable to open HKCU key {subkey} (Windows error {status})");
    }

    let mut value_type: REG_VALUE_TYPE = 0;
    let mut size = 0u32;
    // SAFETY: querying value size with null data buffer is permitted.
    let status = unsafe {
        RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        bail!("unable to query HKCU value {value_name} under {subkey} (Windows error {status})");
    }
    if value_type != REG_SZ {
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        return Ok(None);
    }

    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer` holds `size` bytes reported by the previous call.
    let status = unsafe {
        RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            buffer.as_mut_ptr(),
            &mut size,
        )
    };
    // SAFETY: `key` was opened above.
    unsafe { RegCloseKey(key) };
    if status != ERROR_SUCCESS {
        bail!("unable to read HKCU value {value_name} under {subkey} (Windows error {status})");
    }
    let units: Vec<u16> = buffer
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let len = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
    Ok(Some(String::from_utf16_lossy(&units[..len])))
}

/// Sets or removes the Run registry value at `HKCU\<subkey>\<value_name>`.
#[cfg(windows)]
pub fn set_launch_on_startup_in(
    subkey: &str,
    value_name: &str,
    exe_path: &Path,
    enabled: bool,
) -> anyhow::Result<()> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let subkey_w = wide_string(subkey);
    let value_w = wide_string(value_name);

    if enabled {
        validate_exe_path(exe_path)?;
        let command = format_startup_command(exe_path);
        let command_w = wide_string(&command);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `subkey_w` is NUL-terminated; `key` is closed before returning.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            bail!("unable to create HKCU key {subkey} (Windows error {status})");
        }
        // SAFETY: UTF-16 buffer is valid for `command_w.len() * 2` bytes including NUL.
        let status = unsafe {
            RegSetValueExW(
                key,
                value_w.as_ptr(),
                0,
                REG_SZ,
                command_w.as_ptr() as *const u8,
                (command_w.len() * 2) as u32,
            )
        };
        // SAFETY: `key` was opened above.
        unsafe { RegCloseKey(key) };
        if status != ERROR_SUCCESS {
            bail!("unable to write HKCU startup value {value_name} (Windows error {status})");
        }
        Ok(())
    } else {
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `subkey_w` is NUL-terminated.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if status != ERROR_SUCCESS {
            bail!("unable to open HKCU key {subkey} (Windows error {status})");
        }
        // SAFETY: `value_w` is NUL-terminated; `key` is closed before returning.
        let status = unsafe { RegDeleteValueW(key, value_w.as_ptr()) };
        unsafe { RegCloseKey(key) };
        if status == ERROR_FILE_NOT_FOUND || status == ERROR_SUCCESS {
            Ok(())
        } else {
            bail!("unable to delete HKCU startup value {value_name} (Windows error {status})");
        }
    }
}

#[cfg(not(windows))]
pub fn get_launch_on_startup_in(
    _subkey: &str,
    _value_name: &str,
) -> anyhow::Result<Option<String>> {
    Ok(None)
}

#[cfg(not(windows))]
pub fn set_launch_on_startup_in(
    _subkey: &str,
    _value_name: &str,
    exe_path: &Path,
    enabled: bool,
) -> anyhow::Result<()> {
    if enabled {
        validate_exe_path(exe_path)?;
    }
    Ok(())
}

#[cfg(windows)]
fn wide_string(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(all(test, windows))]
fn reg_delete_leaf_key(subkey: &str) -> anyhow::Result<()> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};

    let subkey_w = wide_string(subkey);
    // SAFETY: `subkey_w` is NUL-terminated.
    let status = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        bail!("unable to delete HKCU key {subkey} (Windows error {status})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_startup_command_quotes_path_and_passes_start_minimized() {
        let cmd = format_startup_command(Path::new(r"C:\Users\Alice Smith\AppData\Local\ObserverDL\observerdl.exe"));
        assert_eq!(
            cmd,
            r#""C:\Users\Alice Smith\AppData\Local\ObserverDL\observerdl.exe" --start-minimized"#
        );
    }

    #[test]
    fn validate_exe_path_rejects_empty_and_quotes() {
        assert!(validate_exe_path(Path::new("")).is_err());
        assert!(validate_exe_path(Path::new(r#"C:\bad"path\observerdl.exe"#)).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn isolated_hkcu_run_round_trip() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let test_subkey = format!(r"Software\ObserverDLTests\autostart-{}-{nonce}", std::process::id());
        let exe = Path::new(r"C:\Program Files\ObserverDL\observerdl.exe");
        let name = "ObserverDL";

        // Initially absent.
        assert_eq!(get_launch_on_startup_in(&test_subkey, name).unwrap(), None);
        // Disabling when absent is a no-op.
        set_launch_on_startup_in(&test_subkey, name, exe, false).unwrap();

        // Enable and read back.
        set_launch_on_startup_in(&test_subkey, name, exe, true).unwrap();
        assert_eq!(
            get_launch_on_startup_in(&test_subkey, name).unwrap().as_deref(),
            Some(r#""C:\Program Files\ObserverDL\observerdl.exe" --start-minimized"#)
        );

        // Disable removes the value cleanly.
        set_launch_on_startup_in(&test_subkey, name, exe, false).unwrap();
        assert_eq!(get_launch_on_startup_in(&test_subkey, name).unwrap(), None);

        // Cleanup the temporary test key.
        let _ = reg_delete_leaf_key(&test_subkey);
    }
}
