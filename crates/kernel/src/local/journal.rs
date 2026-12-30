//! Write-back journal format, Git blob SHA-1 hashing, and atomic journal persistence.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::{fsutil, util, workspace_files};

pub(crate) const JOURNAL_VERSION: u32 = 1;
pub(crate) const JOURNAL_FILE: &str = "journal.json";

static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_TMP_NAME_TRIES: usize = 64;

fn next_tmp_name() -> String {
    let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nonce = util::hex(&util::random_bytes::<6>());
    format!("{JOURNAL_FILE}.{pid}-{seq}-{nonce}.tmp")
}

/// Whether `name` is a journal temporary file created by [`write`] (current unique format
/// `journal.json.<pid>-<seq>-<12-hex>.tmp` or legacy fixed `journal.json.tmp`).
pub(crate) fn is_tmp_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".tmp") else {
        return false;
    };
    if stem == JOURNAL_FILE {
        return true;
    }
    let Some(tag) = stem.strip_prefix(JOURNAL_FILE).and_then(|s| s.strip_prefix('.')) else {
        return false;
    };
    let mut parts = tag.split('-');
    let (Some(pid), Some(seq), Some(nonce), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit())
        && nonce.len() == 12
        && nonce.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OpKind {
    Add,
    Modify,
    Delete,
    Chmod,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OpStatus {
    Pending,
    Done,
    RolledBack,
    Kept,
}

/// The file is nowhere: a power cut on a FAT volume can lose the one a rename was moving (`PuttingBack`
/// is only for that), or its folder was taken away in the middle of it and never came back.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Mark {
    /// The user's file is being put back: if it is nowhere now, it is not deleted but lost.
    PuttingBack,
    /// It was lost, and the target is (being) made anew from `pre`.
    FromBackup,
    /// It was lost, and there is no intact `pre` either.
    Lost,
}

/// What is under the name of a file, by its content alone.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Now {
    /// As before the write-back; for a new file: nothing.
    Old,
    /// What the write-back writes.
    New,
    /// Something else, a folder or a link too: the user's.
    Other,
    /// Nothing, though there was a file before the write-back.
    Absent,
    /// There, but it cannot be read now.
    Unreadable,
    /// Not looked at: its folder is not there, or a link leads to it.
    Unseen,
}

/// What a look at a file found, after everything was done that could be. All that the user is told of the
/// file comes from here.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct End {
    pub now: Now,
    /// The write-back never got as far as this file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untouched: bool,
    /// The content from before the write-back is (also) beside the file, under this path in the folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aside: Option<String>,
    /// The same, in the folder of the journal: the backup, compared just now, or a copy set aside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<String>,
    /// There is no such copy that could be compared, but this one is there and cannot be read now: whether it is as it
    /// was is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    /// The number of the error with which it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_code: Option<i32>,
    /// It was set aside, and is not there: whoever took the folder away took it along, under this name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_along: Option<String>,
    /// Temporary files of ours that went the same way, by their paths in the folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strays: Vec<String>,
}

/// What was beside a file under our names and is not to be seen there any more: another folder may be in the
/// place of the one that has it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Away {
    /// The name the user's file had been given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    /// The names of what was ours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temps: Vec<String>,
    /// These were there for certain, and nothing here removed them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sure: bool,
    /// A recovery found the folder missing: whatever is in its place now is another one, or was away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// Those of our names that were given again since, where the folder is now: they do not tell that it is the
    /// one from before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anew: Vec<String>,
}

impl Away {
    pub fn is_nothing(&self) -> bool {
        *self == Away::default()
    }
}

