//! What is in a folder of a member (`<data>/worktrees/<session>/<thread>`) that nothing else has. This is for the user,
//! who decides whether it may go: nothing here changes anything, and no start asks it ([`super::unused`]).
//!
//! A folder is asked itself, with its own git, and walked (`worktree_disk.rs`). [`Report`] says what goes for good with
//! it, what stays elsewhere, and what cannot be told, which is never taken for nothing. A warning of git is such a thing
//! too: git leaves out what it warns about and still ends well. Not looked for, and gone with the folder: alternate data
//! streams of files (Windows).
//!
//! To delete the folder its registration in the repository goes as well (`<repository>/.git/worktrees/<thread>/`), and
//! with that all that git keeps there: where the member's `HEAD` was, and the repositories of its submodules. So that is
//! looked through too. No branch goes with it.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::Git;
use super::disk::{self, Walked, literal};
use crate::worktree;
use crate::worktree_quarantine::{lexical, linked, path_key};

const LIMIT: Duration = Duration::from_secs(60);
const NAMED: usize = 5;
/// The name a folder has while it is deleted: `<thread>.deleting`. Not one a member can get.
pub(crate) const GOING: &str = ".deleting";
/// The name it has for a moment while somebody looks whether it is in use (`contain::windows::probe_folder`).
const PROBED: &str = ".af-probe-";
const CANDIDATES: &str = "--glob=refs/heads/agentoffice/run-*";
/// Git answers in the user's language otherwise.
const PLAIN: &[(&str, &str)] = &[("LC_ALL", "C"), ("LANGUAGE", "C")];
/// What git keeps in the registration while something is only half done.
const HALF_DONE: [&str; 7] = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_LOG", "rebase-merge", "rebase-apply", "sequencer"];
/// What else is there of every work tree; the first is the kernel's own (`worktree_birth.rs`). Refs and logs are asked for; the commits in the last two are looked up.
const USUAL: [&str; 11] = [
    "agentoffice-registered-before.json",
    "HEAD",
    "index",
    "logs",
    "refs",
    "reftable",
    "commondir",
    "gitdir",
    "COMMIT_EDITMSG",
    "ORIG_HEAD",
    "FETCH_HEAD",
];

/// A folder that is still there, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub path: PathBuf,
    pub why: String,
}

/// What there is to look at or to delete: the folder of a member, or a candidate's.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    /// The project it belongs to, if that is known. Its registration is found there once the folder is gone.
    pub repository: Option<PathBuf>,
    /// The registration its `.git` named when that was last seen, for when it does not name this folder (any more).
    pub registration: Option<PathBuf>,
}

/// What [`look`] saw, in words for the user.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// Nothing else has it, and it goes for good with the folder.
    pub lost: Vec<String>,
    /// Still there afterwards.
    pub stays: Vec<String>,
    /// What could not be told. There may be more to lose.
    pub unclear: Vec<String>,
    /// Stands for all that was there, for [`super::removing`]; `None` when not all of it was seen.
    pub seen: Option<String>,
    /// Regular files counted in the folder from the same walk; `None` when not all of it was seen or anything could not be read.
    pub files: Option<usize>,
    /// Total bytes of those regular files; `None` when not all of it was seen or anything could not be read.
    pub bytes: Option<u64>,
    /// What `lost` says of the files is only of such that git ignores, and there is no repository in the folder.
    pub ignored: bool,
}

impl Report {
    /// Whether nothing would be lost, for sure.
    pub fn nothing(&self) -> bool {
        self.lost.is_empty() && self.unclear.is_empty()
    }

    /// Whether files that git ignores are all that would be lost, for sure.
    pub fn only_ignored(&self) -> bool {
        self.ignored && self.lost.len() == 1 && self.unclear.is_empty()
    }

    fn note(&mut self, told: Result<(), String>) {
        if let Err(why) = told {
            self.unclear.push(why);
        }
    }
}

fn unanswered(command: &str, said: &str) -> String {
    let said = said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("没有说明");
    format!("git 答不出里面有没有别处没有的成果（{command}：{}）", said.chars().take(200).collect::<String>())
}

/// What git said, if it is a whole answer.
fn answer(command: &str, out: Git, began: Instant, limit: Duration) -> Result<String, String> {
    match out.ok && out.stderr.trim().is_empty() {
        true => Ok(out.stdout),
        false if began.elapsed() >= limit => Err(unanswered(command, &format!("超时，{} 秒里没有答完", limit.as_secs()))),
        false => Err(unanswered(command, &out.stderr)),
    }
}

