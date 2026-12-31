//! What is on the disk in a member's work tree, found by walking it, and whether the commit it stands on has all of it.
//!
//! `git status` is no answer to that: it does not look below a submodule or a repository inside the work tree, takes
//! a file whose size and times did not change for unchanged, and calls a file clean when a filter dropped what is new
//! in it. So [`walk`] lists everything there is, and [`Commit::lacks`] goes through that list, not through git's: an entry
//! is either the one the commit has at this path, of the same kind and with the same content, or it is reported. Only a
//! folder needs no counterpart, outside of submodules: it has nothing but its entries.
//!
//! Every path is taken as it is written ([`literal`]): Windows drops a dot or a space at the end of a name otherwise, and
//! reads another folder than the one that was listed. Alternate data streams of files are not looked for.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};

use super::leftovers::{ask, fed, some};

/// For the walk, and for each of the two times all files are read.
const LIMIT: Duration = Duration::from_secs(300);

/// `path` for the calls of the system, so that what is read is what is written there: with `\\?\` Windows takes every
/// name as it is. Without it `sub.` is `sub`. Not for git, which does not know it.
pub(super) fn literal(path: &Path) -> PathBuf {
    if !cfg!(windows) || path.as_os_str().to_string_lossy().starts_with(r"\\?\") {
        return path.to_path_buf();
    }
    let mut out = OsString::from(r"\\?\");
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::Disk(_) => out.push(prefix.as_os_str()),
            std::path::Prefix::UNC(server, share) => {
                for part in [r"UNC\".as_ref(), server, r"\".as_ref(), share] {
                    out.push(part);
                }
            }
            _ => return path.to_path_buf(),
        },
        _ => return path.to_path_buf(),
    }
    for part in parts.filter(|part| *part != Component::RootDir) {
        out.push(r"\");
        out.push(part);
    }
    PathBuf::from(out)
}

