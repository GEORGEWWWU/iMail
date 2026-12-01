use anyhow::Result;
#[cfg(windows)]
use anyhow::Context;
#[cfg(windows)]
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSecret {
    pub username: String,
    pub secret: String,
    pub refresh_token: Option<String>,
    pub expires_at_ts: Option<i64>,
    #[serde(default)]
    pub oauth_client_id: Option<String>,
    #[serde(default)]
    pub oauth_client_secret: Option<String>,
}

/// Manages encrypted credentials using Windows Credential Manager first,
/// with DPAPI-encrypted local fallback in the portable data directory (never C:).
#[cfg(target_os = "android")]
type VaultCipher = fn(&str, &[u8], bool) -> Result<Vec<u8>>;

pub struct CredentialStore {
    #[cfg(target_os = "android")]
    cipher: Option<VaultCipher>,
    fallback_dir: PathBuf,
}

impl CredentialStore {
    pub fn new(portable_data_dir: impl AsRef<Path>) -> Self {
        Self {
            #[cfg(target_os = "android")]
            cipher: None,
            fallback_dir: portable_data_dir.as_ref().join("vault"),
        }
    }

    #[cfg(target_os = "android")]
    pub fn with_android_keystore(data_dir: impl AsRef<Path>, cipher: VaultCipher) -> Self {
        Self { cipher: Some(cipher), ..Self::new(data_dir) }
    }

    #[cfg(windows)]
    fn target_name(cred_ref: &str) -> String {
        format!("iMail:{cred_ref}")
    }

    pub fn save(&self, cred_ref: &str, secret: &StoredSecret) -> Result<()> {
        let payload = serde_json::to_vec(secret)?;
        #[cfg(target_os = "android")]
        {
            let cipher = self.cipher.ok_or_else(|| anyhow::anyhow!("Android Keystore unavailable"))?;
            let encrypted = cipher(cred_ref, &payload, true)?;
            std::fs::create_dir_all(&self.fallback_dir)?;
            let path = self.vault_path(cred_ref);
            let mut tmp = tempfile::NamedTempFile::new_in(&self.fallback_dir)?;
            use std::io::Write;
            tmp.write_all(&encrypted)?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
            return Ok(());
        }
        #[cfg(windows)]
        {
            if write_windows_credential(&Self::target_name(cred_ref), &secret.username, &payload).is_ok() {
                return Ok(());
            }
            // Fallback: DPAPI encrypted file inside portable data/vault
            let encrypted = dpapi_protect(&payload)?;
            std::fs::create_dir_all(&self.fallback_dir)?;
            let path = self.vault_path(cred_ref);
            std::fs::write(path, base64::engine::general_purpose::STANDARD.encode(encrypted))?;
            return Ok(());
        }
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = payload;
            anyhow::bail!("Credential store is only implemented for Windows")
        }
    }

    pub fn load(&self, cred_ref: &str) -> Result<Option<StoredSecret>> {
        #[cfg(target_os = "android")]
        {
            let encrypted = match std::fs::read(self.vault_path(cred_ref)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let cipher = self.cipher.ok_or_else(|| anyhow::anyhow!("Android Keystore unavailable"))?;
            let bytes = cipher(cred_ref, &encrypted, false)?;
            return Ok(Some(serde_json::from_slice(&bytes)?));
        }
        #[cfg(windows)]
        {
            if let Ok(Some(bytes)) = read_windows_credential(&Self::target_name(cred_ref)) {
                let parsed: StoredSecret = serde_json::from_slice(&bytes)?;
                return Ok(Some(parsed));
            }
            let path = self.vault_path(cred_ref);
            if path.exists() {
                let b64 = std::fs::read_to_string(path)?;
                let encrypted = base64::engine::general_purpose::STANDARD.decode(b64.trim())?;
                let plain = dpapi_unprotect(&encrypted)?;
                let parsed: StoredSecret = serde_json::from_slice(&plain)?;
                return Ok(Some(parsed));
            }
            Ok(None)
        }
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = cred_ref;
            Ok(None)
        }
    }

    pub fn delete(&self, cred_ref: &str) -> Result<()> {
        #[cfg(windows)]
        {
            let _ = delete_windows_credential(&Self::target_name(cred_ref));
        }
        let path = self.vault_path(cred_ref);
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    fn vault_path(&self, cred_ref: &str) -> PathBuf {
        let safe: String = cred_ref
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let extension = if cfg!(target_os = "android") { "keystore" } else { "dpapi" };
        self.fallback_dir.join(format!("{safe}.{extension}"))
    }
}