/// Asks the repository `git_dir` something that changes nothing, not even the index. `dir` is where it runs.
pub(super) async fn ask(dir: &Path, git_dir: &Path, args: &[&str]) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", git_dir.to_string_lossy());
    let work_tree = format!("--work-tree={}", dir.to_string_lossy());
    let mut argv = vec!["--no-optional-locks", "--no-replace-objects", git_dir.as_str(), work_tree.as_str()];
    argv.extend_from_slice(args);
    let began = Instant::now();
    answer(args[0], worktree::git_with_env(dir, &argv, LIMIT, PLAIN).await, began, LIMIT)
}

/// [`ask`] with something to read.
pub(super) async fn fed(dir: &Path, git_dir: &Path, args: &[&str], input: &str, limit: Duration) -> Result<String, String> {
    let git_dir = format!("--git-dir={}", git_dir.to_string_lossy());
    let work_tree = format!("--work-tree={}", dir.to_string_lossy());
    let mut argv = vec!["--no-optional-locks", "--no-replace-objects", git_dir.as_str(), work_tree.as_str()];
    argv.extend_from_slice(args);
    let began = Instant::now();
    answer(args[0], worktree::git_fed(dir, &argv, limit, PLAIN, input.as_bytes(), None).await, began, limit)
}

/// The name a folder has when nobody is deleting or probing it.
pub(super) fn plain_name(name: &str) -> &str {
    let mut name = name;
    loop {
        let probed = name.rfind(PROBED).filter(|at| name[at + PROBED.len()..].bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        match probed.map(|at| &name[..at]).or_else(|| name.strip_suffix(GOING)) {
            Some(shorter) if !shorter.is_empty() => name = shorter,
            _ => return name,
        }
    }
}

/// Whether this program itself gave the folder this name, to have it back in a moment.
pub(super) fn being_probed(name: &str) -> bool {
    name.contains(&format!("{PROBED}{}-", std::process::id()))
}

pub(super) fn name_of(dir: &Path) -> String {
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// [`path_key`] of the thing at `path` itself: of a link not of what it leads to, which may be another member's folder,
/// and of a folder by the name asked for. Windows tells the name a folder has by then, and somebody may be renaming it.
///
/// On Windows two names that differ only in case are one, also in a folder where the system tells them apart. This rests on
/// the program never making two such: the names are ids of its own.
pub(crate) fn own_key(path: &Path) -> Vec<String> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => {
            let name = name.to_string_lossy();
            let mut key = path_key(parent);
            key.push(if cfg!(windows) { name.to_lowercase() } else { name.into_owned() });
            key
        }
        _ => path_key(path),
    }
}

/// Whether both are the folder of the same member, under whichever of its names.
pub(super) fn same_place(a: &Path, b: &Path) -> bool {
    let key = |dir: &Path| own_key(&dir.with_file_name(plain_name(&name_of(dir))));
    key(a) == key(b)
}

/// Whether there is anything at `path`. What cannot be looked at is not taken for missing.
pub(super) fn is_there(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(literal(path)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("有的内容读不了：{e}")),
    }
}

/// Where a folder is that was `dir`.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Whereabouts {
    Here,
    /// A stop in the middle of a deletion or a probe left it under this name.
    As(PathBuf),
    Gone,
    /// It cannot be told.
    Unknown(String),
}

pub(super) fn whereabouts(dir: &Path) -> Whereabouts {
    match is_there(dir) {
        Ok(true) => return Whereabouts::Here,
        Ok(false) => {}
        Err(why) => return Whereabouts::Unknown(why),
    }
    let Some(parent) = dir.parent() else { return Whereabouts::Gone };
    let all = match fs::read_dir(literal(parent)) {
        Ok(all) => all,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return cut_off(parent).map_or(Whereabouts::Gone, Whereabouts::Unknown);
        }
        Err(e) => return Whereabouts::Unknown(format!("有的内容读不了：{e}")),
    };
    let name = name_of(dir);
    for entry in all {
        match entry {
            // It has got its name back since it was asked for.
            Ok(entry) if entry.file_name().to_string_lossy() == name => return Whereabouts::Here,
            Ok(entry) if plain_name(&entry.file_name().to_string_lossy()) == name => {
                return Whereabouts::As(parent.join(entry.file_name()));
            }
            Ok(_) => {}
            Err(e) => return Whereabouts::Unknown(format!("有的内容读不了：{e}")),
        }
    }
    // It may have got its name back while the others were read.
    match is_there(dir) {
        Ok(true) => Whereabouts::Here,
        Ok(false) => Whereabouts::Gone,
        Err(why) => Whereabouts::Unknown(why),
    }
}

