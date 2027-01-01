//! What leaves the internal copy (`local::publish`, `local::undo`): what a run changed, its new contents
//! as files to write from, what the user changed elsewhere meanwhile, and the commit that takes a
//! write-back back. The user's folder is only read here; every write goes through [`Area`] or git.

use std::sync::{Arc, Mutex};

use sha1::{Digest, Sha1};

use super::*;
use crate::process::ByteSink;
use crate::util;

const EXPORT_DIR: &str = "mirror.partial-out";

/// One file a run changed, as git recorded it: mode and blob, `None` where there is none.
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    pub rel: String,
    pub before: Option<(u32, String)>,
    pub after: Option<(u32, String)>,
}

/// One file to take back: what it was before, and where those bytes are.
pub struct Back {
    pub rel: String,
    pub old: Option<(u32, String, Option<PathBuf>)>,
}

/// `git diff --raw -z`: `:<mode> <mode> <blob> <blob> <status>` NUL path NUL, for every file.
fn parse(raw: &str) -> Option<Vec<Recorded>> {
    let mut fields = raw.split_terminator('\0');
    let mut out = Vec::new();
    while let Some(head) = fields.next() {
        let rel = fields.next()?.to_string();
        let parts: Vec<&str> = head.strip_prefix(':')?.split(' ').collect();
        let &[mode_before, mode_after, before, after, _] = parts.as_slice() else { return None };
        let side = |mode: &str, blob: &str| -> Option<Option<(u32, String)>> {
            let mode = u32::from_str_radix(mode, 8).ok()?;
            Some((mode != 0).then(|| (mode, blob.to_string())))
        };
        out.push(Recorded { rel, before: side(mode_before, before)?, after: side(mode_after, after)? });
    }
    Some(out)
}

/// Every file that differs between two commits of the copy.
pub async fn changes(mirror: &Path, from: &str, to: &str) -> Result<Vec<Recorded>, MirrorError> {
    let args = ["diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-ext-diff", "--no-textconv", from, to, "--"];
    parse(&git(mirror, &args, SYNC_GIT_LIMIT).await?).ok_or_else(|| MirrorError::Git("git diff --raw: unexpected output".into()))
}

/// Every folder of a commit, by its name with `/`.
pub async fn folders(mirror: &Path, commit: &str) -> Result<BTreeSet<String>, MirrorError> {
    let listed = git(mirror, &["ls-tree", "-d", "-r", "-z", "--name-only", "--full-tree", commit], SYNC_GIT_LIMIT).await?;
    Ok(listed.split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect())
}

/// Every file of a commit, by its name with `/`.
pub async fn files(mirror: &Path, commit: &str) -> Result<BTreeSet<String>, MirrorError> {
    let listed = git(mirror, &["ls-tree", "-r", "-z", "--name-only", "--full-tree", commit], SYNC_GIT_LIMIT).await?;
    Ok(listed.split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect())
}

/// Reads a single blob's exact byte size and at most `max_bytes` leading bytes from `mirror`
/// using read-only `git cat-file`, without touching the working tree or `mirror.partial-out`.
pub async fn preview_blob(mirror: &Path, blob: &str, max_bytes: usize) -> Result<(u64, Vec<u8>), MirrorError> {
    let size_raw = git(mirror, &["cat-file", "-s", blob], SYNC_GIT_LIMIT).await?;
    let size: u64 = size_raw.trim().parse().map_err(|_| MirrorError::Git(format!("git cat-file -s: unexpected size {size_raw:?}")))?;
    if max_bytes == 0 || size == 0 {
        return Ok((size, Vec::new()));
    }
    let cap = usize::try_from(size).unwrap_or(max_bytes).min(max_bytes);
    let buf = Arc::new(Mutex::new(Vec::with_capacity(cap)));
    let sink_buf = buf.clone();
    let sink = move |bytes: &[u8]| {
        let mut out = sink_buf.lock().unwrap_or_else(|p| p.into_inner());
        if out.len() < max_bytes {
            let take = (max_bytes - out.len()).min(bytes.len());
            out.extend_from_slice(&bytes[..take]);
        }
    };
    git_fed(mirror, &["cat-file", "blob", blob], &[], Some(Arc::new(sink))).await?;
    let bytes = buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
    Ok((size, bytes))
}

/// The output of `git cat-file --batch`, taken apart as it comes: every content goes into the file named
/// after its blob, and must be what that name says.
struct Unpacking {
    area: Area,
    dir: PathBuf,
    /// The blobs still to come, the next one last.
    left: Vec<String>,
    header: Vec<u8>,
    /// The content being read: its blob, its file, its hash so far and how much is missing.
    open: Option<(String, File, Sha1, u64)>,
    failed: Option<MirrorError>,
}

