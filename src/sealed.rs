use anyhow::{Context, Result, bail};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};

const DESKTOP_SECRET_PREFIX: &str = "anthropic.claude.crossProfileSecret.v1:";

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
        Foundation::{GetLastError, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
        },
    };
    if raw.is_empty() {
        bail!("sealed value is empty")
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: raw.len() as u32,
        pbData: raw.as_ptr() as *mut u8,
    };
    let mut entropy_bytes = b"anthropic.claude.crossProfileSecret.v1".to_vec();
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: entropy_bytes.len() as u32,
        pbData: entropy_bytes.as_mut_ptr(),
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
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        bail!("Claude Desktop DPAPI unseal failed (Windows error {code})")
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
pub fn open(value: &str, key: &str) -> Result<String> {
    let raw = payload(value)?;
    let plaintext = unseal(&raw)?;
    opened_value(&plaintext, key)
}
fn opened_value(plaintext: &str, key: &str) -> Result<String> {
    let json = plaintext
        .strip_prefix(DESKTOP_SECRET_PREFIX)
        .context("sealed credential has an unknown envelope")?;
    let envelope: serde_json::Value =
        serde_json::from_str(json).context("sealed credential envelope is not valid JSON")?;
    let config_library = &envelope["configLibrary"];
    if config_library["key"].as_str() != Some(key) {
        bail!("sealed credential belongs to another configuration field")
    }
    let value = config_library["value"]
        .as_str()
        .context("sealed credential has no string value")?;
    if value.is_empty() {
        bail!("the sealed value could not be opened")
    }
    Ok(value.to_owned())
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
    #[test]
    fn desktop_envelope_requires_the_matching_field() {
        let plain = format!(
            "{DESKTOP_SECRET_PREFIX}{{\"configLibrary\":{{\"key\":\"inferenceGatewayApiKey\",\"value\":\"gateway-key\"}}}}"
        );
        assert_eq!(
            opened_value(&plain, "inferenceGatewayApiKey").unwrap(),
            "gateway-key"
        );
        assert!(opened_value(&plain, "anotherField").is_err());
    }
    #[cfg(windows)]
    #[test]
    fn windows_opens_claude_desktop_dpapi_envelope_with_its_entropy() {
        use windows_sys::Win32::{
            Foundation::LocalFree,
            Security::Cryptography::{
                CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
            },
        };
        let plaintext = format!(
            "{DESKTOP_SECRET_PREFIX}{{\"configLibrary\":{{\"key\":\"inferenceGatewayApiKey\",\"value\":\"synthetic-test-key\"}}}}"
        );
        let mut input_bytes = plaintext.into_bytes();
        let input = CRYPT_INTEGER_BLOB {
            cbData: input_bytes.len() as u32,
            pbData: input_bytes.as_mut_ptr(),
        };
        let mut entropy_bytes = b"anthropic.claude.crossProfileSecret.v1".to_vec();
        let entropy = CRYPT_INTEGER_BLOB {
            cbData: entropy_bytes.len() as u32,
            pbData: entropy_bytes.as_mut_ptr(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: DPAPI receives live input and entropy slices and an initialized output blob.
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        assert_ne!(ok, 0);
        let encrypted =
            unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
        unsafe { LocalFree(output.pbData.cast()) };
        let sealed = format!("__sealed__:v1:{}", STANDARD.encode(encrypted));
        assert_eq!(
            open(&sealed, "inferenceGatewayApiKey").unwrap(),
            "synthetic-test-key"
        );
        assert!(open(&sealed, "anotherField").is_err());
    }
}
