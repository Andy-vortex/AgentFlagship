//! What is on the disk in a member's work tree, found by walking it, and whether the commit it stands on has all of it.
//!
//! `git status` is no answer to that: it does not look below a submodule or a repository inside the work tree, takes
//! a file whose size and times did not change for unchanged, and calls a file clean when a filter dropped what is new
//! in it. So [`walk`] lists everything there is, and [`Commit::lacks`] goes through that list, not through git's: an entry
//! is either the one the commit has at this path, of the same kind and with the same content, or it is reported. Only a
//! folder needs no counterpart, outside of submodules: it has nothing but its entries.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::leftovers::{ask, fed};

/// For the walk, and for each of the two times all files are read.
const LIMIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Is {
    File { runs: bool },
    Link,
    Folder,
    Other,
}

/// What tells without reading it whether an entry is still the one it was.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Stamp {
    is: Is,
    len: u64,
    written: Option<SystemTime>,
    /// Device, inode and time of the last change (POSIX); the creation time (Windows).
    id: [i128; 3],
}

/// Every entry below a folder by its path from there, with `/`.
pub(super) type Entries = BTreeMap<String, Stamp>;

#[cfg(unix)]
fn id(meta: &fs::Metadata) -> [i128; 3] {
    use std::os::unix::fs::MetadataExt;
    [meta.dev().into(), meta.ino().into(), i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec())]
}

#[cfg(windows)]
fn id(meta: &fs::Metadata) -> [i128; 3] {
    use std::os::windows::fs::MetadataExt;
    [meta.creation_time().into(), meta.file_attributes().into(), 0]
}

pub(super) fn stamp(meta: &fs::Metadata) -> Stamp {
    let kind = meta.file_type();
    #[cfg(unix)]
    let runs = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0;
    #[cfg(windows)]
    let runs = false;
    let is = match () {
        _ if kind.is_symlink() => Is::Link,
        _ if kind.is_dir() => Is::Folder,
        _ if kind.is_file() => Is::File { runs },
        _ => Is::Other,
    };
    // A folder changes with what is in it, and that has an entry of its own.
    if is == Is::Folder {
        return Stamp { is, len: 0, written: None, id: [0; 3] };
    }
    Stamp { is, len: meta.len(), written: meta.modified().ok(), id: id(meta) }
}

/// Lists all of `dir`; links are not followed. What cannot be read or named is an error, never left out.
pub(super) fn walk(dir: &Path) -> Result<Entries, String> {
    walk_within(dir, LIMIT)
}

fn walk_within(dir: &Path, limit: Duration) -> Result<Entries, String> {
    let end = Instant::now() + limit;
    let unread = |path: &Path, e: io::Error| format!("有的内容读不了（逐个查看文件：{}：{e}）", path.display());
    let (mut all, mut open) = (Entries::new(), vec![(dir.to_path_buf(), String::new())]);
    while let Some((folder, prefix)) = open.pop() {
        for entry in fs::read_dir(&folder).map_err(|e| unread(&folder, e))? {
            if Instant::now() >= end {
                return Err(format!("逐个查看文件超时：{} 秒里没有看完", limit.as_secs()));
            }
            let entry = entry.map_err(|e| unread(&folder, e))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| unread(&path, e))?;
            let Some(name) = entry.file_name().to_str().map(|name| format!("{prefix}{name}")) else {
                return Err(format!("有名字认不出来的文件：{}", path.display()));
            };
            let stamp = stamp(&meta);
            if stamp.is == Is::Folder {
                open.push((path, format!("{name}/")));
            }
            all.insert(name, stamp);
        }
    }
    Ok(all)
}

/// [`walk`] off the runtime threads.
pub(super) async fn walked(dir: &Path) -> Result<Entries, String> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || walk(&dir)).await.unwrap_or_else(|e| Err(format!("逐个查看文件没有完成：{e}")))
}

