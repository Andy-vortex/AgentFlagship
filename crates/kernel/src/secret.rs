//! Provider API keys at rest (process.md "Secrets at rest", docs/SECRETS.md):
//! `afsec:v1:` + base64url(nonce ‖ tag ‖ ciphertext), AES-256-GCM, 96-bit random nonce, additional
//! data `agentflagship/providers.api_key`, key from the owner-only `secret.key` next to the
//! database. Same format and key file as the TypeScript kernel, so either kernel opens the other's
//! values.

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use serde_json::json;

use crate::{fsutil, logging, util};

pub const PREFIX_V1: &str = "afsec:v1:";
const KEY_BYTES: usize = 32;
const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
const AAD: &[u8] = b"agentflagship/providers.api_key";

pub struct SecretBox {
    file: PathBuf,
    cached: Mutex<Option<[u8; KEY_BYTES]>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    Value(String),
    NoKey,
    Corrupt,
    UnknownFormat,
}

pub fn is_sealed(stored: &str) -> bool {
    stored
        .strip_prefix("afsec:v")
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(version, _)| !version.is_empty() && version.chars().all(|c| c.is_ascii_digit()))
}

impl SecretBox {
    pub fn new(file: PathBuf) -> SecretBox {
        SecretBox { file, cached: Mutex::new(None) }
    }

    fn get_key(&self) -> Option<[u8; KEY_BYTES]> {
        let mut cached = self.cached.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(key) = *cached {
            return Some(key);
        }
        let data = match fs::read(&self.file) {
            Ok(data) => data,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    logging::warn("SECRETS", "无法读取密钥文件，已保存的 API Key 暂不可用", json!({ "error": error.to_string() }));
                }
                return None;
            }
        };
        let key: [u8; KEY_BYTES] = match data.try_into() {
            Ok(key) => key,
            Err(_) => {
                logging::warn("SECRETS", "密钥文件长度异常，已保存的 API Key 暂不可用", json!({}));
                return None;
            }
        };
        fsutil::make_file_private(&self.file, &mut |m| logging::warn("SECRETS", &m, json!({})));
        *cached = Some(key);
        Some(key)
    }

    /// The existing key, or a new one published with a hard link (so a key another process wrote
    /// first wins). A malformed key file is renamed aside, never overwritten.
    fn get_or_create_key(&self) -> std::io::Result<[u8; KEY_BYTES]> {
        if let Some(key) = self.get_key() {
            return Ok(key);
        }
        if self.file.exists() {
            let mut aside = self.file.file_name().unwrap_or_default().to_os_string();
            aside.push(format!(".unusable-{}", util::now_ms()));
            let aside = self.file.with_file_name(aside);
            fs::rename(&self.file, &aside)?;
            logging::warn("SECRETS", "原密钥文件不可用，已改名保留并生成新密钥", json!({ "file": aside.display().to_string() }));
        }
        if let Some(dir) = self.file.parent() {
            fsutil::ensure_private_dir(dir)?;
        }
        let mut temp = self.file.file_name().unwrap_or_default().to_os_string();
        temp.push(format!(".{}.tmp", util::uuid_prefix(36)));
        let temp = self.file.with_file_name(temp);
        let result = fsutil::write_new_private_file(&temp, &util::random_bytes::<KEY_BYTES>()).and_then(|_| {
            match fs::hard_link(&temp, &self.file) {
                Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(error),
                _ => Ok(()),
            }
        });
        let _ = fs::remove_file(&temp);
        result?;
        self.get_key().ok_or_else(|| std::io::Error::other("无法创建 API Key 加密密钥文件"))
    }

    pub fn seal(&self, plain: &str) -> std::io::Result<String> {
        if plain.is_empty() {
            return Ok(String::new());
        }
        let key = self.get_or_create_key()?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| std::io::Error::other("bad key length"))?;
        let nonce = util::random_bytes::<NONCE_BYTES>();
        let sealed = cipher
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain.as_bytes(), aad: AAD })
            .map_err(|_| std::io::Error::other("encryption failed"))?;
        // aes-gcm returns ciphertext ‖ tag; the stored layout is nonce ‖ tag ‖ ciphertext.
        let (body, tag) = sealed.split_at(sealed.len() - TAG_BYTES);
        let mut raw = Vec::with_capacity(NONCE_BYTES + sealed.len());
        raw.extend_from_slice(&nonce);
        raw.extend_from_slice(tag);
        raw.extend_from_slice(body);
        Ok(format!("{PREFIX_V1}{}", util::base64url(&raw)))
    }

    /// Legacy plaintext comes back unchanged (the TypeScript kernel seals it on start).
    pub fn open(&self, stored: &str) -> Opened {
        if stored.is_empty() {
            return Opened::Value(String::new());
        }
        if !is_sealed(stored) {
            return Opened::Value(stored.to_string());
        }
        let Some(encoded) = stored.strip_prefix(PREFIX_V1) else {
            return Opened::UnknownFormat;
        };
        let Some(key) = self.get_key() else {
            return Opened::NoKey;
        };
        let Some(raw) = util::base64url_decode(encoded) else {
            return Opened::Corrupt;
        };
        if raw.len() < NONCE_BYTES + TAG_BYTES {
            return Opened::Corrupt;
        }
        let (nonce, rest) = raw.split_at(NONCE_BYTES);
        let (tag, body) = rest.split_at(TAG_BYTES);
        let mut joined = body.to_vec();
        joined.extend_from_slice(tag);
        let Ok(cipher) = Aes256Gcm::new_from_slice(&key) else {
            return Opened::Corrupt;
        };
        match cipher.decrypt(Nonce::from_slice(nonce), Payload { msg: &joined, aad: AAD }) {
            Ok(plain) => String::from_utf8(plain).map(Opened::Value).unwrap_or(Opened::Corrupt),
            Err(_) => Opened::Corrupt,
        }
    }

    /// Any failure reads as an empty key, so the UI asks for it again.
    pub fn open_or_empty(&self, provider_id: &str, stored: &str) -> String {
        match self.open(stored) {
            Opened::Value(value) => value,
            other => {
                logging::warn(
                    "SECRETS",
                    "服务商的 API Key 无法解密，已按未填写处理",
                    json!({ "provider": provider_id, "reason": format!("{other:?}") }),
                );
                String::new()
            }
        }
    }
}

