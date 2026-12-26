//! The two things the routes write or delete on disk, both inside `<data>/local/<id>` only: the
//! last report, and the whole internal copy when the user removes the project. A test reads the
//! route files to hold that nothing else there writes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::registry;

const REPORT: &str = "report.json";
const DELETE_ATTEMPTS: u32 = 3;
const DELETE_PAUSE: Duration = Duration::from_millis(200);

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

/// Deletes `<data>/local/<id>` and nothing else. The user's folder is only compared with. Links
/// inside the copy are removed, never followed (`std::fs::remove_dir_all`). Done when nothing is there.
pub fn remove_copy(data_dir: &Path, id: &str, root: &Path) -> io::Result<()> {
    let base = base(data_dir, id).ok_or_else(|| refuse("not a project id"))?;
    let mut last = Ok(());
    for attempt in 0..DELETE_ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(DELETE_PAUSE);
        }
        if !is_ours(&base, root)? {
            return Ok(());
        }
        last = fs::remove_dir_all(&base);
        if last.is_ok() {
            return Ok(());
        }
    }
    last
}

/// Keeps the last report next to the copy, so it is there after a restart.
pub fn write_report(data_dir: &Path, id: &str, root: &Path, report: &Value) -> io::Result<()> {
    let base = base(data_dir, id).ok_or_else(|| refuse("not a project id"))?;
    if !is_ours(&base, root)? {
        return Err(refuse("the project has no data folder"));
    }
    let tmp = base.join("report.json.tmp");
    if fs::symlink_metadata(&tmp).is_ok_and(|m| !m.is_file()) {
        return Err(refuse("something else stands where the report is written"));
    }
    fs::write(&tmp, report.to_string())?;
    fs::rename(&tmp, base.join(REPORT))
}

pub fn read_report(data_dir: &Path, id: &str) -> Option<Value> {
    serde_json::from_slice(&fs::read(base(data_dir, id)?.join(REPORT)).ok()?).ok()
}
