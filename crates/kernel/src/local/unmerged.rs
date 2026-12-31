//! What a copy has that its git knows of and that is not on the branch `main`, asked of the copy itself. Only reads.
//!
//! The base is `main`: what a run changed gets there only once it is in the user's folder (`publish`). Every
//! question is answered for itself, and whatever git cannot tell, for whatever reason, counts as something: a warning
//! too, since git leaves out what it warns about and still ends well (a branch file cut off by a power failure is one).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::check::{Found, some};
use super::mirror::MirrorError;
use super::publish::blocking;
use super::strays::{self, Seen, Tree};
use super::watch::Watch;
use super::{files, journal};
use crate::worktree::{self, Ended, NoAnswer};

const LIMIT: Duration = Duration::from_secs(60);
pub(super) const BASE: &str = "refs/heads/main";
/// Git answers in the user's language otherwise, and some of the answers are taken apart here.
const PLAIN: &[(&str, &str)] = &[("LC_ALL", "C"), ("LANGUAGE", "C")];

/// Why a question put to Git about a copy got no answer. `Silent` means Git did not run to its own end
/// (timed out, stopped, missing, could not start): the copy itself may be intact and must not be deleted
/// without an answer. `Other` means Git ran to its own end and failed or warned, or the copy's files could
/// not be read.
#[derive(Debug, Clone)]
pub(super) enum UnmergedError {
    Silent { command: String, why: NoAnswer },
    Other(String),
}

impl UnmergedError {
    pub fn detail(&self) -> String {
        match self {
            UnmergedError::Silent { command, why } => format!("git {command}: {}", why.clone().in_full()),
            UnmergedError::Other(text) => text.clone(),
        }
    }

    pub fn into_mirror_error(self) -> MirrorError {
        match self {
            UnmergedError::Silent { command, why } => MirrorError::of_git(&command, why),
            UnmergedError::Other(text) => MirrorError::Git(text),
        }
    }
}