/// `maskApiKey` of the TypeScript kernel.
pub fn mask_api_key(api_key: &str) -> String {
    let trimmed = api_key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return format!("{}****", chars.iter().take(2).collect::<String>());
    }
    let prefix_len = 4.min(chars.len() - 4);
    let prefix: String = chars[..prefix_len].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}****{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open_round_trip_with_a_new_private_key_file() {
        let dir = util::test_dir("secret");
        let file = dir.join("secret.key");
        let sealed = SecretBox::new(file.clone()).seal("sk-at-rest-value").unwrap();
        assert!(sealed.starts_with(PREFIX_V1));
        assert!(!sealed.contains("sk-at-rest"));
        assert_eq!(fs::read(&file).unwrap().len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let fresh = SecretBox::new(file.clone());
        assert_eq!(fresh.open(&sealed), Opened::Value("sk-at-rest-value".into()));
        assert_eq!(fresh.open("plain-legacy"), Opened::Value("plain-legacy".into()));
        assert_eq!(fresh.open("afsec:v2:abc"), Opened::UnknownFormat);
        let mut tampered = sealed.clone();
        tampered.pop();
        tampered.push(if sealed.ends_with('A') { 'B' } else { 'A' });
        assert_eq!(fresh.open(&tampered), Opened::Corrupt);
        fs::remove_file(&file).unwrap();
        assert_eq!(SecretBox::new(file).open(&sealed), Opened::NoKey);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn opens_a_value_sealed_with_the_typescript_layout() {
        // nonce ‖ tag ‖ ciphertext, produced here by hand from the same primitive.
        let dir = util::test_dir("secret-layout");
        let file = dir.join("secret.key");
        let key = [7u8; 32];
        fsutil::write_new_private_file(&file, &key).unwrap();
        let nonce = [1u8; 12];
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let out = cipher.encrypt(Nonce::from_slice(&nonce), Payload { msg: b"hello", aad: AAD }).unwrap();
        let (body, tag) = out.split_at(out.len() - 16);
        let raw = [&nonce[..], tag, body].concat();
        let stored = format!("{PREFIX_V1}{}", util::base64url(&raw));
        assert_eq!(SecretBox::new(file).open(&stored), Opened::Value("hello".into()));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn masks_like_the_typescript_kernel() {
        assert_eq!(mask_api_key(""), "");
        assert_eq!(mask_api_key("abc"), "ab****");
        assert_eq!(mask_api_key("sk-at-rest"), "sk-a****rest");
        assert_eq!(mask_api_key("123456789"), "1234****6789");
        assert!(is_sealed("afsec:v1:x") && is_sealed("afsec:v12:x") && !is_sealed("afsec:vx:y") && !is_sealed("sk"));
    }
}