/// The first entry that is not the same in both.
pub(super) fn difference<'a>(before: &'a Entries, now: &'a Entries) -> Option<&'a str> {
    let changed = now.iter().find(|(name, stamp)| before.get(*name) != Some(stamp));
    changed.or_else(|| before.iter().find(|(name, _)| !now.contains_key(*name))).map(|(name, _)| name.as_str())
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

    /// The first of `entries` that the commit does not have like this, judged without reading files. The `.git` at the
    /// top is none of the member's files; `look` has asked it.
    fn lacks(&self, entries: &Entries) -> Option<String> {
        for (name, stamp) in entries.iter().filter(|(name, _)| *name != ".git") {
            let mut above = name.match_indices('/').map(|(at, _)| &name[..at]);
            if above.any(|folder| self.0.get(folder).is_some_and(|(mode, _)| mode == SUBMODULE)) {
                return Some(format!("子模块或嵌套的 git 仓库的文件夹里有东西，git 不会替它担保：{name}"));
            }
            let same = match (self.0.get(name).map(|(mode, _)| mode.as_str()), stamp.is) {
                // A folder by itself is no work, and git keeps none; what is in it has entries of its own.
                (None, Is::Folder) => true,
                (Some(SUBMODULE), Is::Folder) | (Some(LINK), Is::Link) => true,
                // Git for Windows writes a link as a file with the place in it, unless told otherwise.
                (Some(LINK), Is::File { .. }) => cfg!(windows),
                (Some(mode), Is::File { runs }) => mode.starts_with("100") && (cfg!(windows) || runs == (mode == "100755")),
                _ => false,
            };
            if !same {
                return Some(format!("有提交里没有的文件，或者类型和提交里的不一样：{name}"));
            }
        }
        let gone = self.0.iter().find(|(name, (mode, _))| mode != SUBMODULE && !entries.contains_key(*name));
        gone.map(|(name, _)| format!("提交里有的文件，磁盘上没有了：{name}"))
    }

    /// The first file whose content is not the one the commit has. Every file is read.
    async fn differs(&self, dir: &Path, git_dir: &Path) -> Result<Option<String>, String> {
        let files: Vec<(&str, &str)> = self
            .0
            .iter()
            .filter(|(_, (mode, _))| mode.starts_with("100"))
            .map(|(name, (_, object))| (name.as_str(), object.as_str()))
            .collect();
        // `clean` may drop anything, and `ident` drops what is between its two `$`. LFS keeps what it replaces.
        let names: String = files.iter().map(|(name, _)| format!("{name}\0")).collect();
        let told = fed(dir, git_dir, &["check-attr", "-z", "--stdin", "filter", "ident"], &names, LIMIT).await?;
        let told: Vec<&str> = told.split_terminator('\0').collect();
        if told.len() != files.len() * 6 {
            return Err("git 答不出里面有没有别处没有的成果（check-attr：回答不全）".into());
        }
        let harmless = |of: &[&str]| matches!(of[2], "unspecified" | "unset") || (of[1] == "filter" && of[2] == "lfs");
        if let Some(of) = told.chunks(3).find(|of| !harmless(of)) {
            return Ok(Some(format!("有经过 git 过滤器（{}）的文件，没法确认它的内容别处也有：{}", of[1], of[0])));
        }
        // As they are; then those that differ as git would store them: what is left of a difference is one of line
        // ends, of the encoding, or LFS. In this order, for git itself takes a file with CRLF in the commit for changed.
        let changed = unlike(dir, git_dir, &files, true).await?;
        let changed = unlike(dir, git_dir, &changed, false).await?;
        if let Some((name, _)) = changed.first() {
            return Ok(Some(format!("内容和提交里的不一样：{name}")));
        }
        for (name, (_, object)) in self.0.iter().filter(|(_, (mode, _))| mode == LINK) {
            let should = ask(dir, git_dir, &["cat-file", "blob", object]).await?;
            let path = dir.join(name);
            let is = match fs::read_link(&path) {
                Ok(to) => to.to_str().map(str::to_string),
                Err(_) => fs::read_to_string(&path).ok(),
            };
            let native = |text: &str| if cfg!(windows) { text.replace('\\', "/") } else { text.to_string() };
            if should.contains(char::REPLACEMENT_CHARACTER) || is.is_none_or(|is| native(&is) != native(&should)) {
                return Ok(Some(format!("内容和提交里的不一样：{name}")));
            }
        }
        Ok(None)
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

/// What the work tree `dir` has that its `HEAD` does not, if anything, by going through `entries`, which is all of it.
/// What is `named` already, by itself or with a folder (`folder/`), is left out.
pub(super) async fn beyond_head(dir: &Path, git_dir: &Path, entries: &Entries, named: &HashSet<String>) -> Result<Option<String>, String> {
    let mut commit = Commit::head(dir, git_dir).await?;
    let rest: Entries;
    let entries = if named.is_empty() {
        entries
    } else {
        let is_new = |name: &str| !named.contains(name) && !name.match_indices('/').any(|(at, _)| named.contains(&name[..=at]));
        // A submodule stays one: what is in it was not named with it.
        commit.0.retain(|name, (mode, _)| mode == SUBMODULE || is_new(name));
        rest = entries.iter().filter(|(name, _)| is_new(name)).map(|(name, stamp)| (name.clone(), stamp.clone())).collect();
        &rest
    };
    match commit.lacks(entries) {
        Some(lacks) => Ok(Some(lacks)),
        None => commit.differs(dir, git_dir).await,
    }
}

/// The folders of `common/worktrees` that are registered for the work tree `dir`.
pub(super) fn registrations(common: &Path, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let unread = |e: io::Error| format!("有的内容读不了（项目仓库里的工作树登记：{e}）");
    let all = match fs::read_dir(common.join("worktrees")) {
        Ok(all) => all,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(unread(e)),
    };
    let mut found = Vec::new();
    for own in all {
        let own = own.map_err(unread)?.path();
        if registered(&own)?.is_some_and(|at| super::leftovers::same_place(&at, dir)) {
            found.push(own);
        }
    }
    Ok(found)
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
