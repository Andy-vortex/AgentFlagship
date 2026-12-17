//! Reading other tools' config files (sources.rs lists them). Callers check the user's consent
//! first; this module adds the file rules:
//! - only the documented path under the home folder, built from fixed parts;
//! - the real path (symlinks resolved) must stay inside the real documented folder, so a symlink
//!   never leads out of it;
//! - only a regular file, at most `limit` bytes; anything else reads as absent.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Largest config file read as text.
pub const TEXT_LIMIT: u64 = 1024 * 1024;
/// Largest database file opened (CC Switch).
pub const DB_LIMIT: u64 = 256 * 1024 * 1024;

/// The real path of `home/parts…` when it is a regular file inside the real folder that holds it
/// in the documented layout, and not larger than `limit`.
pub fn resolve(home: &Path, parts: &[&str], limit: u64) -> Option<PathBuf> {
    let (file, dirs) = parts.split_last()?;
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(['/', '\\'])) {
        return None;
    }
    let dir = dirs.iter().fold(home.to_path_buf(), |path, part| path.join(part));
    let real_dir = fs::canonicalize(&dir).ok()?;
    let real_file = fs::canonicalize(dir.join(file)).ok()?;
    if !real_file.starts_with(&real_dir) || real_file == real_dir {
        return None;
    }
    let meta = fs::metadata(&real_file).ok()?;
    (meta.is_file() && meta.len() <= limit).then_some(real_file)
}

/// The text of a documented config file, read under the rules above (lossy UTF-8).
pub fn read_text(home: &Path, parts: &[&str]) -> Option<String> {
    let path = resolve(home, parts, TEXT_LIMIT)?;
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(TEXT_LIMIT).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether the documented path exists at all (as `fs.existsSync`, without reading it).
pub fn exists(home: &Path, parts: &[&str]) -> bool {
    parts.iter().fold(home.to_path_buf(), |path, part| path.join(part)).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_documented_files_and_refuses_escapes() {
        let home = crate::util::test_dir("external-read");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(home.join(".claude").join("settings.json"), "{}").unwrap();
        assert_eq!(read_text(&home, &[".claude", "settings.json"]).as_deref(), Some("{}"));
        assert!(read_text(&home, &[".claude", "missing.json"]).is_none());
        assert!(read_text(&home, &[".claude", "..", "x"]).is_none());
        assert!(read_text(&home, &[".claude"]).is_none(), "a folder is not a file");

        fs::create_dir_all(home.join(".codex").join("config.toml")).unwrap();
        assert!(read_text(&home, &[".codex", "config.toml"]).is_none(), "a folder at the file's place");

        fs::create_dir_all(home.join(".big")).unwrap();
        fs::write(home.join(".big").join("f"), vec![b'x'; 2048]).unwrap();
        assert!(resolve(&home, &[".big", "f"], 1024).is_none());
        assert!(resolve(&home, &[".big", "f"], 4096).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_documented_folder_is_not_followed() {
        let home = crate::util::test_dir("external-read-link");
        let outside = crate::util::test_dir("external-read-outside");
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        fs::create_dir_all(home.join(".claude")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), home.join(".claude").join("settings.json")).unwrap();
        assert!(read_text(&home, &[".claude", "settings.json"]).is_none());
        // A link that stays inside the documented folder is fine.
        fs::write(home.join(".claude").join("real.json"), "{\"model\":\"m\"}").unwrap();
        fs::remove_file(home.join(".claude").join("settings.json")).unwrap();
        std::os::unix::fs::symlink(home.join(".claude").join("real.json"), home.join(".claude").join("settings.json")).unwrap();
        assert!(read_text(&home, &[".claude", "settings.json"]).is_some());
        // A file directly in home that links into another folder is refused.
        std::os::unix::fs::symlink(outside.join("secret.txt"), home.join(".aider.conf.yml")).unwrap();
        assert!(read_text(&home, &[".aider.conf.yml"]).is_none());
    }
}
