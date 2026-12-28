use anyhow::{Context, Result, bail};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};

pub fn payload(value: &str) -> Result<Vec<u8>> {
    let mut encoded = value
        .trim()
        .strip_prefix("__sealed__:")
        .context("not a sealed credential")?;
    if let Some((version, body)) = encoded.split_once(':')
        && version.len() <= 3
    {
        encoded = body
    }
    STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .context("sealed value is not base64")
}
#[cfg(target_os = "macos")]
pub fn unseal(raw: &[u8]) -> Result<String> {
    use aes::Aes128;
    use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    use pbkdf2::pbkdf2_hmac;
    use sha1::Sha1;
    use std::process::Command;
    if raw.len() < 4 || &raw[..3] != b"v10" {
        bail!("not a safeStorage blob")
    }
    let body = &raw[3..];
    for service in [
        "Claude Safe Storage",
        "Claude-3p Safe Storage",
        "Claude Code Safe Storage",
        "Chromium Safe Storage",
    ] {
        let output = Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", service, "-w"])
            .output();
        let Ok(output) = output else { continue };
        if !output.status.success() {
            continue;
        }
        let password = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if password.is_empty() {
            continue;
        }
        let mut key = [0u8; 16];
        pbkdf2_hmac::<Sha1>(password.as_bytes(), b"saltysalt", 1003, &mut key);
        let mut plaintext = body.to_vec();
        let Ok(bytes) = cbc::Decryptor::<Aes128>::new(&key.into(), b"                ".into())
            .decrypt_padded_mut::<Pkcs7>(&mut plaintext)
        else {
            continue;
        };
        if let Ok(value) = std::str::from_utf8(bytes)
            && value.chars().all(|c| !c.is_control())
        {
            return Ok(value.to_owned());
        }
    }
    bail!("the keychain holds no key that opens this value")
}
#[cfg(windows)]
pub fn unseal(raw: &[u8]) -> Result<String> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
        },
    };
    let body = raw.strip_prefix(b"v10").unwrap_or(raw);
    if body.is_empty() {
        bail!("sealed value is empty")
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: body.len() as u32,
        pbData: body.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: DPAPI receives a live input slice and an initialized output blob. The returned allocation is released with LocalFree.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        bail!("the operating system could not open this sealed value")
    }
    if output.pbData.is_null() {
        bail!("sealed value is empty");
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe { LocalFree(output.pbData.cast()) };
    String::from_utf8(bytes).context("unsealed credential is not UTF-8")
}
#[cfg(not(any(target_os = "macos", windows)))]
pub fn unseal(_raw: &[u8]) -> Result<String> {
    bail!("this platform's key store cannot be read from a hook")
}
pub fn open(value: &str) -> Result<String> {
    let raw = payload(value)?;
    let value = unseal(&raw)?;
    if value.is_empty() {
        bail!("the sealed value could not be opened")
    }
    Ok(value)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn payload_accepts_marked_base64() {
        assert_eq!(payload("__sealed__:v1:dGVzdA==").unwrap(), b"test");
    }
    #[test]
    fn invalid_payload_fails_closed() {
        assert!(payload("__sealed__:v1:not valid").is_err())
    }
}
