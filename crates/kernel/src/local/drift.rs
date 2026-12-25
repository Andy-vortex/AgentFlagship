//! Whether the user has changed the files a run changed (design 4.8, `delivery.rs`). Only reads the
//! user's folder, and never opens a file that is only in the cloud.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use sha1::{Digest, Sha1};

use super::mirror::Source;
use super::scan::Native;
use crate::worktree;

const GIT_LIMIT: Duration = Duration::from_secs(15);

/// One file of the run: its blob before and after, `None` where it does not exist.
#[derive(Debug, PartialEq)]
struct Change {
    rel: String,
    before: Option<String>,
    after: Option<String>,
}

/// `git diff --raw -z`: `:<mode> <mode> <blob> <blob> <status>` NUL path NUL, for every file.
fn parse(raw: &str) -> Option<Vec<Change>> {
    let mut fields = raw.split_terminator('\0');
    let mut out = Vec::new();
    while let Some(head) = fields.next() {
        let rel = fields.next()?.to_string();
        let parts: Vec<&str> = head.strip_prefix(':')?.split(' ').collect();
        let &[_, _, before, after, _] = parts.as_slice() else { return None };
        let blob = |id: &str| (!id.bytes().all(|b| b == b'0')).then(|| id.to_string());
        out.push(Change { rel, before: blob(before), after: blob(after) });
    }
    Some(out)
}

/// The blob id git gives the file's bytes (sha1 without filters, as every mirror records them).
/// `None` when nothing is there; an error when it is not a plain file, is only in the cloud, or
/// cannot be read.
pub(super) fn blob_of(path: &Path, source: &dyn Source) -> io::Result<Option<String>> {
    let stamp = match source.stamp(path) {
        Ok(stamp) => stamp,
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(None),
        Err(e) => return Err(e),
    };
    if !stamp.is_file || stamp.cloud {
        return Err(io::Error::other("not a readable plain file"));
    }
    let mut file = source.read(path)?;
    let mut sha = Sha1::new();
    sha.update(format!("blob {}\0", stamp.len));
    let mut buf = vec![0u8; 256 * 1024];
    let mut read = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
        read += n as u64;
    }
    if read != stamp.len {
        return Err(io::Error::other("changed while it was read"));
    }
    Ok(Some(crate::util::hex(&sha.finalize())))
}

/// The user's file at `rel` now.
#[derive(Debug, PartialEq)]
pub(super) enum Now {
    /// Its blob id; `None` when nothing is there.
    Is(Option<String>),
    /// A folder or a link stands there, or on the way to it.
    NoFile,
    /// It is there, but nobody can say what is in it: held by another program, no permission, only in
    /// the cloud.
    Unreadable,
}

pub(super) fn look(root: &Path, rel: &str) -> Now {
    if behind_a_link(root, rel) {
        return Now::NoFile;
    }
    let path = rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part));
    match blob_of(&path, &Native) {
        Ok(blob) => Now::Is(blob),
        Err(_) if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) => Now::NoFile,
        Err(_) => Now::Unreadable,
    }
}

/// A blob id is taken as still true this long at most: a receipt is drawn several times a second, and a
/// file may have 200 MiB. A program that puts back the old size and times after changing a file (seen at
/// once where the disk keeps a change time) is caught when this is over.
const KNOWN_FOR: Duration = Duration::from_secs(5);
/// A file changed this short a time before it was read is read again next time: on some disks
/// (FAT: two seconds) the next change could leave the same modification time.
const SETTLED: Duration = Duration::from_secs(3);

/// What a change of a file changes about it.
#[derive(Debug, Clone, PartialEq)]
struct Look {
    len: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
    /// Device, inode, and the time of the last change of any kind, which no program can set.
    #[cfg(unix)]
    unix: (u64, u64, i64, i64),
}