/// What [`look`] found, together with any question Git did not answer at all (timed out, could not start, …).
pub(super) struct Looked {
    pub found: Vec<Found>,
    pub silent: Vec<(&'static str, String, NoAnswer)>,
}

impl Looked {
    fn note(&mut self, what: &'static str, error: UnmergedError) {
        self.found.push(Found::unknown(what, error.detail()));
        if let UnmergedError::Silent { command, why } = error {
            self.silent.push((what, command, why));
        }
    }
}

/// The repository is named, as `mirror::git` does, and not even its index is refreshed. `Err`: what git said.
#[cfg(test)]
pub(super) async fn git(mirror: &Path, args: &[&str]) -> Result<String, String> {
    ask(&mirror.join(".git"), args).await.map_err(|e| e.detail())
}

async fn ask_mirror(mirror: &Path, args: &[&str]) -> Result<String, UnmergedError> {
    ask(&mirror.join(".git"), args).await
}

/// The same of a work tree by its folder in `.git/worktrees`; that folder does not have to be where it was.
pub(super) async fn ask(git_dir: &Path, args: &[&str]) -> Result<String, UnmergedError> {
    ask_fed(git_dir, args, b"").await
}

/// Runs a read-only git command against `git_dir` with `input` on stdin.
pub(super) async fn ask_fed(git_dir: &Path, args: &[&str], input: &[u8]) -> Result<String, UnmergedError> {
    let (&cmd, rest) = args.split_first().expect("unmerged::ask_fed requires a git subcommand");
    let named = format!("--git-dir={}", git_dir.to_string_lossy());
    let mut argv = vec!["-c", "core.quotepath=false", "--no-optional-locks", "--no-replace-objects", named.as_str(), cmd];
    argv.extend_from_slice(rest);
    ask_raw(git_dir, cmd, &argv, input).await
}

/// Runs a read-only git command inside a working tree `cwd` with `input` on stdin.
pub(super) async fn ask_work_tree(cwd: &Path, args: &[&str], input: &[u8]) -> Result<String, UnmergedError> {
    let (&cmd, rest) = args.split_first().expect("unmerged::ask_work_tree requires a git subcommand");
    let mut argv = vec!["-c", "core.quotepath=false", "--no-optional-locks", "--no-replace-objects", cmd];
    argv.extend_from_slice(rest);
    ask_raw(cwd, cmd, &argv, input).await
}

async fn ask_raw(cwd: &Path, cmd: &str, argv: &[&str], input: &[u8]) -> Result<String, UnmergedError> {
    let text = Arc::new(Mutex::new(Vec::new()));
    let sink = text.clone();
    // Without a limit on the length: a list that is cut off would be one that says too little.
    let keep = move |bytes: &[u8]| sink.lock().unwrap_or_else(|p| p.into_inner()).extend_from_slice(bytes);
    let out = worktree::git_fed(cwd, argv, LIMIT, PLAIN, input, Some(Arc::new(keep))).await;
    out.printed_in_peace().map_err(|why| match why.ended {
        Ended::Exited => UnmergedError::Other(format!("git {cmd}: {}", why.in_full()).chars().take(2000).collect()),
        _ => UnmergedError::Silent { command: cmd.to_string(), why },
    })?;
    let bytes = std::mem::take(&mut *text.lock().unwrap_or_else(|p| p.into_inner()));
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn lines(text: &str) -> Vec<String> {
    text.lines().filter(|line| !line.is_empty()).map(str::to_string).collect()
}

/// The files of the commit `rev`.
pub(super) async fn tree(git_dir: &Path, rev: &str) -> Result<Tree, UnmergedError> {
    let listed = ask(git_dir, &["ls-tree", "-r", "-z", rev]).await?;
    let mut tree = Tree::new();
    for entry in listed.split('\0').filter(|entry| !entry.is_empty()) {
        let (what, name) = entry.split_once('\t').ok_or_else(|| UnmergedError::Other("git ls-tree: a line without a name".into()))?;
        if let [_, "blob", id] = what.split(' ').collect::<Vec<_>>()[..] {
            tree.insert(name.to_string(), id.to_string());
        }
    }
    Ok(tree)
}

/// Everything git knows of that `main` does not have.
pub(super) async fn look(mirror: &Path, watch: &Arc<Watch>) -> Looked {
    let mut looked = Looked { found: Vec::new(), silent: Vec::new() };
    match ask_mirror(mirror, &["rev-parse", "--symbolic-full-name", "HEAD"]).await {
        Ok(on) if on.trim() == BASE => {}
        // On no branch.
        Ok(on) if on.trim() == "HEAD" => {
            looked.found.push(Found::new("head", "里面的 git 仓库现在停在一个单独的提交上，不在主线 main 上".into()))
        }
        Ok(on) => looked.found.push(Found::new("head", format!("里面的 git 仓库现在停在 {}，不在主线 main 上", on.trim()))),
        Err(error) => looked.note("里面的 git 仓库现在停在哪里", error),
    }
    match refs(mirror).await {
        Ok(more) => looked.found.extend(more),
        Err(error) => looked.note("里面有哪些没并进主线的分支、暂存和标签", error),
    }
    match commits(mirror).await {
        Ok(more) => looked.found.extend(more),
        Err(error) => looked.note("里面有没有已经没有分支指着的提交", error),
    }
    match loose(mirror).await {
        Ok(more) => looked.found.extend(more),
        Err(error) => looked.note("里面有没有没有名字指着的内容", error),
    }
    let (at, main) = (mirror.to_path_buf(), ask_mirror(mirror, &["rev-parse", "--verify", BASE]).await);
    match main {
        Ok(main) => match blocking(move || others_commits(&at, main.trim())).await.unwrap_or_else(Err) {
            Ok(more) => looked.found.extend(more),
            Err(error) => looked.found.push(Found::unknown("主线上的提交是不是都是本程序做的", error)),
        },
        Err(error) => looked.note("主线上的提交是不是都是本程序做的", error),
    }
    let (staged_found, staged_silent) = staged(&mirror.join(".git"), "", "这一份里").await;
    looked.found.extend(staged_found);
    looked.silent.extend(staged_silent);
    let wt = work_trees(mirror, watch).await;
    looked.found.extend(wt.found);
    looked.silent.extend(wt.silent);
    looked
}

/// Branches, the stash, and every other name that leads to something `main` does not have.
async fn refs(mirror: &Path) -> Result<Vec<Found>, UnmergedError> {
    let merged: BTreeSet<String> =
        lines(&ask_mirror(mirror, &["for-each-ref", "--format=%(refname)", &format!("--merged={BASE}")]).await?).into_iter().collect();
    let all = ask_mirror(mirror, &["for-each-ref", "--format=%(objecttype) %(objectname) %(refname)"]).await?;
    let (mut branches, mut others, mut stash) = (Vec::new(), Vec::new(), None);
    for line in lines(&all) {
        let [kind, id, name] = line.splitn(3, ' ').collect::<Vec<_>>()[..] else {
            return Err(UnmergedError::Other(format!("git for-each-ref: {line}")));
        };
        // A tag with a text of its own is not on any branch, whatever it leads to.
        if name == BASE || kind == "commit" && merged.contains(name) {
            continue;
        }
        if name == "refs/stash" {
            stash = Some(id.to_string());
        } else if let Some(branch) = name.strip_prefix("refs/heads/") {
            branches.push(Seen { name: branch.into(), stamp: id.into() });
        } else {
            let short = name.strip_prefix("refs/tags/").map_or(name.to_string(), |tag| format!("标签 {tag}"));
            others.push(Seen { name: short, stamp: id.into() });
        }
    }
    let mut found = Vec::new();
    if !branches.is_empty() {
        found.push(Found::of("branches", format!("有 {} 个分支上的改动没有并进主线：{}", branches.len(), some(&branches)), branches));
    }
    if let Some(top) = stash {
        let log = ask_mirror(mirror, &["rev-list", "--walk-reflogs", "refs/stash"]).await?;
        let mut kept: Vec<Seen> = lines(&log).into_iter().map(|id| Seen { name: id, stamp: String::new() }).collect();
        if kept.is_empty() {
            kept.push(Seen { name: top, stamp: String::new() });
        }
        found.push(Found::of("stash", format!("有 {} 份用 git stash 存起来的改动", kept.len()), kept));
    }
    if !others.is_empty() {
        let text = format!("还有 {} 个标签或别的名字，指着主线上没有的东西：{}", others.len(), some(&others));
        found.push(Found::of("refs", text, others));
    }
    Ok(found)
}

/// Commits no branch or other name leads to, but only what these were before, or the head of a work tree.
async fn commits(mirror: &Path) -> Result<Option<Found>, UnmergedError> {
    let named: BTreeSet<String> = lines(&ask_mirror(mirror, &["rev-list", "--glob=refs/*", "--not", BASE]).await?).into_iter().collect();
    let all = lines(&ask_mirror(mirror, &["rev-list", "--all", "--reflog", "--not", BASE]).await?);
    Ok(unnamed(all.into_iter().filter(|id| !named.contains(id)).collect(), "commits"))
}

fn unnamed(ids: Vec<String>, kind: &'static str) -> Option<Found> {
    let detail = ids.iter().take(50).cloned().collect::<Vec<_>>().join("\n");
    let seen: Vec<Seen> = ids.into_iter().map(|id| Seen { name: id, stamp: String::new() }).collect();
    let text = format!("有 {} 个提交没有并进主线，也没有分支指着", seen.len());
    (!seen.is_empty()).then(|| Found::of(kind, text, seen).with(detail))
}

/// What nothing at all leads to any more. Also says whether everything the names need is there. Lists of a folder
/// are left out: what they list is told by itself.
async fn loose(mirror: &Path) -> Result<Vec<Found>, UnmergedError> {
    let (mut contents, mut ids) = (Vec::new(), Vec::new());
    for line in lines(&ask_mirror(mirror, &["fsck", "--unreachable", "--connectivity-only", "--no-progress"]).await?) {
        match line.strip_prefix("unreachable ").and_then(|rest| rest.split_once(' ')) {
            Some(("blob", id)) => contents.push(id.to_string()),
            Some(("tree", _)) => {}
            Some((_, id)) => ids.push(id.to_string()),
            None => return Err(UnmergedError::Other(format!("git fsck: {line}"))),
        }
    }
    contents.sort();
    ids.sort();
    let mut found: Vec<Found> = unnamed(ids, "looseCommits").into_iter().collect();
    if !contents.is_empty() {
        let detail = contents.iter().take(50).cloned().collect::<Vec<_>>().join("\n");
        let seen: Vec<Seen> = contents.into_iter().map(|id| Seen { name: id, stamp: String::new() }).collect();
        let text = format!("有 {} 份内容曾经暂存过，后来撤回或换掉了，现在没有文件名指着它们", seen.len());
        found.push(Found::of("loose", text, seen).with(detail));
    }
    Ok(found)
}

/// Whether this program made the step `said` of `main`: an import, a sync, an undo, and a run's result that went to the
/// user's folder (`git_run::publish`); and it goes back to where it was when one of these broke off (`mirror::restore`).
fn is_ours(said: &str) -> bool {
    let sha = |text: &str| crate::orchestrator::git_run::is_full_sha(text);
    ["commit (initial): 导入本地文件夹", "commit: 同步本地文件夹", "commit: 撤销写回"].contains(&said)
        || said.strip_prefix("merge ").and_then(|rest| rest.strip_suffix(": Fast-forward")).is_some_and(sha)
        || said.strip_prefix("reset: moving to ").is_some_and(|to| sha(to) || to == "HEAD")
}

/// Commits somebody else put on `main`, by the log git keeps of that branch: what a commit says of itself can be anything.
fn others_commits(mirror: &Path, main: &str) -> Result<Option<Found>, String> {
    let log = fs::read(mirror.join(".git").join("logs").join(BASE)).map_err(|e| format!("logs/{BASE}: {e}"))?;
    let log = String::from_utf8_lossy(&log).into_owned();
    let (mut at, mut others) = ("0".repeat(main.len()), Vec::new());
    for line in lines(&log) {
        let (step, said) = line.split_once('\t').unwrap_or((&line, ""));
        let mut ids = step.split(' ');
        let (from, to) = (ids.next().unwrap_or_default(), ids.next().unwrap_or_default());
        if from != at {
            return Err(format!("logs/{BASE}: a step is missing before {to}"));
        }
        at = to.to_string();
        if !is_ours(said) {
            others.push(Seen { name: said.split_once(": ").map_or(said, |(_, subject)| subject).to_string(), stamp: at.clone() });
        }
    }
    if at != main {
        return Err(format!("logs/{BASE}: ends at {at}, not at {main}"));
    }
    let text = format!("主线上有 {} 个不是本程序做的提交：{}", others.len(), some(&others));
    Ok((!others.is_empty()).then(|| Found::of("othersCommits", text, others)))
}

/// What was added and is in no commit, by the index of `git_dir` alone: the files themselves may be long gone.
async fn staged(git_dir: &Path, id: &str, place: &str) -> (Option<Found>, Option<(&'static str, String, NoAnswer)>) {
    let what = format!("{place}有没有 add 过、没提交的改动");
    let what_label = if id.is_empty() {
        "这一份里有没有 add 过、没提交的改动"
    } else {
        "成员的工作目录里有没有 add 过、没提交的改动"
    };
    // Git takes a missing index for an empty one.
    match (fs::symlink_metadata(git_dir.join("index")), tree(git_dir, "HEAD").await) {
        (Ok(_), Ok(_)) => {}
        (Err(_), Ok(tree)) if tree.is_empty() => return (None, None),
        (Err(error), Ok(_)) => return (Some(Found::unknown(&what, format!("index: {error}"))), None),
        (_, Err(error)) => {
            let found = Found::unknown(&what, error.detail());
            let silent = match error {
                UnmergedError::Silent { command, why } => Some((what_label, command, why)),
                UnmergedError::Other(_) => None,
            };
            return (Some(found), silent);
        }
    }
    let listed = match ask(git_dir, &["diff-index", "--cached", "--raw", "--no-abbrev", "--no-renames", "-z", "HEAD"]).await {
        Ok(listed) => listed,
        Err(error) => {
            let found = Found::unknown(&what, error.detail());
            let silent = match error {
                UnmergedError::Silent { command, why } => Some((what_label, command, why)),
                UnmergedError::Other(_) => None,
            };
            return (Some(found), silent);
        }
    };
    let mut parts = listed.split('\0').filter(|part| !part.is_empty());
    let mut seen = Vec::new();
    while let Some(change) = parts.next() {
        let fields: Vec<&str> = change.split(' ').collect();
        let (Some(name), [_, _, _, to, how]) = (parts.next(), &fields[..]) else {
            return (Some(Found::unknown(&what, format!("git diff-index: {change}"))), None);
        };
        // Taken out of the index: `HEAD` still has it.
        if *how != "D" {
            seen.push(Seen { name: name.into(), stamp: format!("{id} {to}") });
        }
    }
    let text = format!("{place}有 {} 个文件的改动 add 过、没提交：{}", seen.len(), some(&seen));
    ((!seen.is_empty()).then(|| Found::of("staged", text, seen)), None)
}

/// The work trees of members: they belong to this repository, and nobody knows them any more without it.
async fn work_trees(mirror: &Path, watch: &Arc<Watch>) -> Looked {
    let at = mirror.join(".git").join("worktrees");
    let listed = blocking(move || -> std::io::Result<Vec<(String, PathBuf)>> {
        let mut dirs = super::cleanup::entries(&at)?;
        dirs.sort();
        Ok(dirs)
    });
    let dirs = match listed.await.and_then(|listed| listed.map_err(|e| e.to_string())) {
        Ok(dirs) => dirs,
        Err(error) => {
            return Looked { found: vec![Found::unknown("还有没有成员的工作目录连着它", error)], silent: Vec::new() };
        }
    };
    let mut looked = Looked { found: Vec::new(), silent: Vec::new() };
    for (id, dir) in dirs {
        let (staged_found, staged_silent) = staged(&dir, &id, "成员的一个工作目录里").await;
        looked.found.extend(staged_found);
        looked.silent.extend(staged_silent);
        match ask(&dir, &["for-each-ref", "--format=%(objectname) %(refname)", "refs/worktree", "refs/bisect", "refs/rewritten"]).await {
            Ok(own) => {
                let seen: Vec<Seen> = lines(&own).into_iter().map(|name| Seen { name, stamp: id.clone() }).collect();
                if !seen.is_empty() {
                    let text = format!("成员的一个工作目录有 {} 个只有它自己看得到的名字，指着一些内容", seen.len());
                    looked.found.push(Found::of("refs", text, seen));
                }
            }
            Err(error) => looked.note("成员的工作目录自己留了哪些名字", error),
        }
        let (wt_found, wt_silent) = work_tree(&id, &dir, watch).await;
        looked.found.extend(wt_found);
        looked.silent.extend(wt_silent);
    }
    looked
}

/// The folder of one work tree, if it is still there.
async fn work_tree(id: &str, dir: &Path, watch: &Arc<Watch>) -> (Option<Found>, Option<(&'static str, String, NoAnswer)>) {
    let (at, unclear) = (dir.to_path_buf(), "成员的一个工作目录还在不在");
    let place = blocking(move || {
        // The `.git` file of the work tree.
        let named = fs::read_to_string(at.join("gitdir"))?;
        let file = at.join(named.trim());
        match fs::symlink_metadata(&file) {
            Ok(_) => Ok(file.parent().map(Path::to_path_buf)),
            Err(e) if journal::is_absent(&e) => Ok(None),
            Err(e) => Err(e),
        }
    });
    let place = match place.await.and_then(|place| place.map_err(|e: std::io::Error| e.to_string())) {
        Ok(Some(place)) => place,
        Ok(None) => return (None, None),
        Err(error) => return (Some(Found::unknown(unclear, error)), None),
    };
    // No start deletes it (`orphans`).
    let after = "删了这一份以后就没人认这个工作目录了；程序自己不会删它，它会留在原来的地方";
    let mut silent = None;
    let looked = match tree(dir, "HEAD").await {
        Ok(tree) => {
            let root = place.clone();
            watch.blocking(move |watch| strays::look(&root, &tree, watch)).await
        }
        Err(error) => {
            let detail = error.detail();
            if let UnmergedError::Silent { command, why } = error {
                silent = Some(("成员的工作目录里有没有没提交的东西", command, why));
            }
            Err(detail)
        }
    };
    // What a link in its place leads to is somebody else's; where the member's files are, nobody can say.
    let looked = looked.and_then(|strays| if strays.is_link { Err("a link".into()) } else { Ok(strays) });
    let (said, mut seen) = match looked {
        Ok(strays) if strays.unsure.is_empty() && strays.repositories.is_empty() && strays.files.is_empty() => {
            ("里面没有没提交的文件".to_string(), vec![])
        }
        Ok(strays) => {
            let mut seen = [strays.files, strays.repositories].concat();
            let mut said = match seen.len() {
                0 => String::new(),
                n => format!("里面有 {n} 个没提交的文件：{}", some(&seen)),
            };
            if !strays.unsure.is_empty() {
                let more = if said.is_empty() { "里面" } else { "，另外" };
                said += &format!("{more}有 {} 处读不了，只能当作有没提交的东西：{}", strays.unsure.len(), some(&strays.unsure));
                seen.extend(strays.unsure);
            }
            (said, seen)
        }
        Err(_) => ("没能查清里面有没有没提交的东西，只能当作有".into(), vec![Seen { name: "?".into(), stamp: String::new() }]),
    };
    seen.push(Seen { name: id.into(), stamp: String::new() });
    (Some(Found::of("workTree", format!("还有成员的工作目录连着这一份，{said}。{after}"), seen).with(place.to_string_lossy())), silent)
}

/// Whether there is a repository to ask at all.
pub(super) fn stands(mirror: &Path) -> Result<(), String> {
    for dir in [mirror, &mirror.join(".git")] {
        if !files::stands(dir).map_err(|e| e.to_string())? {
            return Err("there is no git repository".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::pretend::{End, in_dir, pretend};
    use crate::util::test_dir;

    #[tokio::test]
    async fn ask_raw_error_wording_keeps_subcommand_verbatim() {
        let dir = test_dir("unmerged-ask-raw-wording");

        // Silent path (TimedOut): both `ask` (`ask_fed`) and `ask_work_tree` name the subcommand verbatim.
        let expected_silent = format!("git rev-parse: {}", NoAnswer::from(Ended::TimedOut).in_full());
        let expected_mirror = format!("git rev-parse: {}", NoAnswer::from(Ended::TimedOut));
        {
            let _silence = pretend(End::TimedOut, in_dir(&dir, &["rev-parse"]));
            let err = ask(&dir, &["rev-parse", "--verify", "HEAD"]).await.unwrap_err();
            assert_eq!(err.detail(), expected_silent);
            assert!(matches!(&err, UnmergedError::Silent { command, .. } if command == "rev-parse"), "{err:?}");
            assert_eq!(err.into_mirror_error().to_string(), expected_mirror);
        }
        {
            let _silence = pretend(End::TimedOut, in_dir(&dir, &["rev-parse"]));
            let err = ask_work_tree(&dir, &["rev-parse", "--verify", "HEAD"], b"").await.unwrap_err();
            assert_eq!(err.detail(), expected_silent);
            assert!(matches!(&err, UnmergedError::Silent { command, .. } if command == "rev-parse"), "{err:?}");
            assert_eq!(err.into_mirror_error().to_string(), expected_mirror);
        }

        // Exited path: non-repo directory makes `git rev-parse` exit non-zero and keeps the `git <cmd>: ` prefix.
        let err = ask_work_tree(&dir, &["rev-parse", "--verify", "HEAD"], b"").await.unwrap_err();
        let detail = err.detail();
        assert!(matches!(&err, UnmergedError::Other(msg) if msg == &detail), "{err:?}");
        assert!(detail.starts_with("git rev-parse: "), "unexpected detail: {detail}");
    }
}