/// Redacts sensitive tokens, passwords, auth codes, and email addresses before diagnostic export.
pub fn redact_sensitive(input: &str, redact_emails: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for line in input.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("password")
            || lower.contains("authorization:")
            || lower.contains("access_token")
            || lower.contains("refresh_token")
            || lower.contains("auth_code")
            || lower.contains("xoauth2")
            || lower.contains("secret")
        {
            out.push_str("[REDACTED_SENSITIVE_LINE]\n");
        } else if redact_emails {
            let masked = mask_emails_in_line(line);
            out.push_str(&masked);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn mask_emails_in_line(line: &str) -> String {
    line.split_whitespace()
        .map(|tok| {
            if let Some((local, domain)) = tok.split_once('@') {
                if !local.is_empty() && domain.contains('.') {
                    let prefix: String = local.chars().take(2).collect();
                    return format!("{prefix}***@{domain}");
                }
            }
            tok.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Sanitizes an attachment filename to prevent path traversal (`..`, slashes, reserved chars).
pub fn sanitize_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment.bin");
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            _ => c,
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "attachment.bin".to_string()
    } else {
        cleaned
    }
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn write_windows_credential(target: &str, username: &str, secret: &[u8]) -> Result<()> {
    use windows::Win32::Security::Credentials::{
        CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CredWriteW,
    };
    use windows::core::PWSTR;

    let mut target_w = to_wide(target);
    let mut user_w = to_wide(username);
    let mut blob = secret.to_vec();

    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target_w.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user_w.as_mut_ptr()),
        ..Default::default()
    };

    unsafe {
        CredWriteW(&cred, 0).context("CredWriteW failed")?;
    }
    Ok(())
}

#[cfg(windows)]
fn read_windows_credential(target: &str) -> Result<Option<Vec<u8>>> {
    use windows::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredFree, CredReadW};
    use windows::core::PCWSTR;

    let target_w = to_wide(target);
    let mut ptr = std::ptr::null_mut();
    unsafe {
        if CredReadW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, 0, &mut ptr).is_err() {
            return Ok(None);
        }
        let cred = &*ptr;
        let slice = std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
        let data = slice.to_vec();
        CredFree(ptr as *const _);
        Ok(Some(data))
    }
}

#[cfg(windows)]
fn delete_windows_credential(target: &str) -> Result<()> {
    use windows::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
    use windows::core::PCWSTR;

    let target_w = to_wide(target);
    unsafe {
        let _ = CredDeleteW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, 0);
    }
    Ok(())
}

#[cfg(windows)]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let mut input_buf = plain.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input_buf.len() as u32,
        pbData: input_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .context("CryptProtectData failed")?;
        let data = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(windows::Win32::Foundation::HLOCAL(out_blob.pbData as _));
        Ok(data)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let mut input_buf = cipher.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input_buf.len() as u32,
        pbData: input_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .context("CryptUnprotectData failed")?;
        let data = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(windows::Win32::Foundation::HLOCAL(out_blob.pbData as _));
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_secrets_and_emails() {
        let log = "info: sync started for alice@gmail.com\naccess_token=ya29.secret\nauth_code=xyz\n";
        let redacted = redact_sensitive(log, true);
        assert!(!redacted.contains("ya29.secret"));
        assert!(!redacted.contains("xyz"));
        assert!(redacted.contains("al***@gmail.com"));
    }

    #[test]
    fn sanitizes_path_traversal() {
        assert_eq!(sanitize_filename("../../Windows/System32/evil.exe"), "evil.exe");
        assert_eq!(sanitize_filename("report:2026?.pdf"), "report_2026_.pdf");
    }
}