impl Look {
    fn at(path: &Path) -> Option<Look> {
        let meta = fs::symlink_metadata(path).ok()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Look {
            len: meta.len(),
            modified: meta.modified().ok()?,
            created: meta.created().ok(),
            #[cfg(unix)]
            unix: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

/// Blob ids of files as they were last read, for drawing receipts only. The write-back never asks it: it
/// reads every file itself right before it touches one.
#[derive(Default)]
struct Known(HashMap<PathBuf, (Look, String, Instant)>);

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

/// `blob_of`, without reading a file again that was read a moment ago and shows no change since.
fn known_blob(path: &Path, source: &dyn Source, known: &Mutex<Known>, now: Instant) -> io::Result<Option<String>> {
    let table = || known.lock().unwrap_or_else(|p| p.into_inner());
    let before = Look::at(path);
    if let Some(look) = &before
        && let Some((seen, blob, at)) = table().0.get(path)
        && seen == look
        && now.saturating_duration_since(*at) < KNOWN_FOR
    {
        return Ok(Some(blob.clone()));
    }
    let settled = before.as_ref().is_some_and(|l| SystemTime::now().duration_since(l.modified).is_ok_and(|age| age >= SETTLED));
    let blob = blob_of(path, source)?;
    let mut table = table();
    table.0.retain(|_, (_, _, at)| now.saturating_duration_since(*at) < KNOWN_FOR);
    match (&blob, before) {
        (Some(blob), Some(look)) if settled && Look::at(path).as_ref() == Some(&look) => {
            table.0.insert(path.to_path_buf(), (look, blob.clone(), now));
        }
        _ => {
            table.0.remove(path);
        }
    }
    Ok(blob)
}

/// Whether a folder on the way from `folder` to `rel` is a link now: what is behind it is not the
/// user's folder (the scan never follows one), so nothing there is read.
pub(super) fn behind_a_link(folder: &Path, rel: &str) -> bool {
    let mut path = folder.to_path_buf();
    let Some((parents, _)) = rel.rsplit_once('/') else { return false };
    parents.split('/').any(|part| {
        path.push(part);
        fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
    })
}

/// The files whose content in `folder` is neither the one before the run nor the one after it. A
/// file that cannot be read counts as changed: nobody can say it is still the same.
fn changed_in(folder: &Path, changes: &[Change], source: &dyn Source) -> Vec<String> {
    let differs = |c: &&Change| {
        let path = c.rel.split('/').fold(folder.to_path_buf(), |p, part| p.join(part));
        behind_a_link(folder, &c.rel)
            || known_blob(&path, source, &KNOWN, Instant::now()).map_or(true, |now| now != c.before && now != c.after)
    };
    changes.iter().filter(differs).map(|c| c.rel.clone()).collect()
}

/// Why nobody can say which files the user changed.
#[derive(Debug, Clone, PartialEq)]
pub enum Unseen {
    /// The folder is not there any more.
    Gone,
    /// The question had no answer: nothing is known of the folder.
    NoAnswer(String),
}

/// The files a local folder run changed that the user has changed too since the plan was approved;
/// empty, without looking at anything, for every other run.
pub async fn user_changed(run: &Value) -> Result<Vec<String>, Unseen> {
    if run["targetKind"] != super::work::LOCAL_FOLDER {
        return Ok(Vec::new());
    }
    let text = |key: &str| run[key].as_str().unwrap_or_default();
    let (base, candidate) = (text("originalSha"), text("candidateSha"));
    let args = ["diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-ext-diff", "--no-textconv", base, candidate, "--"];
    let out = worktree::git_limited(Path::new(text("workspace")), &args, GIT_LIMIT).await;
    if !out.ok {
        return Err(Unseen::NoAnswer(out.why().to_string()));
    }
    let changes = parse(&out.stdout).ok_or_else(|| Unseen::NoAnswer("git diff --raw: unexpected output".into()))?;
    let folder = PathBuf::from(text("workspaceKey"));
    tokio::task::spawn_blocking(move || {
        if !fs::metadata(&folder).is_ok_and(|m| m.is_dir()) {
            return Err(Unseen::Gone);
        }
        Ok(changed_in(&folder, &changes, &Native))
    })
    .await
    .map_err(|e| Unseen::NoAnswer(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::scan::Probe;
    use crate::util::test_dir;

    const HELLO: &str = "ce013625030ba8dba906f756967f9e9ca394464a"; // git hash-object of "hello\n"

    #[test]
    fn raw_diff_lines_are_read_exactly() {
        let zero = "0".repeat(40);
        let raw = format!(":100644 000000 {HELLO} {zero} D\0a b/中.txt\0:000000 100644 {zero} {HELLO} A\0新.txt\0");
        let expected = vec![
            Change { rel: "a b/中.txt".into(), before: Some(HELLO.into()), after: None },
            Change { rel: "新.txt".into(), before: None, after: Some(HELLO.into()) },
        ];
        assert_eq!(parse(&raw).unwrap(), expected);
        assert_eq!(parse("").unwrap(), []);
        for bad in ["x\0a\0", ":100644 100644 a M\0a\0", ":100644 100644 a b M\0"] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }

    /// Says one file is only in the cloud and fails the test when it is opened.
    struct Cloudy;
    impl Probe for Cloudy {
        fn open(&self, _: &Path) -> io::Result<()> {
            panic!("a cloud file was opened")
        }
        fn attributes(&self, _: &Path, _: &fs::Metadata) -> u32 {
            crate::local::scan::CLOUD_ATTRIBUTES
        }
    }
    impl Source for Cloudy {
        fn read(&self, _: &Path) -> io::Result<fs::File> {
            panic!("a cloud file was read")
        }
    }

    #[test]
    fn a_folder_replaced_by_a_link_counts_as_changed_and_is_not_followed() {
        let (dir, other) = (test_dir("drift-link"), test_dir("drift-link-other"));
        for root in [&dir, &other] {
            fs::create_dir_all(root.join("sub/deep")).unwrap();
            fs::write(root.join("sub/deep/a.txt"), "hello\n").unwrap();
        }
        let change = [Change { rel: "sub/deep/a.txt".into(), before: Some(HELLO.into()), after: None }];
        assert!(changed_in(&dir, &change, &Native).is_empty());
        fs::remove_dir_all(dir.join("sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.join("sub"), dir.join("sub")).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut link = std::process::Command::new("cmd");
            link.args(["/c", "mklink", "/J", "sub"]).arg(other.join("sub")).current_dir(&*dir).creation_flags(0x0800_0000);
            assert!(link.output().unwrap().status.success());
        }
        assert_eq!(fs::read(dir.join("sub/deep/a.txt")).unwrap(), b"hello\n", "the same bytes behind the link");
        assert_eq!(changed_in(&dir, &change, &Native), ["sub/deep/a.txt"]);
    }

    #[test]
    fn only_content_that_is_neither_side_counts() {
        let dir = test_dir("drift");
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        let change = |before: Option<&str>, after: Option<&str>| {
            [Change { rel: "a.txt".into(), before: before.map(str::to_string), after: after.map(str::to_string) }]
        };
        let other = "1".repeat(40);
        let now = |c: &[Change]| changed_in(&dir, c, &Native);
        assert!(now(&change(Some(HELLO), Some(&other))).is_empty(), "still the old content");
        assert!(now(&change(Some(&other), Some(HELLO))).is_empty(), "already the new content");
        assert_eq!(now(&change(Some(&other), Some(&other))), ["a.txt"]);
        assert_eq!(now(&change(None, Some(&other))), ["a.txt"], "the user made a file of that name");
        assert_eq!(changed_in(&dir, &change(Some(HELLO), None), &Cloudy), ["a.txt"], "a cloud file cannot be checked");
        fs::remove_file(dir.join("a.txt")).unwrap();
        assert_eq!(now(&change(Some(HELLO), Some(&other))), ["a.txt"], "the user deleted it");
        assert!(now(&change(Some(HELLO), None)).is_empty());
        fs::create_dir(dir.join("a.txt")).unwrap();
        assert_eq!(now(&change(Some(HELLO), Some(&other))), ["a.txt"], "a folder took its place");
    }

    /// Counts how often a file is read.
    #[derive(Default)]
    struct Counting(std::sync::atomic::AtomicUsize);
    impl Probe for Counting {
        fn open(&self, path: &Path) -> io::Result<()> {
            Native.open(path)
        }
        fn attributes(&self, path: &Path, meta: &fs::Metadata) -> u32 {
            Native.attributes(path, meta)
        }
    }
    impl Source for Counting {
        fn read(&self, path: &Path) -> io::Result<fs::File> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            fs::File::open(path)
        }
    }

    #[test]
    fn a_file_is_read_again_only_after_a_change_or_a_moment() {
        let dir = test_dir("drift-known");
        let path = dir.join("a.txt");
        let write = |text: &str, modified: SystemTime| {
            fs::write(&path, text).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        };
        let (source, known, start) = (Counting::default(), Mutex::default(), Instant::now());
        let blob = |at: Duration| known_blob(&path, &source, &known, start + at).unwrap();
        let reads = || source.0.swap(0, std::sync::atomic::Ordering::SeqCst);
        let (zero, long_ago) = (Duration::ZERO, SystemTime::now() - Duration::from_secs(3600));

        write("hello\n", long_ago);
        let first = blob(zero);
        assert_eq!(first.as_deref(), Some(HELLO));
        assert_eq!((blob(zero), reads()), (first.clone(), 1), "nothing changed");

        write("HELLO\n", long_ago + Duration::from_millis(1));
        let second = blob(zero);
        assert_ne!(second, first, "the same size, a millisecond later");
        // The size and the modification time of the old content: seen at once by the change time, and on
        // Windows when the moment is over.
        write("hello\n", long_ago + Duration::from_millis(1));
        assert_eq!(blob(if cfg!(unix) { zero } else { KNOWN_FOR }), first);
        fs::remove_file(&path).unwrap();
        assert_eq!(blob(zero), None);

        // Changed just now: another change could still leave the same time, so it is read every time.
        reads();
        write("hello\n", SystemTime::now());
        assert_eq!((blob(zero), blob(zero), reads()), (first.clone(), first, 2));
    }
}