/// Whether Windows takes the name for another one, so that git reads something else there, or nothing.
fn misread(name: &str) -> bool {
    name.split('/').any(|part| {
        let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
        device || part.ends_with(['.', ' '])
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Is {
    File {
        runs: bool,
    },
    Link,
    Folder,
    Other,
    /// Listed, and nothing more could be told.
    Unread,
}

/// What tells without reading it whether an entry is still the one it was.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Stamp {
    is: Is,
    len: u64,
    written: Option<SystemTime>,
    /// Device, inode and time of the last change (POSIX); times of the creation and of the last change, and attributes
    /// (Windows).
    id: [i128; 3],
}

impl Stamp {
    pub(super) fn is_folder(&self) -> bool {
        self.is == Is::Folder
    }

    pub(super) fn is_link(&self) -> bool {
        self.is == Is::Link
    }
}

/// Every entry below a folder by its path from there, with `/`.
pub(super) type Entries = BTreeMap<String, Stamp>;

/// What [`walk`] saw.
#[derive(Debug, Clone, Default)]
pub(super) struct Walked {
    pub all: Arc<Entries>,
    /// What could not be read or named.
    pub unclear: Vec<String>,
    /// `false`: it stopped before the end.
    pub whole: bool,
}

impl Walked {
    /// Total count and byte size of regular files already seen in this walk.
    pub(super) fn file_totals(&self) -> (usize, u64) {
        let mut files = 0usize;
        let mut bytes = 0u64;
        for stamp in self.all.values() {
            if matches!(stamp.is, Is::File { .. }) {
                files += 1;
                bytes = bytes.saturating_add(stamp.len);
            }
        }
        (files, bytes)
    }
}

#[cfg(unix)]
fn id(meta: &fs::Metadata, _: i64) -> [i128; 3] {
    use std::os::unix::fs::MetadataExt;
    [meta.dev().into(), meta.ino().into(), i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec())]
}

#[cfg(windows)]
fn id(meta: &fs::Metadata, changed: i64) -> [i128; 3] {
    use std::os::windows::fs::MetadataExt;
    [meta.creation_time().into(), meta.file_attributes().into(), changed.into()]
}

fn kind(kind: fs::FileType) -> Is {
    match () {
        _ if kind.is_symlink() => Is::Link,
        _ if kind.is_dir() => Is::Folder,
        _ if kind.is_file() => Is::File { runs: false },
        _ => Is::Other,
    }
}

/// The stamp of what is at `path` itself, not of what a link leads to.
pub(super) fn stamped(path: &Path) -> io::Result<Stamp> {
    // What cannot be opened like that has no time of its last change here, and may still tell the rest.
    #[cfg(windows)]
    if let Ok((meta, changed)) = contain::windows::metadata_and_change(path) {
        return Ok(stamp(&meta, changed));
    }
    fs::symlink_metadata(path).map(|meta| stamp(&meta, 0))
}

/// `changed` is the time of the last change on Windows; elsewhere `meta` has it.
fn stamp(meta: &fs::Metadata, changed: i64) -> Stamp {
    let is = match kind(meta.file_type()) {
        #[cfg(unix)]
        Is::File { .. } => Is::File { runs: std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0 },
        is => is,
    };
    // A folder changes with what is in it, and that has an entry of its own.
    if is == Is::Folder {
        return Stamp { is, len: 0, written: None, id: [0; 3] };
    }
    Stamp { is, len: meta.len(), written: meta.modified().ok(), id: id(meta, changed) }
}

/// Lists all of `dir`; links are not followed. What cannot be read or named is told, never left out. `stop` ends it.
pub(super) fn walk(dir: &Path, stop: &AtomicBool) -> Walked {
    walk_within(dir, stop, LIMIT)
}

fn walk_within(dir: &Path, stop: &AtomicBool, limit: Duration) -> Walked {
    let end = Instant::now() + limit;
    let (mut all, mut unclear) = (Entries::new(), Vec::new());
    let mut open = vec![(literal(dir), String::new())];
    let nothing = || Stamp { is: Is::Unread, len: 0, written: None, id: [0; 3] };
    while let Some((folder, prefix)) = open.pop() {
        let unread = |name: &str, e: io::Error| format!("有的内容读不了（逐个查看文件：{}：{e}）", dir.join(name).display());
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) => {
                let name = prefix.trim_end_matches('/');
                unclear.push(unread(name, e));
                all.insert(name.to_string(), nothing());
                continue;
            }
        };
        for entry in entries {
            let ended = match () {
                _ if stop.load(Ordering::Relaxed) => "没有人在等结果了".to_string(),
                _ if Instant::now() >= end => format!("超时：{} 秒里没有看完", limit.as_secs()),
                _ => String::new(),
            };
            if !ended.is_empty() {
                unclear.push(format!("逐个查看文件{ended}"));
                return Walked { all: Arc::new(all), unclear, whole: false };
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    unclear.push(unread(&prefix, e));
                    all.insert(format!("{prefix}?"), nothing());
                    continue;
                }
            };
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_name().to_str().is_none() {
                unclear.push(format!("有名字认不出来的文件：{name}"));
            }
            let path = folder.join(entry.file_name());
            let seen = match stamped(&path) {
                Ok(stamp) => stamp,
                Err(e) => {
                    unclear.push(unread(&name, e));
                    nothing()
                }
            };
            // The folder says what is there, and so does its path. If they differ, it is not this one that was read.
            let listed = entry.file_type().ok().map(kind);
            let same = matches!((listed, seen.is), (Some(Is::File { .. }), Is::File { .. }) | (_, Is::Unread)) || listed == Some(seen.is);
            if !same {
                unclear.push(format!("读到的不是列出来的那一个：{name}"));
            }
            if seen.is == Is::Folder {
                open.push((path, format!("{name}/")));
            }
            if all.insert(name.clone(), seen).is_some() {
                unclear.push(format!("同一个名字列出来两次：{name}"));
            }
        }
    }
    Walked { all: Arc::new(all), unclear, whole: true }
}

/// Runs `work` off the runtime threads. It is told to stop when nobody waits for it any more.
pub(super) async fn aside<T: Send + 'static>(work: impl FnOnce(&AtomicBool) -> T + Send + 'static) -> Result<T, String> {
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let stop = Stop(Arc::new(AtomicBool::new(false)));
    let told = stop.0.clone();
    tokio::task::spawn_blocking(move || work(&told)).await.map_err(|e| format!("逐个查看文件没有完成：{e}"))
}

/// [`Walked`] of something that is no folder: a file, or a link itself and where it leads.
pub(super) fn alone(path: &Path) -> Result<Walked, String> {
    let path = literal(path);
    let stamp = stamped(&path).map_err(|e| format!("有的内容读不了：{e}"))?;
    let to = if stamp.is_link() { fs::read_link(&path).map_err(|e| format!("有的内容读不了：{e}"))? } else { PathBuf::new() };
    let all = Entries::from([(to.to_string_lossy().into_owned(), stamp)]);
    Ok(Walked { all: Arc::new(all), unclear: Vec::new(), whole: true })
}

