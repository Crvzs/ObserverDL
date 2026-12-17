//! Current-user-scoped Windows named pipe naming, DACL creation, and connect helpers.

use std::io;

use sha2::{Digest, Sha256};

/// Prefix for ObserverDL's local bridge pipe.
pub const PIPE_PREFIX: &str = "observerdl-bridge";

/// Derives a per-user pipe name from a Windows user SID string.
///
/// The SID itself is never embedded in the pipe name; only the first 128 bits
/// of its SHA-256 digest are used so the pipe is not guessable across users.
pub fn pipe_name_for_sid(sid: &str) -> String {
    let digest = Sha256::digest(sid.as_bytes());
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    format!(r"\\.\pipe\{PIPE_PREFIX}-{hex}")
}

/// Returns the default per-user bridge pipe for the current process user.
pub fn default_pipe_name() -> String {
    #[cfg(windows)]
    {
        if let Some(sid) = current_user_sid_string() {
            return pipe_name_for_sid(&sid);
        }
        let fallback = std::env::var("USERNAME").unwrap_or_else(|_| "observerdl-user".to_string());
        pipe_name_for_sid(&format!("user:{fallback}"))
    }
    #[cfg(not(windows))]
    {
        let fallback = std::env::var("USER").unwrap_or_else(|_| "observerdl-user".to_string());
        pipe_name_for_sid(&format!("user:{fallback}"))
    }
}

/// Resolves the current process user's Windows SID string.
#[cfg(windows)]
pub fn current_user_sid_string() -> Option<String> {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: All Win32 handles/buffers are created and released within this
    // function; SID pointers only borrow from `buffer` while it is alive.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(
            token,
            TokenUser,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed == 0 {
            CloseHandle(token);
            return None;
        }
        let mut buffer = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let token_user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut raw_sid = std::ptr::null_mut();
        if ConvertSidToStringSidW(token_user.User.Sid, &mut raw_sid) == 0 || raw_sid.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *raw_sid.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(raw_sid, len));
        windows_sys::Win32::Foundation::LocalFree(raw_sid as *mut c_void);
        Some(sid)
    }
}

/// Returns `true` when the OS error means no pipe server instance exists.
pub fn is_pipe_not_found(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        err.kind() == io::ErrorKind::NotFound
            || err.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32)
    }
    #[cfg(not(windows))]
    {
        err.kind() == io::ErrorKind::NotFound
    }
}

/// Returns `true` when the pipe exists but all server instances are busy.
pub fn is_pipe_busy(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32)
    }
    #[cfg(not(windows))]
    {
        let _ = err;
        false
    }
}

/// Creates a named pipe server instance with a DACL restricted to `LocalSystem`
/// and the current user SID (SDDL `D:P(A;;GA;;;SY)(A;;GA;;;<user SID>)`).
///
/// When `first` is `true`, `FILE_FLAG_FIRST_PIPE_INSTANCE` prevents another
/// process from pre-creating the pipe name.
#[cfg(windows)]
pub fn create_pipe_server(
    pipe_name: &str,
    first: bool,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use std::ffi::c_void;
    use std::mem::size_of;

    use tokio::net::windows::named_pipe::ServerOptions;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

    let sid = current_user_sid_string().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unable to resolve current user SID for bridge pipe DACL",
        )
    })?;
    // Protected DACL: generic-all only for LocalSystem (`SY`) and the current user SID.
    let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})");
    let sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: `sddl_wide` is NUL-terminated and `descriptor` receives an allocated SD.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    struct SecurityDescriptorGuard(*mut c_void);
    impl Drop for SecurityDescriptorGuard {
        fn drop(&mut self) {
            // SAFETY: descriptor was allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
    let _guard = SecurityDescriptorGuard(descriptor);

    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };

    let mut options = ServerOptions::new();
    options.first_pipe_instance(first);
    options.reject_remote_clients(true);
    // SAFETY: `attributes` and its security descriptor stay alive for the call.
    unsafe {
        options.create_with_security_attributes_raw(
            pipe_name,
            &mut attributes as *mut SECURITY_ATTRIBUTES as *mut c_void,
        )
    }
}

/// Connects to ObserverDL's local bridge pipe.
#[cfg(windows)]
pub fn connect_pipe(pipe_name: &str) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(pipe_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_name_is_deterministic_hashed_and_scoped() {
        let sid = "S-1-5-21-1000-2000-3000-1001";
        let a = pipe_name_for_sid(sid);
        let b = pipe_name_for_sid(sid);
        assert_eq!(a, b);
        assert!(a.starts_with(r"\\.\pipe\observerdl-bridge-"));
        assert!(!a.contains(sid));
        assert_eq!(a.len(), r"\\.\pipe\observerdl-bridge-".len() + 32);
        assert_ne!(a, pipe_name_for_sid("S-1-5-21-9999-1"));
    }

    #[cfg(windows)]
    #[test]
    fn default_pipe_name_uses_current_user_sid() {
        let sid = current_user_sid_string().expect("current user SID is available on Windows");
        assert!(sid.starts_with("S-1-"));
        assert_eq!(default_pipe_name(), pipe_name_for_sid(&sid));
    }
}