/// What there is under the name `this` beside what has or had the name `other`.
#[derive(Debug, PartialEq)]
pub(super) enum Beside {
    /// Something else: they are two.
    Two,
    /// The one there is.
    One,
    /// Nothing any more.
    Gone,
}

/// One folder can be seen under both names when somebody renames it between two looks, so the names do not tell. The
/// folder itself does: whichever name it has, it is the same one.
pub(super) fn beside(other: &Path, this: &Path) -> Result<Beside, String> {
    let which = |at: &Path| match contain::volume::folder_identity(at) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        which => which.map(Some),
    };
    let (its, this_one) = (which(other), which(this));
    let (there, here) = match (&its, &this_one) {
        (_, Ok(None)) => (false, false),
        (Ok(None), Ok(Some(_))) => (false, true),
        (Ok(Some(its)), Ok(Some(this_one))) => (its != this_one, true),
        // A file or a link, or a disk that has no such mark: then what one look at all the names shows.
        _ => {
            let (mut there, mut here) = (false, false);
            let unread = |e: io::Error| format!("有的内容读不了：{e}");
            for entry in fs::read_dir(literal(this.parent().unwrap_or(this))).map_err(unread)? {
                let at = this.with_file_name(entry.map_err(unread)?.file_name());
                there |= own_key(&at) == own_key(other);
                here |= own_key(&at) == own_key(this);
            }
            (there && own_key(other) != own_key(this), here)
        }
    };
    if let Some(why) = this.parent().filter(|_| !here).and_then(cut_off) {
        return Err(why);
    }
    Ok(match (there, here) {
        (_, false) => Beside::Gone,
        (true, true) => Beside::Two,
        (false, true) => Beside::One,
    })
}

/// Why nobody can tell whether there is something in `dir`, which is not found: it is behind a link that leads nowhere for
/// now, or on a drive that is not there. `None`: it really is not there.
fn cut_off(dir: &Path) -> Option<String> {
    for at in dir.ancestors() {
        match fs::symlink_metadata(literal(at)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Some(format!("有的内容读不了：{e}")),
            Ok(meta) if meta.is_symlink() && fs::metadata(literal(at)).is_err() => {
                return Some(format!("{} 是个联接，它指向的地方现在够不着", at.display()));
            }
            Ok(_) => return None,
        }
    }
    Some(format!("{} 所在的盘现在够不着", dir.display()))
}

/// [`whereabouts`] of the folder that has or had the name `dir`, also when that is one a stop left it under.
pub(super) fn now_at(dir: &Path) -> Whereabouts {
    let plain = dir.with_file_name(plain_name(&name_of(dir)));
    match whereabouts(dir) {
        Whereabouts::Gone if plain != dir => match whereabouts(&plain) {
            Whereabouts::Here => Whereabouts::As(plain),
            other => other,
        },
        other => other,
    }
}

pub(super) fn some<T: AsRef<str>>(names: &[T]) -> String {
    let more = if names.len() > NAMED { format!(" 等 {} 个", names.len()) } else { String::new() };
    format!("{}{more}", names.iter().take(NAMED).map(AsRef::as_ref).collect::<Vec<_>>().join("、"))
}

/// The first of `all`, and how many there are.
fn commits(all: &[&str]) -> String {
    some(&all.iter().map(|commit| commit.chars().take(12).collect::<String>()).collect::<Vec<_>>())
}

pub(super) async fn common_of(workspace: &Path) -> Result<PathBuf, String> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let began = Instant::now();
    let common = worktree::git_with_env(workspace, &args, LIMIT, PLAIN).await;
    // A warning is no reason to doubt this one.
    let common = Git { stderr: if common.ok { String::new() } else { common.stderr }, ..common };
    answer("rev-parse", common, began, LIMIT).map(|common| PathBuf::from(common.trim_end_matches(['\r', '\n'])))
}

/// The part of its repository's git folder that the work tree `dir` is registered as, and that git folder.
pub(super) async fn registration(dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let places = ask(dir, &dir.join(".git"), &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).await?;
    let places: Vec<PathBuf> = places.lines().map(PathBuf::from).collect();
    let [own, common] = places.as_slice() else { return Err(unanswered("rev-parse", "")) };
    if own.parent() != Some(&common.join("worktrees")) {
        return Err("里面的 git 仓库不是程序建的那种工作树，没法确认有没有别处没有的成果".into());
    }
    match disk::registered(own)? {
        Some(at) if same_place(&at, dir) => Ok((own.clone(), common.clone())),
        at => {
            let at = at.map_or("没有写".to_string(), |at| at.display().to_string());
            Err(format!("它的 .git 指向的登记属于别的文件夹（{at}），没法确认有没有别处没有的成果"))
        }
    }
}

