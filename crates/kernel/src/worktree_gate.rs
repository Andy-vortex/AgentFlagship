//! Whether a repository can be asked for a "no" at all. Git takes what it cannot find or may not read for what is
//! not there, often without a word and with exit code 0. So before the kernel believes "there is none", "it is not
//! one" or "it has not got it", the disk is asked whether every part Git answers from is where it has to be and can
//! be read. Nothing here comes from Git.
//!
//! What is looked at: `HEAD`, `index`, `refs/`, `packed-refs`, `objects/` with its packs and those of the
//! repositories it borrows from, `shallow` for what is below what, and in `worktrees/` the registration of the work
//! tree that is asked in. Those of the others only where the "no" is about them: they come and go while members
//! work, and on Windows a file that is being removed may not be opened, so theirs says nothing about this one. What is not: whether the
//! contents of these files are true (docs/kernel-contract/open-questions.md).

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::can_look;
use crate::worktree_quarantine::lexical as shown;

#[path = "worktree_birth.rs"]
mod birth;
pub use birth::before;
use birth::{Age, Known};

/// What the "no" is about. Every part is looked at for all of them; these need one more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum About<'a> {
    Anything,
    /// This full ref.
    Ref(&'a str),
    /// A commit anywhere: `HEAD` and the logs of every work tree can lead to one.
    AnyCommit,
    /// The registered work trees. Only then has an entry to be complete: one may be in the making. The caller holds
    /// the queue of the repository.
    Trees,
}

type Fit<T = ()> = Result<T, String>;

fn lacks(path: &Path) -> String {
    format!("项目的 git 数据不完整：缺少 {}", shown(path).display())
}

fn shut(path: &Path, error: &std::io::Error) -> String {
    format!("项目的 git 数据读不了：{}（{error}）", shown(path).display())
}

/// The names in a folder that has to be there.
fn within(folder: &Path) -> Fit<Vec<fs::DirEntry>> {
    let wrong = |e: std::io::Error| if e.kind() == ErrorKind::NotFound { lacks(folder) } else { shut(folder, &e) };
    fs::read_dir(folder).map_err(wrong)?.collect::<Result<_, _>>().map_err(wrong)
}

/// Whether the file is there; `Err` when it may not be read.
fn readable(file: &Path) -> Fit<bool> {
    match File::open(file) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(shut(file, &e)),
    }
}

fn needed(file: &Path) -> Fit {
    if readable(file)? { Ok(()) } else { Err(lacks(file)) }
}

fn text(file: &Path) -> Fit<String> {
    match fs::read(file) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(lacks(file)),
        Err(e) => Err(shut(file, &e)),
    }
}

/// The names below a folder, through all of its folders. What is gone since it was listed is not missing.
fn through(folder: &Path, seen: &mut dyn FnMut(&Path)) -> Fit {
    for entry in within(folder)? {
        let path = entry.path();
        if path.is_dir() {
            match through(&path, seen) {
                Err(_) if super::answers::absent(&path) => {}
                looked => looked?,
            }
        } else {
            seen(&path);
        }
    }
    Ok(())
}

/// The folder of the repository `cwd` is in, and whether it has a work tree. `None`: in no repository.
fn storage(cwd: &Path) -> Fit<Option<(PathBuf, bool)>> {
    let real = fs::canonicalize(cwd).map_err(|e| shut(cwd, &e))?;
    for dir in real.ancestors() {
        let own = dir.join(".git");
        match own.metadata() {
            Ok(found) if found.is_dir() => return Ok(Some((own, true))),
            Ok(_) => {
                let named = text(&own)?;
                let named = named.trim().strip_prefix("gitdir:").ok_or_else(|| lacks(&own))?;
                return Ok(Some((dir.join(named.trim()), true)));
            }
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(shut(&own, &e)),
            Err(_) => {}
        }
        // Inside of one, or a bare one.
        if dir.join("objects").exists() && dir.join("refs").exists() {
            return Ok(Some((dir.into(), false)));
        }
    }
    Ok(None)
}

/// `objects/`: loose ones by their folders, packs by their files. A loose one that cannot be read, Git complains of.
fn objects(store: &Path, depth: usize) -> Fit {
    for entry in within(store)? {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let inside = match within(&path) {
            Err(_) if super::answers::absent(&path) => continue,
            inside => inside?,
        };
        if entry.file_name() != "pack" {
            continue;
        }
        for file in inside.iter().map(fs::DirEntry::path) {
            if file.extension().is_some_and(|e| e == "idx" || e == "pack") {
                // One that was packed anew meanwhile is gone.
                readable(&file)?;
            }
        }
    }
    let lent = store.join("info/alternates");
    if depth > 0 && readable(&lent)? {
        // A quoted name is left to Git.
        for other in text(&lent)?.lines().filter(|l| !l.is_empty() && !l.starts_with(['#', '"'])) {
            objects(&store.join(other), depth - 1)?;
        }
    }
    Ok(())
}

