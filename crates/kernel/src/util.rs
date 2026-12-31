//! Small helpers shared by every module.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Milliseconds since the Unix epoch (the unit of every `*_at` column).
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Cryptographically random bytes from the operating system.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the operating system random source is unavailable");
    bytes
}

/// Lower-case hexadecimal text of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')).ok()
}

/// The first `len` characters of a random UUID v4 in its usual text form, the way the
/// TypeScript kernel builds ids (`randomUUID().slice(0, len)`), so both kernels write ids of the
/// same shape.
pub fn uuid_prefix(len: usize) -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex = hex(&b);
    let text = format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]);
    text[..len.min(text.len())].to_string()
}

pub fn sha256_base64url(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    base64url(&Sha256::digest(data))
}

pub fn sha256_base64(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(data))
}

/// Last `max` characters of a text (JavaScript `slice(-max)` counts UTF-16 units; this counts
/// Unicode scalar values, which only differs for characters outside the Basic Multilingual Plane).
pub fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max { text.to_string() } else { text.chars().skip(count - max).collect() }
}

/// An approximation of `localeCompare` for file names: case-insensitive first, then exact.
pub fn locale_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// A fresh, empty folder under the OS temp folder for unit tests, removed with everything in it
/// when the value is dropped (also when the test fails).
#[cfg(test)]
pub struct TestDir(std::path::PathBuf);

#[cfg(test)]
impl std::ops::Deref for TestDir {
    type Target = std::path::PathBuf;
    fn deref(&self) -> &std::path::PathBuf {
        &self.0
    }
}

#[cfg(test)]
impl AsRef<std::path::Path> for TestDir {
    fn as_ref(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
pub fn test_dir(label: &str) -> TestDir {
    let dir = std::env::temp_dir().join(format!("af-kernel-rs-{label}-{}", uuid_prefix(8)));
    // Fails on a folder that is there: two tests must never share one.
    std::fs::create_dir(&dir).unwrap_or_else(|e| panic!("cannot make the test folder {}: {e}", dir.display()));
    // The real path as the kernel's own `realpath` gives it: on Windows without the `\\?\`
    // prefix of `canonicalize`, which git and other programs cannot use.
    TestDir(crate::orchestrator::git_run::realpath(&dir).unwrap())
}

#[cfg(test)]
impl TestDir {
    /// A folder of this name inside.
    pub fn sub(&self, name: &str) -> TestDir {
        let dir = self.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }
}

/// `link` leads to the folder `target`: a junction on Windows, which needs no right, a symbolic link
/// elsewhere.
#[cfg(all(test, unix))]
pub fn dir_link(link: &std::path::Path, target: &std::path::Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(all(test, windows))]
pub fn dir_link(link: &std::path::Path, target: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    // `cmd` reads `x/pre` as the switch `/pre` unless the path is quoted, which it is only when it
    // has a space in it; with its own separators there is nothing to misread.
    let own = |path: &std::path::Path| path.to_string_lossy().replace('/', "\\");
    let out = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(own(link))
        .arg(own(target))
        .creation_flags(0x0800_0000)
        .output()
        .expect("cmd mklink /J must run");
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

/// The file at `path` cannot be read until this is dropped: opened by another program that shares
/// nothing on Windows, without any right elsewhere (which does not stop root).
#[cfg(test)]
pub struct Unreadable {
    #[cfg(windows)]
    _open: std::fs::File,
    #[cfg(unix)]
    path: std::path::PathBuf,
    /// What it has again after this.
    #[cfg(unix)]
    mode: u32,
}

#[cfg(test)]
impl Unreadable {
    pub fn new(path: &std::path::Path) -> Unreadable {
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            Unreadable { _open: std::fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap() }
        };
        #[cfg(unix)]
        let held = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
            Unreadable { path: path.to_path_buf(), mode: 0o644 }
        };
        assert!(std::fs::read(path).is_err(), "can still be read: {}", path.display());
        held
    }
}

#[cfg(all(test, unix))]
impl Drop for Unreadable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
    }
}

/// The user has no right to read the file at `path` until this is dropped; no program has it open.
#[cfg(test)]
pub struct NoRight {
    #[cfg(windows)]
    path: std::path::PathBuf,
    #[cfg(unix)]
    _none: Unreadable,
}

#[cfg(test)]
impl NoRight {
    pub fn new(path: &std::path::Path) -> NoRight {
        #[cfg(unix)]
        let denied = NoRight { _none: Unreadable::new(path) };
        #[cfg(windows)]
        let denied = {
            NoRight::icacls(path, &["/deny", "*S-1-1-0:(RD)"]);
            NoRight { path: path.to_path_buf() }
        };
        assert_eq!(std::fs::read(path).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied, "{}", path.display());
        denied
    }

    /// It has another place by now.
    pub fn moved_to(&mut self, path: &std::path::Path) {
        #[cfg(windows)]
        let at = &mut self.path;
        #[cfg(unix)]
        let at = &mut self._none.path;
        *at = path.to_path_buf();
    }