/// The git folder that has the registration `own`; `None` when that is no place for one. `Err`: it is not there now, so
/// nobody can tell what is registered in it.
pub(super) fn common_with(own: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some(all) = own.and_then(Path::parent).filter(|all| all.ends_with("worktrees")) else { return Ok(None) };
    let Some(common) = all.parent() else { return Ok(None) };
    if !disk::is_git_folder(common) {
        return Err(format!("它登记在 {} 里，那里现在没有完整的 git 仓库", common.display()));
    }
    Ok(Some(common.to_path_buf()))
}

/// Why it says nothing that a repository above the project has no registration of a folder: git looks there, too, when
/// the project's own is not there for now.
fn not_its_own(repository: &Path) -> String {
    format!("它的项目（{}）里现在没有自己的 git 仓库，上级文件夹的仓库里没有它的登记，说明不了什么", repository.display())
}

/// The git folder of the project of `item`, and what is registered there for the folder. This is for when the folder
/// cannot say it itself. `Err` when git answers from another repository than the one the disk shows: it goes on to one
/// above the project when it does not like something about the project's own, whatever that is.
pub(super) async fn by_the_project(item: &Item) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let Some(repository) = &item.repository else {
        return Err("不知道它属于哪个项目，没法确认项目仓库里还有没有它的登记和成果".into());
    };
    if !repository.is_dir() {
        let place = repository.display();
        return Err(format!("它的项目现在也够不着（{place}），没法确认项目仓库里还有没有它的登记和成果；接上以后可以再看一遍"));
    }
    let known = common_with(item.registration.as_deref())?;
    let common = common_of(known.as_deref().unwrap_or(repository)).await?;
    let Some((shown, its_own)) = known.map(|known| (known, true)).or_else(|| disk::common_of(repository)) else {
        return Err(not_its_own(repository));
    };
    if !disk::same_folder(&shown, &common) {
        let (shown, common) = (lexical(&shown), lexical(&common));
        let (shown, common) = (shown.display(), common.display());
        return Err(format!("git 不认它的项目仓库（{shown}），答的是另一个仓库（{common}），说明不了还有没有它的登记"));
    }
    let all = disk::registrations(&common, &item.path)?;
    if all.is_empty() && !its_own {
        return Err(not_its_own(repository));
    }
    Ok((common, all))
}

/// What goes in the project's repository when `item` is deleted, as [`by_the_project`].
pub(super) async fn registered_as(item: &Item) -> Result<(PathBuf, Vec<PathBuf>), String> {
    if !is_there(&item.path.join(".git"))? {
        return by_the_project(item).await;
    }
    let why = match registration(&item.path).await {
        Ok((own, common)) => return Ok((common, vec![own])),
        Err(why) => why,
    };
    let found = by_the_project(item).await?;
    match linked(&item.path) {
        _ if !found.1.is_empty() => Ok(found),
        Some(own) => left_behind(&own)?.map_or(Ok(found), Err),
        None => Err(why),
    }
}

/// Whether the registration `own` names a folder that is there and names it in turn.
fn serves_another(own: &Path) -> Result<bool, String> {
    Ok(disk::registered(own)?.as_deref().and_then(linked).is_some_and(|its| path_key(&its) == path_key(own)))
}