/// Where a work tree keeps what it shares with the others.
fn common(own: &Path) -> Fit<PathBuf> {
    let named = own.join("commondir");
    Ok(if readable(&named)? { own.join(text(&named)?.trim()) } else { own.into() })
}

/// Whether the folder is the root of a work tree that is registered, by the disk alone: its `.git` names an entry of
/// `worktrees/`, and the entry names that `.git`. `false` also when that cannot be read.
pub(super) fn registers(root: &Path) -> bool {
    let named = root.join(".git");
    if named.is_dir() {
        return true; // the main one
    }
    let (Ok(true), Ok(Some((entry, _)))) = (readable(&named), storage(root)) else { return false };
    let same = |one: &Path, other: &Path| matches!((fs::canonicalize(one), fs::canonicalize(other)), (Ok(a), Ok(b)) if a == b);
    let back = text(&entry.join("gitdir")).is_ok_and(|back| same(&entry.join(back.trim()), &named));
    back && common(&entry).is_ok_and(|common| entry.parent().is_some_and(|all| same(all, &common.join("worktrees"))))
}

/// `Err` when the history is cut off somewhere (a shallow clone), or that cannot be read.
pub(super) fn whole_history(cwd: &Path) -> Fit {
    can_look(cwd).map_err(|why| why.what().to_string())?;
    let Some((own, _)) = storage(cwd)? else { return Ok(()) };
    let cut = common(&own)?.join("shallow");
    if readable(&cut)? && !text(&cut)?.trim().is_empty() {
        return Err(
            "这个项目只取了一部分历史（浅克隆），更早的提交不在，没法确认提交之间的先后。补全历史（git fetch --unshallow）后再试".into()
        );
    }
    Ok(())
}

/// `Err` says what is missing or cannot be read. No repository at all has nothing that could be.
pub(super) fn askable(cwd: &Path, about: About<'_>) -> Fit {
    can_look(cwd).map_err(|why| why.what().to_string())?;
    let Some((own, files)) = storage(cwd)? else { return Ok(()) };
    let common = common(&own)?;
    let head = text(&own.join("HEAD"))?;
    let mut loose = Vec::new();
    through(&common.join("refs"), &mut |file| loose.push(file.to_path_buf()))?;
    let list = common.join("packed-refs");
    let packed = if readable(&list)? { Some(text(&list)?) } else { None };
    let tables = common.join("reftable");
    let in_tables = tables.exists();
    if in_tables {
        within(&tables)?;
    }
    objects(&common.join("objects"), 5)?;
    let known = |reference: &str| {
        common.join(reference).is_file() || packed.iter().flat_map(|p| p.lines()).any(|l| l.split(' ').nth(1) == Some(reference))
    };
    // Only a project without a commit has no index yet.
    let born = in_tables || head.trim().strip_prefix("ref:").is_none_or(|on| known(on.trim()));
    let index = own.join("index");
    if !readable(&index)? && files && born {
        return Err(lacks(&index));
    }
    if matches!(about, About::Trees | About::AnyCommit) {
        trees(&common.join("worktrees"), about == About::Trees)?;
    } else if own != common {
        registration(&own, false)?;
    }
    match about {
        About::Ref(reference) => {
            // Git takes the log of a ref away with the ref: one that is left was of a ref that got lost.
            let logs = common.join("logs");
            if logs.join(reference).is_file() && !known(reference) {
                return Err(format!("{reference} 有记录，现在却找不到它"));
            }
            // The list of the packed ones is gone, and the logs know of some that were in it: this one may have been.
            if packed.is_none() && !in_tables && logs.join("refs").exists() {
                let mut lost = false;
                through(&logs.join("refs"), &mut |log| {
                    let name = log.strip_prefix(&logs).unwrap_or(log).to_string_lossy().replace('\\', "/");
                    lost |= !known(&name);
                })?;
                if lost {
                    return Err(lacks(&list));
                }
            }
        }
        About::Anything | About::AnyCommit | About::Trees => {}
    }
    Ok(())
}

/// `worktrees/`: there is none before the first one is registered. `whole`: every entry has to be complete.
fn trees(registry: &Path, whole: bool) -> Fit {
    if super::answers::absent(registry) {
        return Ok(());
    }
    for entry in within(registry)? {
        let path = entry.path();
        if path.is_dir() {
            registration(&path, whole)?;
        }
    }
    Ok(())
}

/// One entry of `worktrees/`.
fn registration(entry: &Path, whole: bool) -> Fit {
    let empty = match within(entry) {
        Err(_) if super::answers::absent(entry) => return Ok(()),
        inside => inside?.is_empty(),
    };
    for part in ["gitdir", "HEAD", "commondir"] {
        // Of one that was removed, Windows may keep the empty folder for a while.
        if !readable(&entry.join(part))? && whole && !empty {
            return Err(lacks(&entry.join(part)));
        }
    }
    Ok(())
}