/// The last state reached in the per-op state machine of 乙.2 第 3 步 (M0–M7, D0–D3, A0–A4, C0–C1),
/// serialized as the id itself: "M0", "M1", ...
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    M0,
    M1,
    M2,
    M3,
    M4,
    M5,
    M6,
    M7,
    D0,
    D1,
    D2,
    D3,
    A0,
    A1,
    A2,
    A3,
    A4,
    C0,
    C1,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Direction {
    Forward,
    Restore,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum JournalState {
    Probing,
    Prepared,
    RollingBack,
    Applied,
    RolledBack,
    Recovered,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JournalProbe {
    pub dir: String,
    pub src: String,
    pub dst: String,
}

/// What a file has besides its content. A journal from before these were kept says nothing of them: then what the
/// file has now stays as it is.
///
/// The marks are the permission bits (`0o777`) on Linux and macOS, and on Windows the attributes read-only, hidden
/// and system, see `writeback::helpers::marks`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Traits {
    /// The path of the user's file as their disk spells it, when that is another way than `path` (`A.TXT`, and the
    /// member calls it `a.txt`). A file that is put there gets this name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spelled: Option<String>,
    /// Its marks before the write-back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<u32>,
    /// Those the write-back gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u32>,
    /// Of an undo: the marks to give, if the file still has those that the write-back gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<Back>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Back {
    pub to: u32,
    /// `None`: there is no file now.
    pub from: Option<u32>,
}

impl Traits {
    pub fn is_nothing(&self) -> bool {
        *self == Traits::default()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JournalOp {
    /// As the member and the copy call it; see [`JournalOp::place`].
    pub path: String,
    pub kind: OpKind,
    pub old_hash: Option<String>,
    pub new_hash: Option<String>,
    pub old_mode: Option<u32>,
    pub new_mode: Option<u32>,
    pub tmp: String,
    pub old: String,
    pub rtmp: String,
    pub pre: Option<String>,
    pub post: Option<String>,
    pub replaced: bool,
    pub status: OpStatus,
    pub phase: Phase,
    pub dir: Direction,
    pub rescued: Vec<String>,
    /// The volume has no hard links: files get their names with a rename that replaces nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_rename: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Mark>,
    /// What stays beside the target under one of our names, see [`super::writeback::Recovered::left`]. With a
    /// `/` at the end: a folder or a link, which is not ours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
    #[serde(default, skip_serializing_if = "Away::is_nothing")]
    pub away: Away,
    /// The last look, by which the journal was closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<End>,
    #[serde(default, skip_serializing_if = "Traits::is_nothing")]
    pub traits: Traits,
}

impl JournalOp {
    /// The path of the file as the user's disk spells it: everything that is looked at, moved or put there goes by it.
    pub fn place(&self) -> &str {
        self.traits.spelled.as_deref().unwrap_or(&self.path)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Journal {
    pub version: u32,
    pub id: String,
    pub root: PathBuf,
    pub algo: String,
    pub state: JournalState,
    pub created_at_ms: i64,
    pub planned_dirs: Vec<String>,
    pub created_dirs: Vec<String>,
    #[serde(default)]
    pub probes: Vec<JournalProbe>,
    pub ops: Vec<JournalOp>,
    pub outcome: Option<String>,
}

const STREAM_BUF_BYTES: usize = 64 * 1024;

/// Git's object id of a blob (SHA-1): sha1("blob <len>\0" + bytes), lower-case hex.
pub(crate) fn blob_id_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    util::hex(&hasher.finalize())
}

/// Same, streamed from an open file of `len` bytes; Err if fewer or more bytes than `len` are read
/// (the file changed while it was read).
pub(crate) fn blob_id_reader(file: &mut File, len: u64) -> io::Result<String> {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {len}\0").as_bytes());
    let mut buf = [0u8; STREAM_BUF_BYTES];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > len {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "file grew while hashing"));
        }
        hasher.update(&buf[..n]);
    }
    if total != len {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file shrank while hashing"));
    }
    Ok(util::hex(&hasher.finalize()))
}

/// Nothing is at the path: no such name, or a folder on the way to it is a file. Linux and macOS
/// tell the two apart (`ENOTDIR`), Windows does not; the write-back treats them alike everywhere.
pub(crate) fn is_absent(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

impl Journal {
    /// Not over yet: `recover_each` still has to end it.
    pub(crate) fn is_open(&self) -> bool {
        matches!(self.state, JournalState::Probing | JournalState::Prepared | JournalState::RollingBack)
    }
}

/// The blob id of the regular file at `path`, not following a final link:
/// Ok(None) when nothing is there; Err(kind = InvalidInput) when it is a link, a directory or
/// anything but a regular file. Any other error: a file that cannot be read now, of which nobody can
/// say what is in it.
pub(crate) fn blob_id_file(path: &Path) -> io::Result<Option<String>> {
    match workspace_files::try_open_regular(path) {
        Ok(Some((mut file, len))) => blob_id_reader(&mut file, len).map(Some),
        Ok(None) => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")),
        Err(e) if is_absent(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
thread_local! {
    /// Set by tests with so many journals that waiting for the disk is most of what they do.
    pub(crate) static NO_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `sync_all`.
pub(crate) fn sync_file(file: &File) -> io::Result<()> {
    #[cfg(test)]
    if NO_SYNC.get() {
        return Ok(());
    }
    file.sync_all()
}

/// One step on the disk that can fail. Tests can have it fail, and print which one did.
#[cfg(not(test))]
fn step<T>(_what: &'static str, _at: &Path, mut run: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    run()
}
#[cfg(test)]
use super::evidence_tests::step;

/// Sync a directory on POSIX; no-op on Windows where opening a directory requires a
/// Windows-specific flag and NTFS metadata journaling already makes renames durable.
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let opened = step("open the folder to sync it", dir, || File::open(dir))?;
        step("sync the folder", dir, || sync_file(&opened))
    }
    #[cfg(not(unix))]
    {
        step("open the folder to sync it", dir, || Ok(()))?;
        step("sync the folder", dir, || Ok(()))
    }
}

/// An error of the disk that has the data of the program. It has no number any more that could be taken for one of the
/// user's files: none of them is in use, or closed to the user, because the program cannot write its own.
#[derive(Debug)]
struct Own(io::Error);

impl std::fmt::Display for Own {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Own {}

/// `error`, of a file or a folder of the program's own.
pub(crate) fn own(error: io::Error) -> io::Error {
    if is_own(&error) { error } else { io::Error::other(Own(error)) }
}

pub(crate) fn is_own(error: &io::Error) -> bool {
    inside_own(error).is_some()
}

/// What the system said of a file of the program's own.
pub(crate) fn inside_own(error: &io::Error) -> Option<&io::Error> {
    error.get_ref()?.downcast_ref::<Own>().map(|Own(error)| error)
}

/// Atomically replace `<dir>/journal.json`: write a brand-new temporary file
/// `<dir>/journal.json.<pid>-<seq>-<12-hex>.tmp` via `create_new(true)` (0600 on POSIX via
/// `fsutil::owner_only_create`), `sync_all`, rename over, then sync the directory on POSIX.
/// Never truncates any existing file; removes the temp file it created on write/sync/rename error.
/// The error is [`own`].
pub(crate) fn write(dir: &Path, journal: &Journal) -> io::Result<()> {
    replace(dir, journal).map_err(own)
}

fn create_tmp_file(dir: &Path) -> io::Result<(PathBuf, File)> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    fsutil::owner_only_create(&mut opts);
    let mut last_err = None;
    for _ in 0..MAX_TMP_NAME_TRIES {
        let tmp = dir.join(next_tmp_name());
        match opts.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::AlreadyExists, "could not pick a fresh journal temp name")))
}

fn replace(dir: &Path, journal: &Journal) -> io::Result<()> {
    fsutil::ensure_private_dir(dir)?;
    let data = serde_json::to_vec_pretty(journal).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let target = dir.join(JOURNAL_FILE);
    let (tmp, mut file) = step("open the new journal", dir, || create_tmp_file(dir))?;
    let write_result = (|| -> io::Result<()> {
        step("write the new journal", dir, || file.write_all(&data))?;
        step("sync the new journal", dir, || sync_file(&file))?;
        Ok(())
    })();
    drop(file);
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = step("rename the new journal", dir, || fs::rename(&tmp, &target)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    sync_dir(dir)?;
    Ok(())
}

/// Read `<dir>/journal.json`; version != 1 returns `Err(InvalidData)`.
pub(crate) fn read(dir: &Path) -> io::Result<Journal> {
    let raw = step("read the journal", dir, || fs::read(dir.join(JOURNAL_FILE)))?;
    let journal: Journal = serde_json::from_slice(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if journal.version != JOURNAL_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unsupported journal version {}", journal.version)));
    }
    Ok(journal)
}

/// Sub-directories of `journal_root` whose journal is not in a final state
/// (Prepared / RollingBack), sorted by name. Unreadable journals are returned too (as Err items)
/// so the caller can report them; never deleted here.
pub(crate) fn list_unfinished(journal_root: &Path) -> io::Result<Vec<(PathBuf, io::Result<Journal>)>> {
    let rd = match fs::read_dir(journal_root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    for entry in rd {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            dirs.push((name, entry.path()));
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (_, path) in dirs {
        match read(&path) {
            Ok(j) if matches!(j.state, JournalState::Probing | JournalState::Prepared | JournalState::RollingBack) => {
                out.push((path, Ok(j)));
            }
            Ok(_) => {}
            Err(e) => out.push((path, Err(e))),
        }
    }
    Ok(out)
}

/// Move `<journal_root>/<id>` to `<dest_root>/<id>` (same volume: rename; refuse when the
/// journal is not in a final state).
pub(crate) fn archive(journal_root: &Path, id: &str, dest_root: &Path) -> io::Result<PathBuf> {
    let src = journal_root.join(id);
    let journal = read(&src)?;
    if journal.is_open() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "journal is not in a final state"));
    }
    step("make the folder of what is over", dest_root, || fsutil::ensure_private_dir(dest_root))?;
    let dst = dest_root.join(id);
    step("file the journal", &src, || fs::rename(&src, &dst))?;
    Ok(dst)
}

/// Copy `src` to a new file `dst` (create_new, 0600 on POSIX), hashing what is written; sync_all.
/// Returns the blob id of the bytes copied. `dst` is a file of the program's: an error of it is [`own`].
pub(crate) fn copy_hashed(src: &mut File, len: u64, dst: &Path) -> io::Result<String> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    fsutil::owner_only_create(&mut opts);
    let mut out = opts.open(dst).map_err(own)?;
    let result = (|| -> io::Result<String> {
        let mut hasher = Sha1::new();
        hasher.update(format!("blob {len}\0").as_bytes());
        let mut buf = [0u8; STREAM_BUF_BYTES];
        let mut total: u64 = 0;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > len {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "source grew while copying"));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(own)?;
        }
        if total != len {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "source shrank while copying"));
        }
        sync_file(&out).map_err(own)?;
        Ok(util::hex(&hasher.finalize()))
    })();
    if result.is_err() {
        drop(out);
        let _ = fs::remove_file(dst);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::process::Command;

    use crate::util::test_dir;

    fn sample_journal(id: &str, state: JournalState) -> Journal {
        Journal {
            version: JOURNAL_VERSION,
            id: id.to_string(),
            root: PathBuf::from("root-placeholder"),
            algo: "sha1".to_string(),
            state,
            created_at_ms: 1766217600000,
            planned_dirs: vec![],
            created_dirs: vec![],
            probes: vec![],
            ops: vec![],
            outcome: None,
        }
    }

    // L5 rule 9: known byte sequences produce exact Git blob SHA-1 ids.
    #[test]
    fn blob_ids_match_git_for_known_bytes() {
        assert_eq!(blob_id_bytes(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
        assert_eq!(blob_id_bytes(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
    }

    // L5 rule 9: streaming blob hash matches `git hash-object --no-filters` on binary and CRLF files.
    #[test]
    fn blob_id_file_matches_git_hash_object_without_filters() {
        let dir = test_dir("journal-j2");
        let big = dir.join("big.bin");
        let mut buf = Vec::with_capacity(3 * 1024 * 1024);
        let mut state: u64 = 0x1234_5678_9abc_def0;
        for i in 0..(3 * 1024 * 1024) {
            if i % 1024 == 0 {
                buf.push(b'\r');
            } else if i % 1024 == 1 {
                buf.push(b'\n');
            } else if i % 1024 == 2 {
                buf.push(0);
            } else {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                buf.push((state >> 33) as u8);
            }
        }
        fs::write(&big, &buf).unwrap();

        let crlf = dir.join("crlf.txt");
        fs::write(&crlf, b"a\r\nb\r\n").unwrap();

        for file in [&big, &crlf] {
            let mut cmd = Command::new("git");
            cmd.current_dir(&*dir).args(["hash-object", "--no-filters"]).arg(file);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let out = cmd.output().expect("git hash-object must run");
            assert!(out.status.success(), "git hash-object failed: {out:?}");
            let expected = String::from_utf8(out.stdout).unwrap().trim().to_string();
            let actual = blob_id_file(file).unwrap().expect("file exists");
            assert_eq!(actual, expected, "mismatch for {}", file.display());
        }
    }

    // L5 rule 9: missing file returns Ok(None), while directories and symlinks return InvalidInput.
    #[test]
    fn blob_id_file_absent_is_none_dir_or_link_is_error() {
        let dir = test_dir("journal-j3");
        assert_eq!(blob_id_file(&dir.join("missing.txt")).unwrap(), None);

        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        let err = blob_id_file(&sub).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        #[cfg(unix)]
        {
            let target = dir.join("real.txt");
            fs::write(&target, b"hi").unwrap();
            let link = dir.join("link.txt");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let err = blob_id_file(&link).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
    }

    // L5 rule 9: blob_id_reader rejects a file whose length does not match `len`.
    #[test]
    fn blob_id_reader_errors_when_the_length_is_wrong() {
        let dir = test_dir("journal-j4");
        let path = dir.join("five.bin");
        fs::write(&path, b"12345").unwrap();

        let mut f1 = File::open(&path).unwrap();
        assert!(blob_id_reader(&mut f1, 6).is_err());

        let mut f2 = File::open(&path).unwrap();
        assert!(blob_id_reader(&mut f2, 4).is_err());
    }

    // L5 rule 1: documented journal JSON example parses and round-trips with identical key sets.
    #[test]
    fn journal_format_matches_the_documented_example() {
        const EXAMPLE: &str = r#"{
  "version": 1,
  "id": "wb_3f2a9c01",
  "root": "/home/u/项目 A",
  "algo": "sha1",
  "state": "prepared",
  "createdAtMs": 1766217600000,
  "plannedDirs": ["docs/新"],
  "createdDirs": [],
  "probes": [],
  "ops": [
    {"path": "src/a.txt", "kind": "modify", "oldHash": "ce013625030ba8dba906f756967f9e9ca394464a",
     "newHash": "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391", "oldMode": 33188, "newMode": 33188,
     "tmp": ".agentoffice-0123456789abcdef0123456789abcdef.tmp",
     "old": ".agentoffice-11111111111111111111111111111111.old",
     "rtmp": ".agentoffice-fedcba9876543210fedcba9876543210.tmp",
     "pre": "pre/0", "post": "new/0", "replaced": false, "status": "pending",
     "phase": "M0", "dir": "forward", "rescued": []},
    {"path": "docs/新/说明.md", "kind": "add", "oldHash": null,
     "newHash": "ce013625030ba8dba906f756967f9e9ca394464a", "oldMode": null, "newMode": 33188,
     "tmp": ".agentoffice-00000000000000000000000000000001.tmp",
     "old": ".agentoffice-22222222222222222222222222222222.old",
     "rtmp": ".agentoffice-00000000000000000000000000000002.tmp",
     "pre": null, "post": "new/1", "replaced": false, "status": "pending",
     "phase": "A0", "dir": "forward", "rescued": []},
    {"path": "old.log", "kind": "delete", "oldHash": "ce013625030ba8dba906f756967f9e9ca394464a",
     "newHash": null, "oldMode": 33188, "newMode": null,
     "tmp": ".agentoffice-00000000000000000000000000000003.tmp",
     "old": ".agentoffice-33333333333333333333333333333333.old",
     "rtmp": ".agentoffice-00000000000000000000000000000004.tmp",
     "pre": "pre/2", "post": null, "replaced": false, "status": "pending",
     "phase": "D0", "dir": "forward", "rescued": []}
  ],
  "outcome": null
}"#;
        let orig_val: serde_json::Value = serde_json::from_str(EXAMPLE).unwrap();
        let parsed: Journal = serde_json::from_str(EXAMPLE).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.id, "wb_3f2a9c01");
        assert_eq!(parsed.root, PathBuf::from("/home/u/项目 A"));
        assert_eq!(parsed.algo, "sha1");
        assert_eq!(parsed.state, JournalState::Prepared);
        assert_eq!(parsed.created_at_ms, 1766217600000);
        assert_eq!(parsed.planned_dirs, vec!["docs/新"]);
        assert!(parsed.created_dirs.is_empty());
        assert_eq!(parsed.ops.len(), 3);
        assert_eq!(parsed.ops[0].kind, OpKind::Modify);
        assert_eq!(parsed.ops[0].phase, Phase::M0);
        assert_eq!(parsed.ops[0].dir, Direction::Forward);
        assert!(parsed.probes.is_empty());
        assert_eq!(parsed.ops[1].kind, OpKind::Add);
        assert_eq!(parsed.ops[1].phase, Phase::A0);
        assert_eq!(parsed.ops[2].kind, OpKind::Delete);
        assert_eq!(parsed.ops[2].phase, Phase::D0);
        assert_eq!(parsed.outcome, None);

        let re_val = serde_json::to_value(&parsed).unwrap();
        let keys = |v: &serde_json::Value| -> BTreeSet<String> { v.as_object().unwrap().keys().cloned().collect() };
        assert_eq!(keys(&re_val), keys(&orig_val));
        for (a, b) in re_val["ops"].as_array().unwrap().iter().zip(orig_val["ops"].as_array().unwrap()) {
            assert_eq!(keys(a), keys(b));
        }
    }

    // L5 rule 1: journal::write atomically replaces journal.json without leaving .tmp behind.
    #[test]
    fn write_replaces_atomically_and_round_trips() {
        let dir = test_dir("journal-j6");
        let j1 = sample_journal("wb1", JournalState::Prepared);
        write(&dir, &j1).unwrap();
        let mut j2 = j1.clone();
        j2.state = JournalState::Applied;
        j2.outcome = Some("forward".to_string());
        write(&dir, &j2).unwrap();

        let loaded = read(&dir).unwrap();
        assert_eq!(loaded, j2);

        let names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec![JOURNAL_FILE.to_string()]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join(JOURNAL_FILE)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    // L5 rule 1: journal::read refuses any unknown journal version.
    #[test]
    fn read_refuses_an_unknown_version() {
        let dir = test_dir("journal-j7");
        let mut j = sample_journal("wb_v2", JournalState::Prepared);
        j.version = 2;
        fs::write(dir.join(JOURNAL_FILE), serde_json::to_vec(&j).unwrap()).unwrap();
        let err = read(&dir).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    // L5 rule 7: list_unfinished returns only Prepared, RollingBack, and unreadable journals.
    #[test]
    fn list_unfinished_returns_only_prepared_and_rolling_back() {
        let root = test_dir("journal-j8");
        let states = [
            ("01-prepared", JournalState::Prepared),
            ("02-rolling", JournalState::RollingBack),
            ("03-applied", JournalState::Applied),
            ("04-rolledback", JournalState::RolledBack),
            ("05-recovered", JournalState::Recovered),
        ];
        for (name, st) in states {
            let sub = root.join(name);
            write(&sub, &sample_journal(name, st)).unwrap();
        }
        let bad = root.join("06-corrupt");
        fs::create_dir(&bad).unwrap();
        fs::write(bad.join(JOURNAL_FILE), b"{not valid json").unwrap();

        let items = list_unfinished(&root).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].0.file_name().unwrap(), "01-prepared");
        assert_eq!(items[0].1.as_ref().unwrap().state, JournalState::Prepared);
        assert_eq!(items[1].0.file_name().unwrap(), "02-rolling");
        assert_eq!(items[1].1.as_ref().unwrap().state, JournalState::RollingBack);
        assert_eq!(items[2].0.file_name().unwrap(), "06-corrupt");
        assert!(items[2].1.is_err());

        // Nothing deleted.
        for name in ["01-prepared", "02-rolling", "03-applied", "04-rolledback", "05-recovered", "06-corrupt"] {
            assert!(root.join(name).is_dir(), "{name} should still exist");
        }
    }

    // L5 rule 7: archive moves final journals and refuses non-final journals.
    #[test]
    fn archive_moves_final_journals_only() {
        let root = test_dir("journal-j9-src");
        let dest = test_dir("journal-j9-dst");

        let applied = sample_journal("done1", JournalState::Applied);
        write(&root.join("done1"), &applied).unwrap();
        let prep = sample_journal("wip1", JournalState::Prepared);
        write(&root.join("wip1"), &prep).unwrap();
        let probing = sample_journal("probe1", JournalState::Probing);
        write(&root.join("probe1"), &probing).unwrap();

        let moved = archive(&root, "done1", &dest).unwrap();
        assert_eq!(moved, dest.join("done1"));
        assert!(!root.join("done1").exists());
        assert_eq!(read(&moved).unwrap(), applied);

        assert!(archive(&root, "wip1", &dest).is_err());
        assert!(root.join("wip1").exists());
        assert!(!dest.join("wip1").exists());
        assert!(archive(&root, "probe1", &dest).is_err());
        assert!(root.join("probe1").exists());
        assert!(!dest.join("probe1").exists());
    }

    // L5-R2: Probing state and probes field round-trip and are treated as unfinished.
    #[test]
    fn probes_and_probing_state_round_trip() {
        let root = test_dir("journal-j10");
        let mut j = sample_journal("probe_run", JournalState::Probing);
        j.probes = vec![
            JournalProbe {
                dir: String::new(),
                src: ".agentoffice-0123456789abcdef0123456789abcdef.tmp".into(),
                dst: ".agentoffice-fedcba9876543210fedcba9876543210.tmp".into(),
            },
            JournalProbe {
                dir: "sub/dir".into(),
                src: ".agentoffice-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.tmp".into(),
                dst: ".agentoffice-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.tmp".into(),
            },
        ];
        write(&root.join("probe_run"), &j).unwrap();
        let loaded = read(&root.join("probe_run")).unwrap();
        assert_eq!(loaded, j);
        let unfinished = list_unfinished(&root).unwrap();
        assert_eq!(unfinished.len(), 1);
        assert_eq!(unfinished[0].1.as_ref().unwrap().state, JournalState::Probing);
    }

    // SMJ-F 1: journal::write must never truncate an existing journal.json even if the legacy
    // fixed temp name `journal.json.tmp` hard-links to it.
    #[test]
    fn write_never_truncates_existing_journal_when_legacy_tmp_aliases_it() {
        let dir = test_dir("journal-smjf-no-trunc");
        let j1 = sample_journal("wb-old", JournalState::Prepared);
        write(&dir, &j1).unwrap();
        let before = fs::read(dir.join(JOURNAL_FILE)).unwrap();

        fs::hard_link(dir.join(JOURNAL_FILE), dir.join(format!("{JOURNAL_FILE}.tmp"))).unwrap();

        let mut j2 = j1.clone();
        j2.state = JournalState::Applied;
        j2.outcome = Some("forward".to_string());
        let err = super::super::evidence_tests::refusing(|what, _| what == "rename the new journal", || write(&dir, &j2));
        assert!(err.is_err(), "rename refusal must fail write");

        let after = fs::read(dir.join(JOURNAL_FILE)).unwrap();
        assert_eq!(after, before, "journal.json must not be modified a single byte when rename is refused");
    }

    // SMJ-F 2: With the same hard-linked legacy `journal.json.tmp` and no refusal, write replaces
    // `journal.json` with the new content and leaves no extra temp file behind.
    #[test]
    fn write_replaces_journal_cleanly_with_hard_linked_legacy_tmp() {
        let dir = test_dir("journal-smjf-replace-ok");
        let j1 = sample_journal("wb-old", JournalState::Prepared);
        write(&dir, &j1).unwrap();
        let before = fs::read(dir.join(JOURNAL_FILE)).unwrap();

        let legacy_tmp = dir.join(format!("{JOURNAL_FILE}.tmp"));
        fs::hard_link(dir.join(JOURNAL_FILE), &legacy_tmp).unwrap();

        let mut j2 = j1.clone();
        j2.state = JournalState::Applied;
        j2.outcome = Some("forward".to_string());
        write(&dir, &j2).unwrap();

        assert_eq!(read(&dir).unwrap(), j2);
        assert_eq!(fs::read(&legacy_tmp).unwrap(), before, "legacy hard-linked tmp must not be truncated in place");
        let mut names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, vec![JOURNAL_FILE.to_string(), format!("{JOURNAL_FILE}.tmp")]);
    }

    // SMJ-F 3: Repeated successful writes and failed writes/renames must not accumulate temp files.
    #[test]
    fn write_does_not_accumulate_temp_files_on_success_or_failure() {
        let dir = test_dir("journal-smjf-no-pileup");
        let mut j = sample_journal("wb-seq", JournalState::Prepared);
        for i in 0..16 {
            j.created_at_ms = 1766217600000 + i;
            write(&dir, &j).unwrap();
        }
        let list_names = || -> Vec<String> {
            let mut names: Vec<String> =
                fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        assert_eq!(list_names(), vec![JOURNAL_FILE.to_string()]);

        j.state = JournalState::Applied;
        j.outcome = Some("forward".to_string());
        let err = super::super::evidence_tests::refusing(|what, _| what == "rename the new journal", || write(&dir, &j));
        assert!(err.is_err());
        assert_eq!(list_names(), vec![JOURNAL_FILE.to_string()], "temp file from refused rename must be deleted");

        let err = super::super::evidence_tests::refusing(|what, _| what == "write the new journal", || write(&dir, &j));
        assert!(err.is_err());
        assert_eq!(list_names(), vec![JOURNAL_FILE.to_string()], "temp file from refused write must be deleted");
    }

    // SMJ-F 4: A legacy `journal.json.tmp` containing garbage does not block writing or recovery
    // and is never read as a journal.
    #[test]
    fn legacy_garbage_tmp_does_not_block_write_or_recovery() {
        let data = test_dir("journal-smjf-legacy-tmp");
        let root = test_dir("journal-smjf-legacy-root");
        let jdir = data.join("wb-legacy");
        fs::create_dir_all(&jdir).unwrap();
        let legacy_tmp = jdir.join(format!("{JOURNAL_FILE}.tmp"));
        fs::write(&legacy_tmp, b"{not-json-garbage-from-old-version").unwrap();

        let mut j = sample_journal("wb-legacy", JournalState::Prepared);
        j.root = root.to_path_buf();
        write(&jdir, &j).unwrap();
        assert_eq!(read(&jdir).unwrap(), j);

        let unfinished = list_unfinished(&data).unwrap();
        assert_eq!(unfinished.len(), 1);
        assert_eq!(unfinished[0].1.as_ref().unwrap().id, "wb-legacy");

        let recovered = super::super::writeback::Writer::new().recover(&data).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].id, "wb-legacy");
        assert_eq!(read(&jdir).unwrap().state, JournalState::Recovered);
    }
}