/// If `own` or `repository` belongs to an internal local copy under `<data_dir>/local/<id>/mirror`, returns whether
/// both `<id>` and `<id>.deleting` are confirmed gone from a readable `<data_dir>/local` (or absent `local` in a
/// readable `<data_dir>`). External repositories always return `Ok(false)`.
fn local_copy_gone(data_dir: &Path, repository: Option<&Path>, own: Option<&Path>) -> Result<bool, String> {
    let local_dir = data_dir.join("local");
    let local_key = path_key(&local_dir);
    let copy_id = |mirror: &Path| -> Option<String> {
        if mirror.file_name().and_then(|n| n.to_str()) != Some("mirror") {
            return None;
        }
        let copy = mirror.parent()?;
        let parent = copy.parent()?;
        if path_key(parent) != local_key {
            return None;
        }
        let raw = name_of(copy);
        let id = plain_name(&raw);
        (!id.is_empty()).then(|| id.to_string())
    };
    let mirror_from_own = own
        .and_then(Path::parent)
        .filter(|all| all.ends_with("worktrees"))
        .and_then(Path::parent)
        .filter(|common| common.file_name().and_then(|n| n.to_str()) == Some(".git"))
        .and_then(Path::parent);
    let Some(id) = mirror_from_own.and_then(copy_id).or_else(|| repository.and_then(copy_id)) else {
        return Ok(false);
    };
    let whole = local_dir.join(&id);
    let going = local_dir.join(format!("{id}{GOING}"));
    if is_there(&whole)? || is_there(&going)? {
        return Ok(false);
    }
    match fs::read_dir(literal(&local_dir)) {
        Ok(entries) => {
            for entry in entries {
                let name = entry.map_err(|e| format!("有的内容读不了：{e}"))?.file_name();
                if plain_name(&name.to_string_lossy()) == id {
                    return Ok(false);
                }
            }
            Ok(!is_there(&whole)? && !is_there(&going)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(why) = cut_off(&local_dir) {
                return Err(why);
            }
            fs::read_dir(literal(data_dir)).map_err(|e| format!("有的内容读不了：{e}"))?;
            Ok(!is_there(&local_dir)?)
        }
        Err(e) => Err(format!("有的内容读不了：{e}")),
    }
}

/// Whether the folder that was `dir`, and is gone, is registered in its project still. `own` is the registration its `.git`
/// named. This asks the disk only, not git; `Err` when it cannot be told.
pub(super) fn has_registration(dir: &Path, repository: Option<&Path>, own: Option<&Path>, data_dir: &Path) -> Result<bool, String> {
    if let Some(own) = own
        && is_there(own)?
        && !serves_another(own)?
    {
        return Ok(true);
    }
    if local_copy_gone(data_dir, repository, own)? {
        return Ok(false);
    }
    if let Some(common) = common_with(own)? {
        return Ok(!disk::registrations(&common, dir)?.is_empty());
    }
    let repository = repository.ok_or("不知道它属于哪个项目")?;
    if !repository.is_dir() {
        return Err(format!("它的项目现在够不着：{}", repository.display()));
    }
    let common = disk::common_of(repository);
    let (common, its_own) = common.ok_or_else(|| format!("它的项目里找不到 git 仓库：{}", repository.display()))?;
    match disk::registrations(&common, dir)?.is_empty() {
        true if !its_own => Err(not_its_own(repository)),
        none => Ok(!none),
    }
}

/// What is to be said of the registration `own` that a folder's `.git` names, when it does not name that folder: that it
/// is there still, for the data folder was moved, or part of it is gone. `None` when it is not there, or when it serves
/// another folder, which is there and says so too.
pub(super) fn left_behind(own: &Path) -> Result<Option<String>, String> {
    if !is_there(own)? {
        return common_with(Some(own)).map(|_| None);
    }
    if serves_another(own)? {
        return Ok(None);
    }
    let at = disk::registered(own)?;
    let at = at.map_or("没有写位置".to_string(), |at| format!("写着别的位置 {}", at.display()));
    Ok(Some(format!("它的登记 {} 还在，{at}，程序不替你拆；里面可能有别处没有的提交", own.display())))
}

/// The repositories of submodules that git keeps in the registration `own`: a member's commits there are nowhere else.
async fn submodules(own: &Path, records: &Walked, report: &mut Report) {
    let mut found = Vec::new();
    for name in records.all.keys().filter_map(|name| name.strip_suffix("/HEAD")) {
        let Some(module) = name.strip_prefix("modules/") else { continue };
        // `logs/HEAD` of one, or of `modules/<name>/worktrees`, is none.
        if !records.all.contains_key(&format!("{name}/objects")) {
            continue;
        }
        let at = own.join(name);
        // On no remote branch: also what was stashed, and what the member reset away or left without a branch.
        match ask(&at, &at, &["rev-list", "--all", "--reflog", "HEAD", "--not", "--remotes"]).await {
            Ok(all) if all.is_empty() => found.push(format!("{module}（提交都推送过）")),
            Ok(all) => found.push(format!("{module}（没推送过的提交：{}）", commits(&all.lines().collect::<Vec<_>>()))),
            Err(why) => found.push(format!("{module}（{why}）")),
        }
    }
    let all = if found.is_empty() { "认不出是哪个子模块的".into() } else { some(&found) };
    report.lost.push(format!("子模块的 git 仓库在它的登记里，提交和存起来的改动会跟着没：{all}"));
}

/// The commits that are named at the start of a line of one of git's notes.
fn noted(file: &Path) -> Result<Vec<String>, String> {
    let text = match fs::read(literal(file)) {
        Ok(text) => String::from_utf8_lossy(&text).into_owned(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("有的内容读不了（{}：{e}）", file.display())),
    };
    let first = text.lines().filter_map(|line| line.split_whitespace().next());
    Ok(first.filter(|word| word.len() >= 40 && word.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_string).collect())
}

/// Where git is asked about a work tree.
struct Place<'a> {
    /// Where it runs: the work tree, or the project when that is gone.
    dir: &'a Path,
    git_dir: &'a Path,
    /// Its registration.
    own: &'a Path,
    common: &'a Path,
    /// The member's own branch.
    branch: String,
}

