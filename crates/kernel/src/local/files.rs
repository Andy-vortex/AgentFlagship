//! The one thing the routes write on disk, inside `<data>/local/<id>` only: the last report. And how it is told that
//! a folder there is what its name says. A test reads the route files to hold that nothing else there writes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::registry;

const REPORT: &str = "report.json";

/// `<data>/local/<id>` with the data folder's real path; `None` unless `id` is a project id.
pub fn base(data_dir: &Path, id: &str) -> Option<PathBuf> {
    let ok = id.len() == 12 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    ok.then(|| registry::normalize(data_dir).join("local").join(id))
}

fn refuse(why: &str) -> io::Error {
    io::Error::other(why.to_string())
}

/// A link or, on Windows, a junction stands at `path`. Never follows it; nothing there is `false`.
pub fn is_link(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type().is_symlink()),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(false),
        Err(e) => Err(e),
    }
}

/// `base` is a real folder (not a link or junction) sitting exactly where its name says, and has
/// nothing to do with the user's folder `root`. `Ok(false)` when there is no such folder.
pub(super) fn is_ours(base: &Path, root: &Path) -> io::Result<bool> {
    if !stands(base)? {
        return Ok(false);
    }
    let root = registry::normalize(root);
    if root.starts_with(base) || base.starts_with(&root) {
        return Err(refuse("the project's data folder and the user's folder overlap"));
    }
    Ok(true)
}

/// [`is_ours`] without a look at the user's folder: for reading what is kept about it.
pub(super) fn stands(base: &Path) -> io::Result<bool> {
    let meta = match fs::symlink_metadata(base) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(refuse("the project's data folder is not a plain folder"));
    }
    let real = registry::normalize(base);
    if real != base {
        return Err(refuse("the project's data folder is somewhere else"));
    }
    Ok(true)
}

/// Whether `name` is a report temporary file created by [`write_report`] (current unique format
/// `report.json.<pid>-<seq>-<12-hex>.tmp` or legacy fixed `report.json.tmp`).
pub(super) fn is_report_tmp_name(name: &str) -> bool {
    crate::fsutil::is_temp_file_name(name, REPORT)
}

/// Keeps the last report next to the copy, so it is there after a restart.
pub fn write_report(data_dir: &Path, id: &str, root: &Path, report: &Value) -> io::Result<()> {
    let base = base(data_dir, id).ok_or_else(|| refuse("not a project id"))?;
    if !is_ours(&base, root)? {
        return Err(refuse("the project has no data folder"));
    }
    let data = report.to_string();
    let (tmp, mut file) = crate::fsutil::create_new_temp_file(&base, REPORT)?;
    let write_result = std::io::Write::write_all(&mut file, data.as_bytes());
    drop(file);
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, base.join(REPORT)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

pub fn read_report(data_dir: &Path, id: &str) -> Option<Value> {
    serde_json::from_slice(&fs::read(base(data_dir, id)?.join(REPORT)).ok()?).ok()
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
