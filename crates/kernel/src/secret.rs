//! Provider API keys at rest (process.md "Secrets at rest", docs/SECRETS.md):
//! `afsec:v1:` + base64url(nonce ‖ tag ‖ ciphertext), AES-256-GCM, 96-bit random nonce, additional
//! data `agentflagship/providers.api_key`, key from the owner-only `secret.key` next to the
//! database. Same format and key file as the TypeScript kernel, so either kernel opens the other's
//! values.

use std::fs;
use std::path::{Path, PathBuf};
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

/// How a finished temporary key file is published under its final name.
type LinkFn = fn(&Path, &Path) -> std::io::Result<()>;

enum KeyFile {
    Key([u8; KEY_BYTES]),
    Missing,
    Malformed,
}

/// The volume cannot make hard links: `ERROR_INVALID_FUNCTION` / `ERROR_NOT_SUPPORTED` on
/// Windows (FAT32, exFAT), `EPERM` (Linux vfat), `ENOTSUP` / `EOPNOTSUPP` / `ENOSYS` on Unix.
fn links_unsupported(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::Unsupported {
        return true;
    }
    let Some(code) = error.raw_os_error() else { return false };
    #[cfg(windows)]
    let codes = [1, 50];
    #[cfg(unix)]
    let codes = {
        use nix::errno::Errno;
        [Errno::EPERM as i32, Errno::ENOTSUP as i32, Errno::EOPNOTSUPP as i32, Errno::ENOSYS as i32]
    };
    #[cfg(not(any(windows, unix)))]
    let codes: [i32; 0] = [];
    codes.contains(&code)
}