fn own_branch(dir: &Path) -> String {
    format!("refs/heads/agentoffice/{}", plain_name(&name_of(dir)))
}

/// What the registration has that would be lost with it.
async fn recorded(at: &Place<'_>, records: &Walked, report: &mut Report) {
    report.unclear.extend(records.unclear.iter().cloned());
    let top: Vec<&str> = records.all.keys().map(String::as_str).filter(|name| !name.contains('/')).collect();
    if top.iter().any(|name| HALF_DONE.contains(name)) {
        report.lost.push("有做到一半的合并、变基或类似操作".into());
    }
    if top.contains(&"locked") {
        report.unclear.push("被 git worktree lock 锁住了，有人不想让它被清理".into());
    }
    if top.contains(&"modules") {
        submodules(at.own, records, report).await;
    }
    let known = |name: &str| {
        HALF_DONE.contains(&name) || USUAL.contains(&name) || matches!(name, "locked" | "modules" | "") || name.starts_with("sharedindex.")
    };
    let others: Vec<&str> = top.into_iter().filter(|name| !known(name)).collect();
    if !others.is_empty() {
        report.lost.push(format!("它的登记里有不认识的东西：{}", some(&others)));
    }
    let told = committed(at, report).await;
    report.note(told);
}

/// The commits and the stash of the work tree.
async fn committed(at: &Place<'_>, report: &mut Report) -> Result<(), String> {
    let refs = ["for-each-ref", "--format=%(refname)", "refs/worktree", "refs/bisect", "refs/rewritten", "refs/stash"];
    let refs = ask(at.dir, at.git_dir, &refs).await?;
    // Whatever they lead to: it need not be a commit, and nobody else can see them.
    let private: Vec<&str> = refs.lines().filter(|name| *name != "refs/stash").collect();
    if !private.is_empty() {
        report.lost.push(format!("有只属于这个工作树的 git 引用：{}", some(&private)));
    }
    if refs.lines().any(|name| name == "refs/stash") {
        // Every work tree of a repository has the same stash, and it outlives them.
        let entries = ask(at.dir, at.git_dir, &["log", "--walk-reflogs", "--format=%gs", "refs/stash"]).await?;
        let many = entries.lines().count();
        report.stays.push(format!("项目仓库的 git stash 列表里有 {many} 条存起来的改动，可能有在这里存的（会留着）"));
    }
    // Where the work tree has been: also what a member reset away again.
    let been = ask(at.dir, at.git_dir, &["rev-list", "--walk-reflogs", "HEAD"]).await?;
    if been.trim().is_empty() {
        report.unclear.push("git 没有留下这个工作树的历史记录，没法确认有没有别处没有的提交".into());
    }
    let mut from = vec!["HEAD".to_string()];
    from.extend(been.lines().map(str::to_string));
    for file in ["ORIG_HEAD", "FETCH_HEAD"] {
        from.extend(noted(&at.own.join(file))?);
    }
    // No branch goes with the folder, so whatever one of them has is not lost.
    let branches = ["rev-list", "--stdin", "--not", "--branches", "--tags", "--remotes"];
    let loose = fed(at.dir, at.git_dir, &branches, &(from.join("\n") + "\n"), LIMIT).await?;
    let loose: Vec<&str> = loose.lines().collect();
    if !loose.is_empty() {
        report.lost.push(format!("有提交不在任何分支上：{}", commits(&loose)));
    }
    unmerged(at, from, &loose, report).await
}

/// The commits `from` leads to, and those of the member's own branch, that are neither on the branch the user's
/// repository is on nor on a candidate branch, where its accepted work goes. Those that are `loose` were told.
async fn unmerged(at: &Place<'_>, mut from: Vec<String>, loose: &[&str], report: &mut Report) -> Result<(), String> {
    let own = ask(at.dir, at.git_dir, &["for-each-ref", "--format=%(refname)", &at.branch]).await?;
    from.extend(own.lines().map(str::to_string));
    if from.is_empty() {
        return Ok(());
    }
    let on = match ask(at.dir, at.common, &["rev-parse", "--symbolic-full-name", "HEAD"]).await {
        Ok(on) if on.starts_with("refs/heads/") => on.trim().to_string(),
        _ => return Err("项目的 git 仓库没有停在分支上，没法确认它的提交合入了没有（分支会留着）".into()),
    };
    // It is no candidate branch, whatever it is called.
    let except = format!("--exclude={}", at.branch);
    let left = ["rev-list", "--stdin", "--not", &on, &except, CANDIDATES];
    let left = fed(at.dir, at.git_dir, &left, &(from.join("\n") + "\n"), LIMIT).await?;
    let left: Vec<&str> = left.lines().filter(|commit| !loose.contains(commit)).collect();
    if !left.is_empty() {
        report.stays.push(format!("有提交还没有合入：{}（在项目仓库的分支上，分支会留着）", commits(&left)));
    }
    Ok(())
}