/// [`walk`] off the runtime threads.
pub(super) async fn walked(dir: &Path) -> Walked {
    let dir = dir.to_path_buf();
    let done = aside(move |stop| walk(&dir, stop)).await;
    done.unwrap_or_else(|why| Walked { unclear: vec![why], ..Walked::default() })
}

/// A digest of all that was seen, the same as long as nothing changed. `None` when it is not all there is.
pub(super) async fn print(seen: Vec<Walked>) -> Option<String> {
    if seen.iter().any(|walked| !walked.whole) {
        return None;
    }
    let digest = move |_: &AtomicBool| {
        let mut hash = Sha256::new();
        for walked in &seen {
            for (name, stamp) in walked.all.iter() {
                hash.update(format!("{name}\0{stamp:?}\n"));
            }
            hash.update("\0\n");
        }
        crate::util::hex(&hash.finalize())
    };
    aside(digest).await.ok()
}

/// What a commit has: mode and object of every path.
struct Commit(BTreeMap<String, (String, String)>);

const SUBMODULE: &str = "160000";
const LINK: &str = "120000";

impl Commit {
    async fn head(dir: &Path, git_dir: &Path) -> Result<Commit, String> {
        let listed = ask(dir, git_dir, &["ls-tree", "-r", "-z", "--full-tree", "HEAD"]).await?;
        let mut all = BTreeMap::new();
        for line in listed.split('\0').filter(|line| !line.is_empty()) {
            let (about, name) = line.split_once('\t').ok_or("git 答不出里面有没有别处没有的成果（ls-tree：看不懂的回答）")?;
            // Names are given to git line by line below, and one that is not text was replaced on its way here.
            if name.starts_with('"') || name.contains(|c: char| c.is_control() || c == char::REPLACEMENT_CHARACTER) {
                return Err(format!("提交里有名字特殊的文件，没法逐个核对：{name:?}"));
            }
            let mut about = about.split(' ');
            let (Some(mode), Some(_), Some(object)) = (about.next(), about.next(), about.next()) else {
                return Err("git 答不出里面有没有别处没有的成果（ls-tree：看不懂的回答）".into());
            };
            all.insert(name.to_string(), (mode.to_string(), object.to_string()));
        }
        Ok(Commit(all))
    }

    /// What of `entries` the commit does not have like this, judged without reading files; what of the commit nobody can
    /// tell whether it is there; and the files that have to be read. The `.git` at the top is none of the member's files; `look` has asked it. What is in `named`, by itself or
    /// with a folder (`folder/`), was told already.
    fn lacks(&self, entries: &Entries, named: &HashSet<String>) -> (Vec<String>, Option<String>, Vec<String>) {
        let told = |name: &str| named.contains(name) || name.match_indices('/').any(|(at, _)| named.contains(&name[..=at]));
        let (mut below, mut other, mut read) = (Vec::new(), Vec::new(), Vec::new());
        for (name, stamp) in entries.iter().filter(|(name, stamp)| *name != ".git" && stamp.is != Is::Unread) {
            let mut above = name.match_indices('/').map(|(at, _)| &name[..at]);
            if above.any(|folder| self.0.get(folder).is_some_and(|(mode, _)| mode == SUBMODULE)) {
                below.push(name.as_str());
                continue;
            }
            let same = match (self.0.get(name).map(|(mode, _)| mode.as_str()), stamp.is) {
                // A folder by itself is no work, and git keeps none; what is in it has entries of its own.
                (None, Is::Folder) => true,
                _ if cfg!(windows) && misread(name) => false,
                (Some(SUBMODULE), Is::Folder) | (Some(LINK), Is::Link) => true,
                // Git for Windows writes a link as a file with the place in it, unless told otherwise.
                (Some(LINK), Is::File { .. }) => cfg!(windows),
                (Some(mode), Is::File { runs }) => mode.starts_with("100") && (cfg!(windows) || runs == (mode == "100755")),
                _ => false,
            };
            if told(name) {
                continue;
            } else if !same {
                other.push(name.as_str());
            } else if matches!(stamp.is, Is::File { .. } | Is::Link) {
                read.push(name.clone());
            }
        }
        let gone = self.0.iter().filter(|(name, (mode, _))| mode != SUBMODULE && !entries.contains_key(*name) && !told(name));
        // What is in a folder that cannot be read may be there still.
        let unread = |name: &str| entries.get(name).is_some_and(|stamp| stamp.is == Is::Unread);
        let hidden = |name: &&str| unread("") || name.match_indices('/').any(|(at, _)| unread(&name[..at]));
        let (hidden, gone): (Vec<&str>, Vec<&str>) = gone.map(|(name, _)| name.as_str()).partition(hidden);
        let all = [
            ("子模块或嵌套的 git 仓库的文件夹里有东西，git 不会替它担保", below),
            ("有提交里没有的文件，或者类型和提交里的不一样", other),
            ("提交里有的文件，磁盘上没有了", gone),
        ];
        let found = all.iter().filter(|(_, names)| !names.is_empty()).map(|(what, names)| format!("{what}：{}", some(names)));
        let unsure = || format!("提交里有的文件，所在的文件夹读不了，不知道还在不在：{}", some(&hidden));
        (found.collect(), (!hidden.is_empty()).then(unsure), read)
    }