impl Unpacking {
    fn take(&mut self, mut bytes: &[u8]) -> Result<(), MirrorError> {
        while !bytes.is_empty() {
            if let Some((_, file, hash, missing)) = &mut self.open
                && *missing > 0
            {
                let (now, later) = bytes.split_at(usize::try_from(*missing).unwrap_or(usize::MAX).min(bytes.len()));
                file.write_all(now).map_err(|e| io_error("保存文件", e))?;
                hash.update(now);
                *missing -= now.len() as u64;
                bytes = later;
                continue;
            }
            let (byte, later) = (bytes[0], &bytes[1..]);
            bytes = later;
            if let Some((blob, _, hash, _)) = self.open.take() {
                // One line end follows each content.
                if byte != b'\n' || util::hex(&hash.finalize()) != blob {
                    return Err(MirrorError::Git(format!("git cat-file: the content of {blob} is not what it says")));
                }
            } else if byte == b'\n' {
                self.begin()?;
            } else {
                self.header.push(byte);
                if self.header.len() > 200 {
                    return Err(MirrorError::Git("git cat-file: unexpected output".into()));
                }
            }
        }
        Ok(())
    }

    /// `<blob> blob <size>`; a content the copy does not have is `<blob> missing`.
    fn begin(&mut self) -> Result<(), MirrorError> {
        let header = String::from_utf8_lossy(&std::mem::take(&mut self.header)).into_owned();
        let blob = self.left.pop();
        let size = blob.as_ref().and_then(|blob| header.strip_prefix(blob.as_str())?.strip_prefix(" blob ")?.parse::<u64>().ok());
        let (Some(blob), Some(size)) = (blob, size) else {
            return Err(MirrorError::Git(format!("git cat-file: unexpected output {header:?}")));
        };
        let file = self.area.create(&self.dir.join(&blob))?;
        let hash = Sha1::new().chain_update(format!("blob {size}\0"));
        self.open = Some((blob, file, hash, size));
        Ok(())
    }
}

/// Puts the exact bytes of these blobs into files next to the copy, all with one git. Never a checked
/// out file: a filter or a line end setting could have changed that one. `drop_export` removes them.
pub async fn export(area: &Area, blobs: &BTreeSet<String>) -> Result<BTreeMap<String, PathBuf>, MirrorError> {
    drop_export(area)?;
    let dir = area.base().join(EXPORT_DIR);
    area.make_dir(&dir)?;
    if blobs.is_empty() {
        return Ok(BTreeMap::new());
    }
    let wanted = blobs.iter().fold(String::new(), |all, blob| all + blob + "\n");
    let left = blobs.iter().rev().cloned().collect();
    let unpacking =
        Arc::new(Mutex::new(Unpacking { area: area.clone(), dir: dir.clone(), left, header: Vec::new(), open: None, failed: None }));
    let to = unpacking.clone();
    let sink = move |bytes: &[u8]| {
        let mut to = to.lock().unwrap_or_else(|p| p.into_inner());
        if to.failed.is_none() {
            to.failed = to.take(bytes).err();
        }
    };
    let done = git_fed(&area.mirror(), &["cat-file", "--batch"], wanted.as_bytes(), Some(Arc::new(sink))).await;
    let mut unpacked = unpacking.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(error) = unpacked.failed.take() {
        return Err(error);
    }
    done?;
    if !unpacked.left.is_empty() || unpacked.open.is_some() {
        return Err(MirrorError::Git("git cat-file: the output ended early".into()));
    }
    Ok(blobs.iter().map(|blob| (blob.clone(), dir.join(blob))).collect())
}

/// [`git`], with `input` to read. Its output goes to `sink` undecoded, or comes back as text.
async fn git_fed(repo: &Path, args: &[&str], input: &[u8], sink: Option<ByteSink>) -> Result<String, MirrorError> {
    let git_dir = format!("--git-dir={}", repo.join(".git").to_string_lossy());
    let work_tree = format!("--work-tree={}", repo.to_string_lossy());
    let mut argv: Vec<&str> = vec!["--no-replace-objects", &git_dir, &work_tree];
    argv.extend_from_slice(args);
    let out = worktree::git_fed(repo, &argv, SYNC_GIT_LIMIT, IDENTITY_ENV, input, sink).await;
    out.printed().map_err(|why| match MirrorError::of_git(args[0], why) {
        MirrorError::Git(msg) => match crate::local::killed_locks::explain_lock_error(repo, &msg) {
            Some(why) => MirrorError::Blocked(why),
            None => MirrorError::Git(msg),
        },
        other => other,
    })
}

pub fn drop_export(area: &Area) -> Result<(), MirrorError> {
    area.drop_staging(&area.base().join(EXPORT_DIR))
}

pub(super) fn same_bytes<S: Source + ?Sized>(source: &S, theirs: &Path, ours: &Path) -> io::Result<bool> {
    let (mut a, mut b) =
        (io::BufReader::with_capacity(1 << 18, source.read(theirs)?), io::BufReader::with_capacity(1 << 18, File::open(ours)?));
    loop {
        let (x, y) = (io::BufRead::fill_buf(&mut a)?, io::BufRead::fill_buf(&mut b)?);
        let n = x.len().min(y.len());
        if n == 0 {
            return Ok(x.is_empty() && y.is_empty());
        }
        if x[..n] != y[..n] {
            return Ok(false);
        }
        io::BufRead::consume(&mut a, n);
        io::BufRead::consume(&mut b, n);
    }
}