pub struct SecretBox {
    file: PathBuf,
    cached: Mutex<Option<[u8; KEY_BYTES]>>,
    link: LinkFn,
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
        SecretBox { file, cached: Mutex::new(None), link: |from, to| fs::hard_link(from, to) }
    }

    #[cfg(test)]
    fn with_link(file: PathBuf, link: LinkFn) -> SecretBox {
        SecretBox { file, cached: Mutex::new(None), link }
    }

    /// The key file as it is now. Only a missing file is `Missing`; any other read error is an
    /// error, so a key that exists but cannot be read right now is never replaced.
    fn read_key(&self) -> std::io::Result<KeyFile> {
        let mut cached = self.cached.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(key) = *cached {
            return Ok(KeyFile::Key(key));
        }
        let data = match fs::read(&self.file) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(KeyFile::Missing),
            Err(error) => {
                logging::warn("SECRETS", "无法读取密钥文件，已保存的 API Key 暂不可用", json!({ "error": error.to_string() }));
                return Err(error);
            }
        };
        let key: [u8; KEY_BYTES] = match data.try_into() {
            Ok(key) => key,
            Err(_) => {
                logging::warn("SECRETS", "密钥文件长度异常，已保存的 API Key 暂不可用", json!({}));
                return Ok(KeyFile::Malformed);
            }
        };
        fsutil::make_file_private(&self.file, &mut |m| logging::warn("SECRETS", &m, json!({})));
        *cached = Some(key);
        Ok(KeyFile::Key(key))
    }

    fn get_key(&self) -> Option<[u8; KEY_BYTES]> {
        match self.read_key() {
            Ok(KeyFile::Key(key)) => Some(key),
            _ => None,
        }
    }

    /// The existing key, or a new one published with a hard link (so a key another process wrote
    /// first wins). Only a key file of the wrong length is renamed aside (never overwritten); one
    /// that cannot be read fails this call and stays as it is. Where the volume has no hard links
    /// (FAT32, exFAT, some network and FUSE file systems) the key file is created exclusively in
    /// place, which keeps "first writer wins".
    fn get_or_create_key(&self) -> std::io::Result<[u8; KEY_BYTES]> {
        match self.read_key()? {
            KeyFile::Key(key) => return Ok(key),
            KeyFile::Missing => {}
            KeyFile::Malformed => {
                let mut aside = self.file.file_name().unwrap_or_default().to_os_string();
                aside.push(format!(".unusable-{}", util::now_ms()));
                let aside = self.file.with_file_name(aside);
                fs::rename(&self.file, &aside)?;
                logging::warn("SECRETS", "原密钥文件不可用，已改名保留并生成新密钥", json!({ "file": aside.display().to_string() }));
            }
        }
        if let Some(dir) = self.file.parent() {
            fsutil::ensure_private_dir(dir)?;
        }
        let key = util::random_bytes::<KEY_BYTES>();
        let mut temp = self.file.file_name().unwrap_or_default().to_os_string();
        temp.push(format!(".{}.tmp", util::uuid_prefix(36)));
        let temp = self.file.with_file_name(temp);
        let linked = fsutil::write_new_private_file(&temp, &key).and_then(|_| (self.link)(&temp, &self.file));
        let _ = fs::remove_file(&temp);
        let published = match linked {
            Err(error) if links_unsupported(&error) => {
                logging::warn("SECRETS", "所在磁盘不支持硬链接，改为直接创建密钥文件", json!({ "error": error.to_string() }));
                fsutil::write_new_private_file(&self.file, &key)
            }
            other => other,
        };
        match published {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        match self.read_key()? {
            KeyFile::Key(key) => Ok(key),
            _ => Err(std::io::Error::other("无法创建 API Key 加密密钥文件")),
        }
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

    fn unusable_files(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|name| name.contains(".unusable-"))
            .collect()
    }

    #[test]
    fn a_key_file_that_cannot_be_read_fails_the_seal_and_is_kept_in_place() {
        // A directory where the key file belongs: reading it fails with something other than
        // "not found" on every platform (EISDIR on Unix, access denied on Windows).
        let dir = util::test_dir("secret-unreadable");
        let file = dir.join("secret.key");
        fs::create_dir(&file).unwrap();
        let secrets = SecretBox::new(file.clone());
        assert!(secrets.seal("sk-value").is_err());
        assert!(file.is_dir(), "the unreadable key file must stay where it is");
        assert!(unusable_files(&dir).is_empty(), "{:?}", unusable_files(&dir));
        assert_eq!(secrets.open("afsec:v1:AAAA"), Opened::NoKey);
    }

    const SECRET_LOG_HELPER_ENV: &str = "AF_KERNEL_TEST_SECRET_LOG_DIR";

    /// Subprocess helper for `missing_or_wrong_key_warns_without_logging_plaintext_key`.
    /// Does nothing in normal test runs.
    #[test]
    fn secret_log_helper_entry() {
        let Some(dir) = std::env::var_os(SECRET_LOG_HELPER_ENV) else { return };
        let dir = PathBuf::from(dir);
        crate::logging::init(&dir);
        let key_file = dir.join("secret.key");
        let sealed = SecretBox::new(key_file.clone()).seal("sk-secret-must-never-appear-in-log").unwrap();
        // Overwrite with a wrong 32-byte key so decryption fails.
        fs::remove_file(&key_file).unwrap();
        fsutil::write_new_private_file(&key_file, &[0xAB; 32]).unwrap();
        let opened = SecretBox::new(key_file).open_or_empty("prov-1", &sealed);
        assert_eq!(opened, "");
    }

    // TS: secret-storage.test.ts — a missing or wrong key file yields an absent key, not a crash or garbage
    #[test]
    fn missing_or_wrong_key_warns_without_logging_plaintext_key() {
        let dir = util::test_dir("secret-warn-log");
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["secret::tests::secret_log_helper_entry", "--exact", "--test-threads=1", "-q"])
            .env(SECRET_LOG_HELPER_ENV, &*dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(contain::windows::CREATE_NO_WINDOW);
        }
        let status = cmd.status().unwrap();
        assert!(status.success(), "secret log helper failed: {status}");
        let log = fs::read_to_string(dir.join("logs").join("kernel.log")).expect("kernel.log must be written");
        assert!(log.contains("无法解密"), "expected decryption warning in log: {log}");
        assert!(!log.contains("sk-secret-must-never-appear-in-log"), "plaintext key leaked into log: {log}");
    }

    #[cfg(unix)]
    #[test]
    fn a_key_file_without_read_permission_fails_the_seal_and_is_not_renamed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = util::test_dir("secret-chmod");
        let file = dir.join("secret.key");
        let sealed = SecretBox::new(file.clone()).seal("sk-before").unwrap();
        let original = fs::read(&file).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&file).is_ok() {
            // root reads through 0o000, so there is no read error to provoke.
            eprintln!("skipped: running as root, mode 000 does not stop reads");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
            return;
        }
        let secrets = SecretBox::new(file.clone());
        assert!(secrets.seal("sk-after").is_err());
        assert!(unusable_files(&dir).is_empty(), "{:?}", unusable_files(&dir));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&file).unwrap(), original, "the key must not be replaced");
        assert_eq!(SecretBox::new(file).open(&sealed), Opened::Value("sk-before".into()));
    }

    #[test]
    fn a_key_file_of_the_wrong_length_is_renamed_aside_and_replaced() {
        let dir = util::test_dir("secret-short");
        let file = dir.join("secret.key");
        fs::write(&file, b"too short").unwrap();
        let secrets = SecretBox::new(file.clone());
        let sealed = secrets.seal("sk-value").unwrap();
        assert_eq!(fs::read(&file).unwrap().len(), KEY_BYTES);
        let aside = unusable_files(&dir);
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(fs::read(dir.join(&aside[0])).unwrap(), b"too short");
        assert_eq!(SecretBox::new(file).open(&sealed), Opened::Value("sk-value".into()));
    }

    /// `ERROR_INVALID_FUNCTION` on Windows (FAT32/exFAT), `EPERM` on Linux (vfat).
    fn link_refused_with_code_1(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::from_raw_os_error(1))
    }

    fn link_unsupported(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }

    #[test]
    fn without_hard_links_the_key_file_is_written_directly() {
        for (label, link) in [("code1", link_refused_with_code_1 as LinkFn), ("unsupported", link_unsupported)] {
            let dir = util::test_dir(&format!("secret-nolink-{label}"));
            let file = dir.join("secret.key");
            let sealed = SecretBox::with_link(file.clone(), link).seal("sk-on-fat").unwrap_or_else(|e| panic!("{label}: {e}"));
            assert_eq!(fs::read(&file).unwrap().len(), KEY_BYTES, "{label}");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
            }
            let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
            assert_eq!(leftovers, vec!["secret.key".to_string()], "{label}");
            assert_eq!(SecretBox::new(file).open(&sealed), Opened::Value("sk-on-fat".into()), "{label}");
        }
    }

    /// Another process publishes its key between our link attempt and the direct write.
    fn link_unsupported_after_another_writer(_: &Path, to: &Path) -> std::io::Result<()> {
        fs::write(to, [9u8; KEY_BYTES]).unwrap();
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }

    #[test]
    fn without_hard_links_a_key_written_first_by_another_process_wins() {
        let dir = util::test_dir("secret-nolink-race");
        let file = dir.join("secret.key");
        let secrets = SecretBox::with_link(file.clone(), link_unsupported_after_another_writer);
        let sealed = secrets.seal("sk-race").unwrap();
        assert_eq!(fs::read(&file).unwrap(), [9u8; KEY_BYTES]);
        assert_eq!(SecretBox::new(file).open(&sealed), Opened::Value("sk-race".into()));
    }

    fn link_fails_otherwise(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("disk on fire"))
    }

    #[test]
    fn other_link_errors_still_fail_the_seal() {
        let dir = util::test_dir("secret-link-error");
        let file = dir.join("secret.key");
        assert!(SecretBox::with_link(file.clone(), link_fails_otherwise).seal("sk").is_err());
        assert!(!file.exists());
    }

    #[test]
    fn masks_like_the_typescript_kernel() {
        assert_eq!(mask_api_key(""), "");
        assert_eq!(mask_api_key("abc"), "ab****");
        assert_eq!(mask_api_key("sk-at-rest"), "sk-a****rest");
        assert_eq!(mask_api_key("123456789"), "1234****6789");
        assert!(is_sealed("afsec:v1:x") && is_sealed("afsec:v12:x") && !is_sealed("afsec:vx:y") && !is_sealed("sk"));
    }

    #[test]
    fn n11_fresh_nonce_bit_flips_truncation_and_wrong_key_are_refused() {
        const KEY: &str = "sk-test-0123456789abcdefPLAINTEXTMARKER";
        let dir = util::test_dir("secret-n11");
        let file = dir.join("secret.key");
        let box_a = SecretBox::new(file.clone());
        let a = box_a.seal(KEY).unwrap();
        let b = box_a.seal(KEY).unwrap();
        assert!(a.starts_with(PREFIX_V1));
        assert_ne!(a, b, "fresh nonce per seal");
        assert!(!a.contains(KEY));
        assert_eq!(box_a.seal("").unwrap(), "");
        assert_eq!(box_a.open(&a), Opened::Value(KEY.into()));

        // Flip one bit in nonce, tag, first and last ciphertext byte.
        let raw = util::base64url_decode(a.strip_prefix(PREFIX_V1).unwrap()).unwrap();
        for index in [0, 12, 28, raw.len() - 1] {
            let mut changed = raw.clone();
            changed[index] ^= 0x01;
            let tampered = format!("{PREFIX_V1}{}", util::base64url(&changed));
            assert_ne!(tampered, a);
            assert_eq!(box_a.open(&tampered), Opened::Corrupt, "byte {index}");
        }
        let truncated = format!("{PREFIX_V1}{}", util::base64url(&raw[..raw.len() - 1]));
        assert_eq!(box_a.open(&truncated), Opened::Corrupt);

        // Wrong 32-byte key cannot decrypt and yields empty via open_or_empty.
        let other_file = dir.join("other.key");
        fs::write(&other_file, [7u8; KEY_BYTES]).unwrap();
        let wrong = SecretBox::new(other_file);
        assert_eq!(wrong.open(&a), Opened::Corrupt);
        assert_eq!(wrong.open_or_empty("prov_1", &a), "");
        assert_eq!(box_a.open("afsec:v9:abc"), Opened::UnknownFormat);
    }
}