    /// Those of the files and links `names` whose content is not the one the commit has. Every one of them is read.
    async fn differs(&self, dir: &Path, git_dir: &Path, names: &[String]) -> Result<Vec<String>, String> {
        let of = |link: bool| {
            let files = names.iter().filter_map(|name| Some((name.as_str(), self.0.get(name)?)));
            files
                .filter(move |(_, (mode, _))| (mode == LINK) == link)
                .map(|(name, (_, object))| (name, object.as_str()))
                .collect::<Vec<_>>()
        };
        let (files, mut found) = (of(false), Vec::new());
        // `clean` may drop anything, and `ident` drops what is between its two `$`. LFS keeps what it replaces.
        let names: String = files.iter().map(|(name, _)| format!("{name}\0")).collect();
        let told = fed(dir, git_dir, &["check-attr", "-z", "--stdin", "filter", "ident"], &names, LIMIT).await?;
        let told: Vec<&str> = told.split_terminator('\0').collect();
        if told.len() != files.len() * 6 {
            return Err("git 答不出里面有没有别处没有的成果（check-attr：回答不全）".into());
        }
        let harmless = |of: &[&str]| matches!(of[2], "unspecified" | "unset") || (of[1] == "filter" && of[2] == "lfs");
        let filtered: Vec<&str> = told.chunks(3).filter(|of| !harmless(of)).map(|of| of[0]).collect();
        if !filtered.is_empty() {
            found.push(format!("有经过 git 过滤器（filter 或 ident）的文件，没法确认它的内容别处也有：{}", some(&filtered)));
        }
        // As they are; then those that differ as git would store them: what is left of a difference is one of line
        // ends, of the encoding, or LFS. In this order, for git itself takes a file with CRLF in the commit for changed.
        let changed = unlike(dir, git_dir, &files, true).await?;
        let changed = unlike(dir, git_dir, &changed, false).await?;
        let mut changed: Vec<&str> = changed.into_iter().map(|(name, _)| name).collect();
        for (name, object) in of(true) {
            let should = ask(dir, git_dir, &["cat-file", "blob", object]).await?;
            let path = literal(dir).join(name.replace('/', std::path::MAIN_SEPARATOR_STR));
            let is = match fs::read_link(&path) {
                Ok(to) => to.to_str().map(str::to_string),
                Err(_) => fs::read_to_string(&path).ok(),
            };
            let native = |text: &str| if cfg!(windows) { text.replace('\\', "/") } else { text.to_string() };
            if should.contains(char::REPLACEMENT_CHARACTER) || is.is_none_or(|is| native(&is) != native(&should)) {
                changed.push(name);
            }
        }
        changed.retain(|name| !filtered.contains(name));
        if !changed.is_empty() {
            found.push(format!("内容和提交里的不一样：{}", some(&changed)));
        }
        Ok(found)
    }
}

/// Those of `files` whose object is another one, read as they are (`raw`) or as git would store them.
async fn unlike<'a>(dir: &Path, git_dir: &Path, files: &[(&'a str, &'a str)], raw: bool) -> Result<Vec<(&'a str, &'a str)>, String> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let names: String = files.iter().map(|(name, _)| format!("{name}\n")).collect();
    let args: &[&str] = if raw { &["hash-object", "--no-filters", "--stdin-paths"] } else { &["hash-object", "--stdin-paths"] };
    let objects = fed(dir, git_dir, args, &names, LIMIT).await?;
    let objects: Vec<&str> = objects.lines().collect();
    if objects.len() != files.len() {
        return Err("git 答不出里面有没有别处没有的成果（hash-object：回答不全）".into());
    }
    Ok(files.iter().zip(objects).filter(|((_, object), is)| object != is).map(|(file, _)| *file).collect())
}

