//! At-rest encryption for upstream API keys and re-viewable virtual keys.
//!
//! A random 256-bit master key is created on first launch. On Windows it is
//! wrapped with DPAPI (current-user scope) and stored in `<data>/master.key`;
//! on other platforms it is a 0600 file (clearly weaker, fine for development).
//! Secrets are sealed with ChaCha20-Poly1305, a fresh 96-bit nonce per write and
//! row-specific AAD so a ciphertext cannot be moved to another record.

use std::fs;
use std::io::Write;
use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use thiserror::Error;

use crate::config::AppPaths;

const NONCE_LEN: usize = 12;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("I/O 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("随机数生成失败：{0}")]
    Random(String),
    #[error("主密钥文件损坏或无法被当前用户解密：{0}")]
    MasterKey(String),
    #[error("加密失败")]
    Encrypt,
    #[error("解密失败：密文损坏或密钥不匹配")]
    Decrypt,
}

/// The in-memory master key. Zeroed on drop.
pub struct MasterKey {
    key: [u8; 32],
    protection: &'static str,
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        self.key.fill(0);
    }
}

impl MasterKey {
    /// Build a key from raw bytes (tests and explicit injection only).
    pub fn from_bytes(key: [u8; 32]) -> Self {
        Self {
            key,
            protection: "memory",
        }
    }

    /// Human-readable description of how the master key is protected at rest.
    pub fn protection(&self) -> &'static str {
        self.protection
    }

    /// Load the master key from the data directory, creating it on first run.
    pub fn load_or_create(paths: &AppPaths) -> Result<Self, CryptoError> {
        paths.ensure_dir()?;
        let path = &paths.master_key_path;
        if path.exists() {
            let raw = fs::read(path)?;
            let key = unprotect_master_key(&raw)?;
            if key.len() != 32 {
                return Err(CryptoError::MasterKey(format!(
                    "期望 32 字节，实际 {} 字节",
                    key.len()
                )));
            }
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&key);
            return Ok(Self {
                key: arr,
                protection: protection_label(),
            });
        }

        // First launch: create the key and write it atomically.
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).map_err(|e| CryptoError::Random(e.to_string()))?;
        let protected = protect_master_key(&key)?;
        let tmp = paths.data_dir.join(format!(
            "master.key.tmp-{}",
            crate::util::random_hex(4).unwrap_or_else(|_| "new".into())
        ));
        write_private(&tmp, &protected)?;
        match fs::rename(&tmp, path) {
            Ok(()) => {}
            Err(_e) if path.exists() => {
                // Another process created it concurrently: use the winner.
                let _ = fs::remove_file(&tmp);
                let raw = fs::read(path)?;
                let existing = unprotect_master_key(&raw)?;
                if existing.len() != 32 {
                    return Err(CryptoError::MasterKey("长度不正确".into()));
                }
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&existing);
                return Ok(Self {
                    key: arr,
                    protection: protection_label(),
                });
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
        Ok(Self {
            key,
            protection: protection_label(),
        })
    }

    /// Encrypt `plaintext`; returns `nonce || ciphertext || tag`.
    pub fn encrypt(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::getrandom(&mut nonce).map_err(|e| CryptoError::Random(e.to_string()))?;
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::Encrypt)?;
        let mut blob = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ciphertext);
        Ok(blob)
    }

    /// Decrypt a blob produced by [`MasterKey::encrypt`].
    pub fn decrypt(&self, blob: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if blob.len() < NONCE_LEN + 16 {
            return Err(CryptoError::Decrypt);
        }
        let (nonce, ciphertext) = blob.split_at(NONCE_LEN);
        let cipher = ChaCha20Poly1305::new(Key::from_slice(&self.key));
        cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::Decrypt)
    }
}

/// AAD binding a ciphertext to one provider's API-key column.
pub fn provider_aad(id: &str) -> Vec<u8> {
    format!("vaultkey:v1:provider:{id}:api_key").into_bytes()
}

/// AAD binding a ciphertext to one virtual key's secret column.
pub fn virtual_key_aad(id: &str) -> Vec<u8> {
    format!("vaultkey:v1:virtual_key:{id}:secret").into_bytes()
}

fn protection_label() -> &'static str {
    if cfg!(windows) {
        "windows-dpapi"
    } else {
        "file-0600"
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn protect_master_key(raw: &[u8]) -> Result<Vec<u8>, CryptoError> {
    dpapi::protect(raw).map_err(CryptoError::MasterKey)
}

#[cfg(windows)]
fn unprotect_master_key(protected: &[u8]) -> Result<Vec<u8>, CryptoError> {
    dpapi::unprotect(protected).map_err(CryptoError::MasterKey)
}

#[cfg(not(windows))]
fn protect_master_key(raw: &[u8]) -> Result<Vec<u8>, CryptoError> {
    Ok(raw.to_vec())
}

#[cfg(not(windows))]
fn unprotect_master_key(protected: &[u8]) -> Result<Vec<u8>, CryptoError> {
    Ok(protected.to_vec())
}

#[cfg(windows)]
mod dpapi {
    use std::ptr;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    unsafe fn take_blob(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let result =
            unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe {
            LocalFree(out.pbData as _);
        }
        result
    }

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(data);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        // DPAPI is called without UI so it never blocks a background launch.
        let ok = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(unsafe { take_blob(out) })
    }

    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(data);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(unsafe { take_blob(out) })
    }
}