    /// The user cannot make a file in the folder at `path`; everything else goes on as before.
    pub fn to_add(path: &std::path::Path) -> NoRight {
        #[cfg(unix)]
        let denied = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o555)).unwrap();
            NoRight { _none: Unreadable { path: path.to_path_buf(), mode: 0o755 } }
        };
        #[cfg(windows)]
        let denied = {
            NoRight::icacls(path, &["/deny", "*S-1-1-0:(WD)"]);
            NoRight { path: path.to_path_buf() }
        };
        let tried = std::fs::write(path.join("tried"), "").unwrap_err();
        assert_eq!(tried.kind(), std::io::ErrorKind::PermissionDenied, "{}", path.display());
        denied
    }

    /// The user can read the file at `path` (in a folder of its own), but neither rename nor delete it.
    #[cfg(windows)]
    pub fn to_replace(path: &std::path::Path) -> [NoRight; 2] {
        let folder = path.parent().unwrap();
        NoRight::icacls(folder, &["/deny", "*S-1-1-0:(DC)"]);
        NoRight::icacls(path, &["/deny", "*S-1-1-0:(DE)"]);
        assert!(std::fs::read(path).is_ok(), "{}", path.display());
        [path, folder].map(|path| NoRight { path: path.to_path_buf() })
    }

    #[cfg(windows)]
    fn icacls(path: &std::path::Path, args: &[&str]) {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("icacls").arg(path).args(args).creation_flags(0x0800_0000).output().expect("icacls must run");
        assert!(out.status.success(), "icacls failed: {}", String::from_utf8_lossy(&out.stderr));
    }
}

#[cfg(all(test, windows))]
impl Drop for NoRight {
    fn drop(&mut self) {
        // In a test that failed it may be gone, and a second panic would hide what the first one said.
        if !std::thread::panicking() {
            NoRight::icacls(&self.path, &["/remove:d", "*S-1-1-0"]);
        }
    }
}

/// The file at `path` is being removed until this is dropped, as each one is for a moment when Git takes a work tree
/// away: it is still in its folder, and nobody can open it.
#[cfg(all(test, windows))]
pub struct BeingRemoved(#[allow(dead_code)] std::fs::File);

#[cfg(all(test, windows))]
impl BeingRemoved {
    pub fn new(path: &std::path::Path) -> BeingRemoved {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        const GENERIC_READ: u32 = 0x8000_0000;
        const DELETE_ON_CLOSE: u32 = 0x0400_0000;
        let open = |access: u32, flags: u32| {
            std::fs::OpenOptions::new().read(true).access_mode(access).share_mode(7).custom_flags(flags).open(path).unwrap()
        };
        let kept = open(GENERIC_READ, 0);
        drop(open(GENERIC_READ | DELETE, DELETE_ON_CLOSE));
        assert_eq!(std::fs::File::open(path).unwrap_err().kind(), std::io::ErrorKind::PermissionDenied, "{}", path.display());
        assert!(path.symlink_metadata().is_ok(), "gone already: {}", path.display());
        BeingRemoved(kept)
    }
}

/// The user may not look into the folder at `path` until this is dropped (which does not stop root).
#[cfg(test)]
pub struct NoEntry(std::path::PathBuf);

#[cfg(test)]
impl NoEntry {
    pub fn new(path: &std::path::Path) -> NoEntry {
        #[cfg(windows)]
        NoRight::icacls(path, &["/deny", "*S-1-1-0:(RD)", "*S-1-1-0:(OI)(CI)(IO)(R)"]);
        #[cfg(unix)]
        NoEntry::mode(path, 0o000);
        assert!(std::fs::read_dir(path).is_err(), "can still be read: {}", path.display());
        NoEntry(path.to_path_buf())
    }

    #[cfg(unix)]
    fn mode(path: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[cfg(test)]
impl Drop for NoEntry {
    fn drop(&mut self) {
        #[cfg(windows)]
        NoRight::icacls(&self.0, &["/remove:d", "*S-1-1-0"]);
        #[cfg(unix)]
        NoEntry::mode(&self.0, 0o755);
    }
}

/// A database in its own [`TestDir`]; the connection closes before the folder is removed.
#[cfg(test)]
pub struct TestConn {
    conn: rusqlite::Connection,
    _dir: TestDir,
}

#[cfg(test)]
impl std::ops::Deref for TestConn {
    type Target = rusqlite::Connection;
    fn deref(&self) -> &rusqlite::Connection {
        &self.conn
    }
}

#[cfg(test)]
impl std::ops::DerefMut for TestConn {
    fn deref_mut(&mut self) -> &mut rusqlite::Connection {
        &mut self.conn
    }
}

#[cfg(test)]
impl TestConn {
    pub fn dir(&self) -> &std::path::Path {
        &self._dir
    }
}

#[cfg(test)]
pub fn test_conn(label: &str) -> TestConn {
    let dir = test_dir(label);
    TestConn { conn: crate::db::open_database(&dir).unwrap().conn, _dir: dir }
}

#[cfg(test)]
#[path = "util_seed_tests.rs"]
pub(crate) mod seed;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_prefix_has_the_typescript_shape() {
        let id = uuid_prefix(10);
        assert_eq!(id.len(), 10);
        assert_eq!(&id[8..9], "-");
        assert!(id[..8].chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(tail_chars("ab", 3), "ab");
        assert_eq!(tail_chars("一二三四", 2), "三四");
    }
}