/// The work trees that are registered at a place below a folder, by the disk alone.
pub struct Registered {
    /// Their real places, and why it cannot be told whether the registration is older than the work tree at `root`.
    places: Vec<(PathBuf, Option<String>)>,
    /// Names of the registrations that do not tell their place just now, and why.
    unplaced: Vec<(String, String)>,
}

/// `Err` when the registrations cannot be listed. `root` is the root of a work tree; its own does not count, nor does one
/// that is known to be older than it.
pub fn registered_below(root: &Path) -> Fit<Registered> {
    let (own, _) = storage(root)?.ok_or_else(|| lacks(&root.join(".git")))?;
    let (root, registry) = (fs::canonicalize(root).map_err(|e| shut(root, &e))?, common(&own)?.join("worktrees"));
    let mut found = Registered { places: vec![], unplaced: vec![] };
    if super::answers::absent(&registry) {
        return Ok(found);
    }
    let own = fs::canonicalize(&own).map_err(|e| shut(&own, &e))?;
    let known = Known::of(&own);
    for entry in within(&registry)?.iter().map(fs::DirEntry::path) {
        if fs::canonicalize(&entry).is_ok_and(|entry| entry == own) {
            continue;
        }
        match place(&entry) {
            Ok(Some(tree)) if tree != root && tree.starts_with(&root) => match known.age(&entry) {
                Age::Older => {}
                Age::Newer => found.places.push((tree, None)),
                Age::Unknown(why) => found.places.push((tree, Some(why))),
            },
            Ok(_) => {}
            // It was listed, and is gone altogether: so is its work tree, which Git takes away before it.
            Err(_) if super::answers::absent(&entry) => {}
            Err(why) => found.unplaced.push((entry.file_name().unwrap_or_default().to_string_lossy().into_owned(), why)),
        }
    }
    Ok(found)
}

/// Where the work tree of a registration really is; `None` when nothing is there.
fn place(entry: &Path) -> Fit<Option<PathBuf>> {
    let tree = written_place(entry, &text(&entry.join("gitdir"))?)?;
    match fs::canonicalize(&tree) {
        Ok(real) => Ok(Some(real)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(shut(&tree, &e)),
    }
}

/// The work tree a registration names in its `gitdir`.
fn written_place(entry: &Path, written: &str) -> Fit<PathBuf> {
    // Git writes `/`, which Windows does not take for a separator behind `\\?\`.
    let written = if cfg!(windows) { written.replace('/', "\\") } else { written.into() };
    let file = entry.join(written.trim());
    // What is not UTF-8 was replaced when it was read.
    let tree =
        file.parent().filter(|_| file.file_name().is_some_and(|name| name.eq_ignore_ascii_case(".git")) && !written.contains('\u{fffd}'));
    tree.map(Path::to_path_buf).ok_or_else(|| format!("{} 里写的不是一个工作树的位置", shown(&entry.join("gitdir")).display()))
}

impl Registered {
    /// Whether `folder` is one of them. `Err` when it can be the one of a registration that does not tell its place.
    /// Such a registration does not speak against every folder there is: another member's is in that state each time
    /// its work tree is taken away, and this one's work would not count for it. Git names a registration after the
    /// folder it makes, so it can only be one of that name.
    pub fn has(&self, folder: &Path) -> Fit<bool> {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        if let Some((_, why)) = self.unplaced.iter().find(|(entry, _)| named_after(entry, &name)) {
            return Err(why.clone());
        }
        if self.places.is_empty() {
            return Ok(false);
        }
        match fs::canonicalize(folder) {
            Ok(real) => Ok(self.places.iter().any(|(place, _)| *place == real)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(false),
            Err(e) => Err(shut(folder, &e)),
        }
    }

    /// Of a folder that is one of them: why it may as well be a plain one, with a registration that was left behind.
    pub fn may_be_old(&self, folder: &Path) -> Option<&str> {
        let real = fs::canonicalize(folder).ok()?;
        // One that is there for sure is enough.
        let mut of_it = self.places.iter().filter(|(place, _)| *place == real).map(|(_, why)| why.as_deref());
        of_it.try_fold("", |_, why| why).filter(|why| !why.is_empty())
    }
}

/// Whether Git may have given a registration the name `entry` for a folder `name`: it puts `-` for what a ref may not
/// have, leaves `.lock` at its end out (in small letters only), and adds a number when the name is taken. Rather once too often than not.
pub(super) fn named_after(entry: &str, name: &str) -> bool {
    let plain = |text: &str| text.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    plain(entry).strip_prefix(&plain(name.trim_end_matches(".lock"))).is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
}