/// How the files that git ignores are named.
#[derive(Debug, Clone, Copy)]
enum Ignored {
    Each,
    /// By the folder that is ignored. Git's answer has an end (`GIT_OUTPUT_BYTES`), which the files of a build can pass.
    Folders,
}

/// Whether there is a repository below the top of a folder: a `.git`, or what git keeps in one.
fn has_repository(files: &Walked) -> bool {
    let bare = |name: &str| name.strip_suffix("HEAD").is_some_and(|at| files.all.contains_key(&format!("{at}objects")));
    files.all.keys().any(|name| name.ends_with("/.git") || bare(name))
}

/// What git says of the files in the work tree; what it names goes into `named`.
async fn changed(dir: &Path, git_dir: &Path, how: Ignored, named: &mut HashSet<String>, report: &mut Report) -> Result<(), String> {
    let ignored = match how {
        Ignored::Each => "--ignored",
        Ignored::Folders => "--ignored=matching",
    };
    let status = ["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all", ignored, "--ignore-submodules=none"];
    let status = ask(dir, git_dir, &status).await?;
    let changed: Vec<&str> = status.split('\0').filter_map(|entry| entry.get(3..)).collect();
    if !changed.is_empty() {
        report.lost.push(format!("有改过但没提交，或者没有记录过的文件：{}", some(&changed)));
        report.ignored = status.split('\0').filter(|entry| entry.len() > 3).all(|entry| entry.starts_with("!! "));
    }
    // Files git was told not to look at: `status` says nothing about them.
    let files = ask(dir, git_dir, &["ls-files", "-v", "-z"]).await?;
    let hidden: Vec<&str> =
        files.split('\0').filter(|f| f.starts_with(|c: char| c == 'S' || c.is_ascii_lowercase())).filter_map(|f| f.get(2..)).collect();
    if !hidden.is_empty() {
        report.lost.push(format!("有让 git 不要检查的文件：{}", some(&hidden)));
    }
    named.extend(changed.iter().chain(&hidden).map(|name| name.to_string()));
    Ok(())
}

/// Everything in `item` that would be lost with it. Takes as long as there is to read; whoever stops waiting ends it, and
/// what takes long is not on the threads that answer others.
pub async fn look(item: &Item) -> Report {
    look_as(item, Ignored::Each).await
}

/// [`look`] for who does not mind files that git ignores ([`Report::only_ignored`]), however many there are.
pub(super) async fn look_past_ignored(item: &Item) -> Report {
    look_as(item, Ignored::Folders).await
}