/// The user's files that are not what the copy has now, by the rules of a sync: size and time first,
/// then the content. Only reads. A file that cannot be read now is not in the list, as for a sync.
pub async fn drifted(area: &Area, options: &ScanOptions<'_>, source: &dyn Source, cancel: &AtomicBool) -> Result<Vec<String>, MirrorError> {
    let mirror = area.mirror();
    let tracked = recorded(&mirror, SYNC_GIT_LIMIT).await?;
    let report = scan::scan(&area.root, options, source, cancel, &mut |_, _| {}).map_err(MirrorError::Scan)?;
    if report.truncated {
        return Err(MirrorError::Refused(Box::new(report)));
    }
    let (files, _) = screen(&report.files);
    let wanted: BTreeSet<&str> = files.iter().map(|e| e.rel.as_str()).collect();
    let unreadable: Vec<&str> =
        report.unreadable.iter().map(|s| s.rel.as_str()).chain(report.cloud_only.iter().map(String::as_str)).collect();
    let held = |rel: &str| unreadable.iter().any(|u| *u == rel || (u.ends_with('/') && rel.starts_with(u)));
    let mut out: Vec<String> = tracked.iter().filter(|rel| !wanted.contains(rel.as_str()) && !held(rel)).cloned().collect();
    for entry in files {
        let ours = under(&mirror, &entry.rel);
        let meta = fs::symlink_metadata(&ours).ok().filter(|m| m.is_file());
        let same = meta.is_some_and(|m| {
            m.len() == entry.len
                && (m.modified().ok() == entry.modified || same_bytes(source, &under(&area.root, &entry.rel), &ours).unwrap_or(false))
        });
        if !same {
            out.push(entry.rel.clone());
        }
    }
    out.sort();
    Ok(out)
}

/// Commits that these files are as they were before a write-back again. `main` never goes back; the
/// contents go into git's index by their blob, and git itself writes the working files afterwards, so
/// no file carries an old time that would hide its change from a later `git add`.
pub async fn take_back(area: &Area, files: &[Back]) -> Result<bool, MirrorError> {
    commit_back(area, files, false).await
}

/// Only the commit of [`take_back`], for an undo whose contents came in, or come in next, by a sync:
/// whatever was planned on the copy before it does not start from there.
pub async fn mark_back(area: &Area) -> Result<(), MirrorError> {
    commit_back(area, &[], true).await.map(|_| ())
}

async fn commit_back(area: &Area, files: &[Back], anyway: bool) -> Result<bool, MirrorError> {
    let _no_readers = ensure_no_readers(area)?;
    let mirror = area.mirror();
    area.free_of_links()?;
    if !aside::differing(&mirror).await?.is_empty() {
        restore(area, &mirror, "HEAD").await?;
    }
    let before = head(&mirror).await?;
    let recorded = async {
        // Without bytes only the mode changed: git has this content already.
        let kept: Vec<(&str, &str, &PathBuf)> = files
            .iter()
            .filter_map(|file| file.old.as_ref().and_then(|(_, blob, bytes)| Some((file.rel.as_str(), blob.as_str(), bytes.as_ref()?))))
            .collect();
        if !kept.is_empty() {
            let paths = kept.iter().fold(String::new(), |all, (_, _, path)| all + &path.to_string_lossy() + "\n");
            let made = git_fed(&mirror, &["hash-object", "-w", "--no-filters", "--stdin-paths"], paths.as_bytes(), None).await?;
            let made: Vec<&str> = made.lines().collect();
            if let Some(n) = (0..kept.len()).find(|n| made.get(*n) != Some(&kept[*n].1)) {
                return Err(MirrorError::Unclean(format!("the kept content of {} is not the old one", kept[n].0)));
            }
        }
        // `<mode> <blob>` TAB path NUL; mode 0 takes the file out.
        let none = "0".repeat(40);
        let mut lines = String::new();
        for file in files {
            let (mode, blob) = file.old.as_ref().map_or((0, none.as_str()), |(mode, blob, _)| (*mode, blob.as_str()));
            lines.push_str(&format!("{mode:o} {blob}\t{}\0", file.rel));
        }
        if !lines.is_empty() {
            git_fed(&mirror, &["update-index", "-z", "--index-info"], lines.as_bytes(), None).await?;
        }
        let changed = !git(&mirror, &["diff", "--cached", "--name-only", "-z", "HEAD", "--"], SYNC_GIT_LIMIT).await?.is_empty();
        if changed || anyway {
            git(&mirror, &["commit", "--quiet", "--no-verify", "--allow-empty", "-m", "撤销写回"], SYNC_GIT_LIMIT).await?;
        }
        Ok(changed)
    }
    .await;
    restore_with(area, &mirror, "HEAD", &scan::Native, Known::From(&before)).await?;
    recorded
}

#[cfg(test)]
#[path = "out_tests.rs"]
mod tests;
