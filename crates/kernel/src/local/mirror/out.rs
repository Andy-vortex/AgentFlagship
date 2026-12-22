//! What leaves the internal copy (`local::publish`, `local::undo`): what a run changed, its new contents
//! as files to write from, what the user changed elsewhere meanwhile, and the commit that takes a
//! write-back back. The user's folder is only read here; every write goes through [`Area`] or git.

use super::*;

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

/// Puts the exact bytes of these blobs into files next to the copy. Never a checked out file: a filter
/// or a line end setting could have changed that one. `drop_export` removes them.
pub async fn export(area: &Area, blobs: &BTreeSet<String>) -> Result<BTreeMap<String, PathBuf>, MirrorError> {
    drop_export(area)?;
    let dir = area.base().join(EXPORT_DIR);
    area.make_dir(&dir)?;
    let git_dir = format!("--git-dir={}", area.mirror().join(".git").to_string_lossy());
    let work_tree = format!("--work-tree={}", dir.to_string_lossy());
    let mut out = BTreeMap::new();
    for blob in blobs {
        // `git cat-file blob` into a file of its own, whose name it prints.
        let said = run_git(&dir, &[&git_dir, &work_tree, "unpack-file", blob], SYNC_GIT_LIMIT).await?;
        let name = said.trim();
        if !name.starts_with(".merge_file_") || name.contains(['/', '\\']) {
            return Err(MirrorError::Git(format!("git unpack-file: unexpected output {name:?}")));
        }
        out.insert(blob.clone(), dir.join(name));
    }
    Ok(out)
}

pub fn drop_export(area: &Area) -> Result<(), MirrorError> {
    area.drop_staging(&area.base().join(EXPORT_DIR))
}

fn same_bytes(source: &dyn Source, theirs: &Path, ours: &Path) -> io::Result<bool> {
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
    let mirror = area.mirror();
    area.free_of_links()?;
    if !status(&mirror, SYNC_GIT_LIMIT).await?.is_empty() {
        restore(area, &mirror, "HEAD").await?;
    }
    let recorded = async {
        for file in files {
            match &file.old {
                None => unrecord(&mirror, &[&file.rel]).await?,
                Some((mode, blob, bytes)) => {
                    // Without bytes only the mode changed: git has this content already.
                    if let Some(bytes) = bytes {
                        let bytes = bytes.to_string_lossy();
                        let made = git(&mirror, &["hash-object", "-w", "--no-filters", "--", &bytes], SYNC_GIT_LIMIT).await?;
                        if made.trim() != blob {
                            return Err(MirrorError::Unclean(format!("the kept content of {} is not the old one", file.rel)));
                        }
                    }
                    let info = format!("{mode:o},{blob},{}", file.rel);
                    git(&mirror, &["update-index", "--add", "--replace", "--cacheinfo", &info], SYNC_GIT_LIMIT).await?;
                }
            }
        }
        let changed = !git(&mirror, &["diff", "--cached", "--name-only", "-z", "HEAD", "--"], SYNC_GIT_LIMIT).await?.is_empty();
        if changed {
            git(&mirror, &["commit", "--quiet", "--no-verify", "-m", "撤销写回"], SYNC_GIT_LIMIT).await?;
        }
        Ok(changed)
    }
    .await;
    restore(area, &mirror, "HEAD").await?;
    recorded
}