async fn look_as(item: &Item, how: Ignored) -> Report {
    let mut report = Report::default();
    let dir = item.path.as_path();
    match fs::symlink_metadata(literal(dir)) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            report.unclear.push("它不是普通的文件夹，是一个文件或联接：删的只是它自己，联接指向的地方不动".into());
            let mut totals = None;
            match disk::alone(dir) {
                Ok(it) => {
                    totals = Some(it.file_totals());
                    report.seen = disk::print(vec![it]).await;
                }
                Err(why) => report.unclear.push(why),
            }
            if item.repository.is_some() {
                match by_the_project(item).await {
                    Ok((_, own)) if own.is_empty() => {}
                    Ok(_) => report.stays.push("它在项目仓库里的登记会留着；它自己没了以后可以再看、再删一次".into()),
                    Err(why) => report.unclear.push(why),
                }
            }
            if report.seen.is_some()
                && let Some((files, bytes)) = totals
            {
                report.files = Some(files);
                report.bytes = Some(bytes);
            }
            return report;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return look_for(item).await,
        Err(e) => {
            report.unclear.push(format!("有的内容读不了：{e}"));
            return report;
        }
    }
    // First: what comes in while it is looked through is no part of it.
    let files = disk::walked(dir).await;
    let totals = files.file_totals();
    report.unclear.extend(files.unclear.iter().cloned());
    let mut seen = vec![files.clone()];
    let mut asked = false;
    match is_there(&dir.join(".git")) {
        Err(why) => report.unclear.push(why),
        Ok(false) => {
            let all: Vec<&str> = files.all.iter().filter(|(_, stamp)| !stamp.is_folder()).map(|(name, _)| name.as_str()).collect();
            if !all.is_empty() {
                report.lost.push(format!("它不是 git 工作树，但里面有文件：{}", some(&all)));
            }
        }
        Ok(true) => match registration(dir).await {
            Err(why) => report.unclear.push(why),
            Ok((own, common)) => {
                asked = true;
                let git_dir = dir.join(".git");
                let records = disk::walked(&own).await;
                let at = Place { dir, git_dir: &git_dir, own: &own, common: &common, branch: own_branch(dir) };
                recorded(&at, &records, &mut report).await;
                seen.push(without_place(records));
                let mut named = HashSet::new();
                let told = changed(dir, &git_dir, how, &mut named, &mut report).await;
                report.note(told);
                report.ignored &= !has_repository(&files);
                // That there is nothing git does not name only the disk can say.
                match disk::beyond_head(dir, &git_dir, &files.all, named).await {
                    Ok((more, unsure)) => {
                        report.lost.extend(more);
                        report.unclear.extend(unsure);
                    }
                    Err(why) => report.unclear.push(why),
                }
            }
        },
    }
    if !asked {
        // What a deletion that stopped has left, for one: `.git` may go first.
        seen.extend(registered_still(item, &mut report).await);
    }
    report.seen = disk::print(seen).await;
    if report.seen.is_some() && files.unclear.is_empty() {
        report.files = Some(totals.0);
        report.bytes = Some(totals.1);
    }
    report
}

/// Git writes anew where the folder is whenever it is asked something there.
pub(super) fn without_place(mut records: Walked) -> Walked {
    std::sync::Arc::make_mut(&mut records.all).remove("gitdir");
    records
}

/// [`look`] when the folder is not there any more: what the project still has registered for it.
async fn look_for(item: &Item) -> Report {
    let mut report = Report::default();
    match now_at(&item.path) {
        Whereabouts::Gone => {}
        Whereabouts::As(at) => {
            report.unclear.push(format!("它没有不在：上次停在半路，它现在叫 {}", name_of(&at)));
            return report;
        }
        Whereabouts::Here => {
            report.unclear.push("查看的时候它又出现了".into());
            return report;
        }
        Whereabouts::Unknown(why) => {
            report.unclear.push(why);
            return report;
        }
    }
    let told = report.unclear.len();
    let seen = registered_still(item, &mut report).await;
    if seen.is_empty()
        && let Some(own) = &item.registration
    {
        report.unclear.extend(left_behind(own).unwrap_or_else(Some));
    }
    // Without the project there is nothing to say yes to.
    if !seen.is_empty() || report.unclear.len() == told {
        report.seen = disk::print(seen).await;
    }
    if report.seen.is_some() {
        report.files = Some(0);
        report.bytes = Some(0);
    }
    report
}

/// What the project has registered for `item`, asked without the folder.
async fn registered_still(item: &Item, report: &mut Report) -> Vec<Walked> {
    let mut seen = Vec::new();
    let (common, all) = match by_the_project(item).await {
        Ok(found) => found,
        Err(why) => {
            report.unclear.push(why);
            return seen;
        }
    };
    // It is there: by_the_project has asked it.
    let repository = item.repository.as_deref().unwrap_or(&common);
    for own in &all {
        let records = disk::walked(own).await;
        let at = Place { dir: repository, git_dir: own, own, common: &common, branch: own_branch(&item.path) };
        recorded(&at, &records, report).await;
        // What was added and not committed is only in the index of the work tree.
        let added = ask(repository, own, &["diff-index", "--cached", "--name-only", "-z", "HEAD"]).await;
        match added {
            Ok(added) if added.is_empty() => {}
            Ok(added) => {
                let added: Vec<&str> = added.split_terminator('\0').collect();
                report.lost.push(format!("它在项目仓库里的登记有 git add 过、没提交的文件：{}", some(&added)));
            }
            Err(why) => report.unclear.push(why),
        }
        seen.push(without_place(records));
    }
    if all.is_empty() {
        let at = Place { dir: repository, git_dir: &common, own: &common, common: &common, branch: own_branch(&item.path) };
        let told = unmerged(&at, Vec::new(), &[], report).await;
        report.note(told);
    }
    seen
}

#[cfg(test)]
#[path = "worktree_leftovers_tests.rs"]
pub(super) mod tests;
