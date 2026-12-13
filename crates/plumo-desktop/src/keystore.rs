//! OS-backed secret protection for credentials & local keys stored in `state.json`.
//!
//! - **Windows**: Native DPAPI (`CryptProtectData` / `CryptUnprotectData`) bound
//!   to the current OS user account (`os-dpapi:<base64>`).
//! - **macOS / Linux**: Transparent pass-through fallback with forward-compatible
//!   prefix handling (ready for Keychain / Secret Service).

#[cfg(target_os = "windows")]
const DPAPI_PREFIX: &str = "os-dpapi:";

pub(crate) fn protect_secret(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    #[cfg(target_os = "windows")]
    {
        if plain.starts_with(DPAPI_PREFIX) {
            return plain.to_string();
        }
        if let Some(enc) = dpapi_protect(plain.as_bytes()) {
            use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
            return format!("{DPAPI_PREFIX}{}", B64.encode(enc));
        }
    }
    plain.to_string()
}

/// Stores supplied credentials only when the operating system can protect them.
pub(crate) fn protect_required(plain: &str) -> String {
    #[cfg(target_os = "windows")]
    if !plain.is_empty()
        && let Some(encrypted) = dpapi_protect(plain.as_bytes())
    {
        use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
        return format!("{DPAPI_PREFIX}{}", B64.encode(encrypted));
    }
    let _ = plain;
    String::new()
}

pub(crate) fn unprotect_required(stored: &str) -> String {
    #[cfg(target_os = "windows")]
    if let Some(encoded) = stored.strip_prefix(DPAPI_PREFIX) {
        use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
        if let Ok(bytes) = B64.decode(encoded)
            && let Some(plain) = dpapi_unprotect(&bytes)
            && let Ok(plain) = String::from_utf8(plain)
        {
            return plain;
        }
    }
    let _ = stored;
    String::new()
}

pub(crate) fn unprotect_secret(stored: &str) -> String {
    if stored.is_empty() {
        return String::new();
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(b64) = stored.strip_prefix(DPAPI_PREFIX) {
            use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
            if let Ok(bytes) = B64.decode(b64)
                && let Some(plain) = dpapi_unprotect(&bytes)
                && let Ok(s) = String::from_utf8(plain)
            {
                return s;
            }
        }
    }
    stored.to_string()
}

#[cfg(target_os = "windows")]
fn dpapi_protect(data: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let out = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Some(out)
    }
}

#[cfg(target_os = "windows")]
fn dpapi_unprotect(data: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let out = slice.to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Some(out)
    }
}