/// What the work tree `dir` has that its `HEAD` does not, by going through `entries`, which is all of it, but for what
/// is `named` already; and what nobody can tell of it.
pub(super) async fn beyond_head(
    dir: &Path,
    git_dir: &Path,
    entries: &Arc<Entries>,
    named: HashSet<String>,
) -> Result<(Vec<String>, Option<String>), String> {
    let (commit, entries) = (Arc::new(Commit::head(dir, git_dir).await?), entries.clone());
    let had = commit.clone();
    let (mut found, unsure, read) = aside(move |_| had.lacks(&entries, &named)).await?;
    found.extend(commit.differs(dir, git_dir, &read).await?);
    Ok((found, unsure))
}

/// The folders of `common/worktrees` that are registered for the work tree `dir`.
/// A missing `worktrees` subfolder is empty only when `common` itself is present and readable without it.
pub(super) fn registrations(common: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let unread = |e: io::Error| format!("有的内容读不了（项目仓库里的工作树登记：{e}）");
    let folder = common.join("worktrees");
    let all = match fs::read_dir(literal(&folder)) {
        Ok(all) => all,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let entries = match fs::read_dir(literal(common)) {
                Ok(entries) => entries,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Err(format!("找不到项目仓库的公共目录（{}）", common.display()));
                }
                Err(e) => return Err(unread(e)),
            };
            for entry in entries {
                if entry.map_err(unread)?.file_name() == "worktrees" {
                    return Err(format!("项目仓库里的工作树登记目录正在变动（{}）", folder.display()));
                }
            }
            return Ok(Vec::new());
        }
        Err(e) => return Err(unread(e)),
    };
    let mut found = Vec::new();
    for own in all {
        // Not its `path()`: git is given this one, and does not know `\\?\`.
        let own = folder.join(own.map_err(unread)?.file_name());
        if registered(&own)?.is_some_and(|at| super::leftovers::same_place(&at, dir)) {
            found.push(own);
        }
    }
    found.sort();
    Ok(found)
}

/// Whether `dir` looks like a git repository. Git passes over a `.git` that is none, and looks further up. It wants more
/// than this, so whoever asks git has to compare whose answer it was ([`same_folder`]).
pub(super) fn is_git_folder(dir: &Path) -> bool {
    dir.join("objects").is_dir() && dir.join("HEAD").is_file()
}

/// The git folder that the work trees of `repository` have in common, as far as the disk tells it, and whether the
/// project has it itself. Otherwise it is one of a folder above: the project may be a part of that repository, or have
/// lost its own for now. Git, too, looks above the place that a link leads to.
pub(super) fn common_of(repository: &Path) -> Option<(PathBuf, bool)> {
    let repository = &*fs::canonicalize(repository).ok()?;
    if is_git_folder(repository) {
        return Some((repository.to_path_buf(), true));
    }
    let above = |at: &&Path| fs::symlink_metadata(at.join(".git")).is_ok();
    let at = repository.ancestors().find(above)?;
    let common = fs::canonicalize(named_by(&at.join(".git"))?).ok()?;
    is_git_folder(&common).then_some((common, at == repository))
}

/// Whether both are there and are one folder.
pub(super) fn same_folder(one: &Path, other: &Path) -> bool {
    matches!((fs::canonicalize(one), fs::canonicalize(other)), (Ok(one), Ok(other)) if one == other)
}

/// The common git folder that a `.git` is or names.
fn named_by(git: &Path) -> Option<PathBuf> {
    if git.is_dir() {
        return Some(git.to_path_buf());
    }
    // A submodule or a linked work tree.
    let text = fs::read_to_string(git).ok()?;
    let own = git.parent()?.join(text.lines().next()?.strip_prefix("gitdir:")?.trim());
    match fs::read_to_string(own.join("commondir")) {
        Ok(to) => Some(own.join(to.trim())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(own),
        Err(_) => None,
    }
}

/// The work tree the registration `own` is for; `None` when it names none (git removes such a one by itself).
pub(super) fn registered(own: &Path) -> Result<Option<PathBuf>, String> {
    let text = match fs::read_to_string(own.join("gitdir")) {
        Ok(text) => text,
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(None),
        Err(e) => return Err(format!("有的内容读不了（项目仓库里的工作树登记：{e}）")),
    };
    // Relative with `worktree.useRelativePaths`.
    Ok(own.join(text.trim_end_matches(['\r', '\n'])).parent().map(Path::to_path_buf))
}

#[cfg(test)]
#[path = "worktree_disk_tests.rs"]
mod tests;
