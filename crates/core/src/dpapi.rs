//! Windows DPAPI string encryption and decryption for stored secrets.

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::ptr;

    use anyhow::Context;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    struct LocalAllocGuard(*mut u8);

    impl Drop for LocalAllocGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by Windows CryptProtectData/CryptUnprotectData
                // and must be released with LocalFree once no longer needed.
                unsafe {
                    LocalFree(self.0.cast::<c_void>());
                }
            }
        }
    }

    pub fn protect_string(plaintext: &str) -> anyhow::Result<String> {
        let bytes = plaintext.as_bytes();
        let mut empty_sentinel = [0u8; 1];
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(bytes.len()).context("plaintext exceeds DPAPI size limit")?,
            pbData: if bytes.is_empty() {
                empty_sentinel.as_mut_ptr()
            } else {
                bytes.as_ptr().cast_mut()
            },
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };

        // SAFETY: `in_blob` points to valid memory for `cbData` bytes during the synchronous call,
        // and `out_blob` is a valid stack struct populated by DPAPI on success.
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error()).context("CryptProtectData failed");
        }

        let _guard = LocalAllocGuard(out_blob.pbData);
        let encrypted = if out_blob.cbData == 0 || out_blob.pbData.is_null() {
            &[][..]
        } else {
            // SAFETY: `CryptProtectData` succeeded and guarantees `out_blob.pbData` is valid
            // for `out_blob.cbData` bytes until `LocalFree` runs on drop.
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
        };

        Ok(STANDARD.encode(encrypted))
    }

    pub fn unprotect_string(b64_ciphertext: &str) -> anyhow::Result<String> {
        let raw = STANDARD
            .decode(b64_ciphertext.trim())
            .context("invalid Base64 DPAPI payload")?;

        let mut empty_sentinel = [0u8; 1];
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(raw.len()).context("ciphertext exceeds DPAPI size limit")?,
            pbData: if raw.is_empty() {
                empty_sentinel.as_mut_ptr()
            } else {
                raw.as_ptr().cast_mut()
            },
        };
        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };

        // SAFETY: `in_blob` points to valid memory for `cbData` bytes during the synchronous call,
        // and `out_blob` is populated by DPAPI on success.
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error()).context("CryptUnprotectData failed");
        }

        let _guard = LocalAllocGuard(out_blob.pbData);
        let decrypted = if out_blob.cbData == 0 || out_blob.pbData.is_null() {
            Vec::new()
        } else {
            // SAFETY: `CryptUnprotectData` succeeded and guarantees `out_blob.pbData` is valid
            // for `out_blob.cbData` bytes until `LocalFree` runs on drop.
            unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
                .to_vec()
        };

        String::from_utf8(decrypted).context("decrypted DPAPI payload is not valid UTF-8")
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn protect_string(_plaintext: &str) -> anyhow::Result<String> {
        anyhow::bail!("DPAPI protection is only supported on Windows")
    }

    pub fn unprotect_string(_b64_ciphertext: &str) -> anyhow::Result<String> {
        anyhow::bail!("DPAPI unprotection is only supported on Windows")
    }
}

/// Encrypts `plaintext` with the current user's Windows DPAPI key and returns Base64 ciphertext.
pub fn protect_string(plaintext: &str) -> anyhow::Result<String> {
    platform::protect_string(plaintext)
}

/// Decrypts Base64 DPAPI ciphertext produced by [`protect_string`].
pub fn unprotect_string(b64_ciphertext: &str) -> anyhow::Result<String> {
    platform::unprotect_string(b64_ciphertext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_empty_string_dpapi_roundtrip() {
        let blob = protect_string("").unwrap();
        let plain = unprotect_string(&blob).unwrap();
        assert_eq!(plain, "");
    }

    #[test]
    fn test_invalid_base64_and_corrupt_blob_return_error() {
        assert!(unprotect_string("not!valid!base64").is_err());
        assert!(unprotect_string("AAAA").is_err());
        assert!(unprotect_string("").is_err());
    }
}
