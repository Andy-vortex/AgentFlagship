//! What is told of a folder: real repositories, real folders.

use std::collections::BTreeMap;

use super::super::tests::{db, repo};
use super::*;
use crate::util::{TestDir, dir_link, test_dir};
use crate::worktree::{Context, Ended, Worktrees, git};
use crate::worktree_quarantine::{Kind, Quarantine, Target};

/// Every file below `dir` with its bytes, and every folder.
pub(in crate::worktree) fn contents(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let (mut all, mut open) = (BTreeMap::new(), vec![literal(dir)]);
    while let Some(next) = open.pop() {
        for entry in fs::read_dir(&next).unwrap().flatten() {
            let kind = entry.file_type().unwrap();
            all.insert(entry.path(), kind.is_file().then(|| fs::read(entry.path()).unwrap()));
            if kind.is_dir() {
                open.push(entry.path());
            }
        }
    }
    all
}

/// Lets nobody list `dir`, or everybody again. `false`: this user can all the same (root).
pub(in crate::worktree) fn shut(dir: &Path, yes: bool) -> bool {
    #[cfg(unix)]
    fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(if yes { 0 } else { 0o700 })).unwrap();
    #[cfg(windows)]
    {
        let how: &[&str] = if yes { &["/deny", "*S-1-1-0:(RD)"] } else { &["/remove:d", "*S-1-1-0"] };
        assert!(std::process::Command::new("icacls").arg(dir).args(how).output().unwrap().status.success());
    }
    fs::read_dir(dir).is_err()
}

pub(in crate::worktree) async fn run(dir: &Path, args: &[&str]) {
    let args = [&["-c", "protocol.file.allow=always"], args].concat();
    let done = git(dir, &args).await;
    // Git's own words may be none, as when the time limit ended it.
    let took = crate::worktree::ended::last().map(|last| last.took);
    assert!(done.ok, "git {args:?} took {took:?}: {done:?}");
}

pub(in crate::worktree) async fn commit(dir: &Path, file: &str) {
    fs::write(dir.join(file), "work\n").unwrap();
    run(dir, &["add", "-A"]).await;
    run(dir, &["commit", "-q", "-m", file]).await;
}

/// A project, a data folder and the work trees in it.
pub(in crate::worktree) struct Place {
    pub ws: TestDir,
    pub data: TestDir,
    pub trees: Worktrees,
    pub db: (crate::db::Db, TestDir),
}

impl Place {
    pub async fn new(label: &str) -> Place {
        let data = test_dir(&format!("{label}-data"));
        let trees = Worktrees::with_quarantine(&data, Quarantine::memory());
        Place { ws: repo(label).await, trees, data, db: db(&format!("{label}-db")) }
    }

    pub async fn member(&self, session: &str, thread: &str) -> Context {
        self.trees.prepare(&self.db.0, &self.ws, session, thread, Some("HEAD")).await.unwrap()
    }

    pub async fn dir(&self, thread: &str) -> PathBuf {
        self.member("s1", thread).await.execution_path
    }

    pub async fn branch(&self, name: &str) -> bool {
        git(&self.ws, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).await.ok
    }

    pub async fn registered(&self, thread: &str) -> bool {
        git(&self.ws, &["worktree", "list", "--porcelain"]).await.stdout.contains(&format!("/{thread}\n"))
    }

    pub async fn quarantine(&self, member: &Context) {
        let target = Target {
            path: member.execution_path.clone(),
            workspace_path: self.ws.to_path_buf(),
            branch_name: member.branch_name.clone(),
            thread_id: None,
        };
        // As a member that was still at work when the program was closed.
        assert!(self.trees.quarantine(&target, Kind::Shutdown, "关机时退出仍未确认", &[]).await);
    }

    pub fn item(&self, dir: &Path) -> Item {
        Item { path: dir.to_path_buf(), repository: Some(self.ws.to_path_buf()), registration: None }
    }

    pub async fn look(&self, dir: &Path) -> Report {
        look(&self.item(dir)).await
    }
}

const FILES: &str = "有改过但没提交，或者没有记录过的文件：";
const LOOSE: &str = "有提交不在任何分支上：";
const UNMERGED: &str = "有提交还没有合入：";
const UNKNOWN: &str = "git 答不出里面有没有别处没有的成果";

/// Leaves something in the work tree `dir` of `ws`, and says under what it is told: gone with the folder, there
/// afterwards, or not to be told.
pub(in crate::worktree) async fn leave(case: &str, ws: &Path, dir: &Path) -> (&'static str, &'static str) {
    let own = PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"]).await.stdout.trim());
    let write = |name: &str| fs::write(dir.join(name), "work\n").unwrap();
    match case {
        "changed" => write("a.txt"),
        "deleted" => fs::remove_file(dir.join("a.txt")).unwrap(),
        "untracked" => {
            fs::create_dir(dir.join("deep")).unwrap();
            write("deep/new.txt");
        }
        "ignored" => write("out.log"),
        "staged" => {
            write("new.txt");
            run(dir, &["add", "new.txt"]).await;
        }
        "nested" => {
            fs::create_dir(dir.join("nested")).unwrap();
            run(&dir.join("nested"), &["init", "-q"]).await;
        }
        "committed" => commit(dir, "new.txt").await,
        "reset away" => {
            commit(dir, "reset.txt").await;
            run(dir, &["reset", "-q", "--hard", "HEAD~1"]).await;
        }
        "detached" => {
            run(dir, &["checkout", "-q", "--detach"]).await;
            commit(dir, "detached.txt").await;
            run(dir, &["checkout", "-q", "-"]).await;
        }
        "own branch" => {
            commit(dir, "own.txt").await;
            run(dir, &["checkout", "-q", "-b", "mine", "HEAD~1"]).await;
        }
        "fetched" => {
            let commit = git(dir, &["commit-tree", "-m", "fetched", "HEAD^{tree}"]).await.stdout;
            fs::write(own.join("FETCH_HEAD"), format!("{}\t\tbranch 'x' of elsewhere\n", commit.trim())).unwrap();
        }
        "stashed" => {
            write("a.txt");
            run(dir, &["stash", "push", "-q", "-m", "later"]).await;
        }
        "half done" => fs::write(own.join("MERGE_HEAD"), git(dir, &["rev-parse", "HEAD"]).await.stdout).unwrap(),
        "ref of its own" => {
            let commit = git(dir, &["commit-tree", "-m", "loose", "HEAD^{tree}"]).await.stdout;
            run(dir, &["update-ref", "WORK_HEAD", commit.trim()]).await;
        }
        "locked" => run(ws, &["worktree", "lock", &dir.to_string_lossy()]).await,
        "skipped" | "unchanged" => {
            write("a.txt");
            let how = if case == "skipped" { "--skip-worktree" } else { "--assume-unchanged" };
            run(dir, &["update-index", how, "a.txt"]).await;
        }
        "no history" => {
            fs::remove_dir_all(own.join("logs")).unwrap();
            run(dir, &["checkout", "-q", "--detach"]).await;
            fs::remove_dir_all(own.join("logs")).unwrap();
        }
        "broken index" => fs::write(own.join("index"), "x").unwrap(),
        "no repository" => fs::write(dir.join(".git"), "gitdir: /nowhere/.git/worktrees/x\n").unwrap(),
        "repository of its own" => {
            fs::remove_file(dir.join(".git")).unwrap();
            run(dir, &["init", "-q"]).await;
        }
        "no git" => fs::remove_file(dir.join(".git")).unwrap(),
        _ => panic!("{case}"),
    }
    match case {
        "changed" | "deleted" | "untracked" | "ignored" | "staged" | "nested" => ("lost", FILES),
        "reset away" | "detached" | "fetched" => ("lost", LOOSE),
        "committed" | "own branch" => ("stays", UNMERGED),
        "stashed" => ("stays", "git stash 列表里有 1 条"),
        "half done" => ("lost", "有做到一半的合并"),
        "ref of its own" => ("lost", "它的登记里有不认识的东西：WORK_HEAD"),
        "locked" => ("unclear", "git worktree lock"),
        "skipped" | "unchanged" => ("lost", "有让 git 不要检查的文件：a.txt"),
        "no history" => ("unclear", "没有留下这个工作树的历史记录"),
        "repository of its own" => ("unclear", "不是程序建的那种工作树"),
        "no git" => ("lost", "它不是 git 工作树，但里面有文件：a.txt"),
        _ => ("unclear", UNKNOWN),
    }
}

#[tokio::test]
async fn whatever_only_the_folder_has_is_told_and_nothing_is_changed() {
    let place = Place::new("wl-any").await;
    fs::write(place.ws.join(".git/info/exclude"), "*.log\n").unwrap();
    // Before the stash: that one is told of in every work tree of the project.
    let cases = [
        "changed",
        "deleted",
        "untracked",
        "ignored",
        "staged",
        "nested",
        "committed",
        "reset away",
        "detached",
        "own branch",
        "fetched",
        "half done",
        "ref of its own",
        "locked",
        "skipped",
        "unchanged",
        "no history",
        "broken index",
        "no repository",
        "repository of its own",
        "no git",
        "untouched",
        "stashed",
    ];
    for (i, case) in cases.iter().enumerate() {
        let dir = place.dir(&format!("t{i}")).await;
        if *case == "untouched" {
            // None of the others speaks for this one.
            let report = place.look(&dir).await;
            assert!(report.nothing() && report.stays.is_empty() && report.seen.is_some(), "{report:?}");
            continue;
        }
        let (kind, why) = leave(case, &place.ws, &dir).await;
        let before = (contents(&dir), contents(&place.ws.join(".git/worktrees")));
        let report = place.look(&dir).await;
        let told = match kind {
            "lost" => &report.lost,
            "stays" => &report.stays,
            _ => &report.unclear,
        };
        assert!(told.iter().any(|said| said.contains(why)), "{case}: {report:?}");
        assert_eq!(report.nothing(), kind == "stays", "{case}: {report:?}");
        assert!((contents(&dir), contents(&place.ws.join(".git/worktrees"))) == before, "{case}");
    }
}

#[tokio::test]
async fn what_the_repository_cannot_tell_is_no_nothing() {
    let place = Place::new("wl-repo").await;
    let dir = place.dir("t1").await;
    let git_dir = place.ws.join(".git");

    // Git only warns about a stash that was cut off, leaves it out and ends well.
    let broken = git_dir.join("refs/stash");
    fs::write(&broken, "").unwrap();
    let report = place.look(&dir).await;
    assert!(report.unclear.iter().any(|why| why.contains("for-each-ref") && why.contains("broken ref")), "{report:?}");
    fs::remove_file(broken).unwrap();

    // A candidate branch that was.
    fs::create_dir_all(git_dir.join("refs/heads/agentoffice")).unwrap();
    let broken = git_dir.join("refs/heads/agentoffice/run-broken");
    fs::write(&broken, "").unwrap();
    let report = place.look(&dir).await;
    assert!(report.unclear.iter().any(|why| why.contains("git 答不出")), "{report:?}");
    fs::remove_file(broken).unwrap();

    run(&place.ws, &["checkout", "-q", "--detach"]).await;
    let report = place.look(&dir).await;
    assert!(report.unclear.iter().any(|why| why.contains("没有停在分支上")), "{report:?}");
    run(&place.ws, &["checkout", "-q", "main"]).await;
    assert!(place.look(&dir).await.nothing());
}

#[tokio::test]
async fn work_that_was_taken_over_is_not_told_as_unmerged() {
    let place = Place::new("wl-over").await;
    // Into the candidate of its run, as `stage` does it.
    let dir = place.dir("t1").await;
    commit(&dir, "one.txt").await;
    assert!(place.look(&dir).await.stays[0].contains(UNMERGED));
    run(&place.ws, &["branch", "agentoffice/run-abc", "agentoffice/t1"]).await;
    assert_eq!(place.look(&dir).await.stays, Vec::<String>::new());
    // Into the branch the user is on.
    let dir = place.dir("t2").await;
    commit(&dir, "two.txt").await;
    run(&place.ws, &["merge", "-q", "agentoffice/t2"]).await;
    assert_eq!(place.look(&dir).await.stays, Vec::<String>::new());
    // A member whose own branch is called like a candidate says nothing for itself, nor does another member's.
    let dir = place.dir("run-x").await;
    commit(&dir, "three.txt").await;
    let other = place.dir("t3").await;
    run(&other, &["merge", "-q", "agentoffice/run-x"]).await;
    let report = place.look(&dir).await;
    assert!(report.nothing() && report.stays[0].contains(UNMERGED), "{report:?}");
}

/// The four ways in which the commits of a member in a submodule went unseen: git has them in the registration only.
#[tokio::test]
async fn commits_in_a_submodule_are_told_wherever_the_submodule_went() {
    let place = Place::new("wl-sub").await;
    let lib = repo("wl-sub-lib").await;
    run(&place.ws, &["submodule", "--quiet", "add", &lib.to_string_lossy().replace('\\', "/"), "vendor/lib"]).await;
    run(&place.ws, &["commit", "-q", "-m", "sub"]).await;
    for case in ["left out", "delivered", "removed", "no folder"] {
        let dir = place.dir(&case.replace(' ', "-")).await;
        let sub = dir.join("vendor/lib");
        run(&dir, &["submodule", "--quiet", "update", "--init"]).await;
        for (key, value) in [("user.email", "test@example.invalid"), ("user.name", "Test")] {
            run(&sub, &["config", key, value]).await;
        }
        commit(&sub, &format!("{}.c", case.replace(' ', "-"))).await;
        let work = git(&sub, &["rev-parse", "HEAD"]).await.stdout.trim()[..12].to_string();
        match case {
            "left out" => run(&dir, &["submodule", "--quiet", "deinit", "-f", "vendor/lib"]).await,
            "delivered" => {
                run(&dir, &["commit", "-q", "-a", "-m", "new lib"]).await;
                run(&place.ws, &["branch", "agentoffice/run-sub", "agentoffice/delivered"]).await;
                run(&dir, &["submodule", "--quiet", "deinit", "-f", "vendor/lib"]).await;
            }
            "removed" => {
                run(&dir, &["rm", "-q", "-f", "vendor/lib"]).await;
                run(&dir, &["commit", "-q", "-m", "no lib"]).await;
                run(&place.ws, &["branch", "agentoffice/run-rm", "agentoffice/removed"]).await;
            }
            _ => {
                // Stashed there as well.
                fs::write(sub.join("a.txt"), "work\n").unwrap();
                run(&sub, &["stash", "-q"]).await;
                fs::remove_dir_all(&dir).unwrap();
            }
        }
        let report = place.look(&dir).await;
        let told = report.lost.iter().find(|said| said.contains("子模块的 git 仓库在它的登记里"));
        assert!(told.is_some_and(|said| said.contains("vendor/lib") && said.contains(&work)), "{case} {work}: {report:?}");
    }
    // One that was never fetched has nothing there.
    let dir = place.dir("untouched").await;
    assert!(place.look(&dir).await.nothing());
}

#[tokio::test]
async fn a_folder_that_is_gone_is_looked_for_in_its_project() {
    let place = Place::new("wl-forget").await;
    let mut dirs = Vec::new();
    for thread in ["detached", "added", "branch", "nothing"] {
        dirs.push(place.dir(thread).await);
    }
    run(&dirs[0], &["checkout", "-q", "--detach"]).await;
    commit(&dirs[0], "late.txt").await;
    fs::write(dirs[1].join("added.txt"), "work\n").unwrap();
    run(&dirs[1], &["add", "added.txt"]).await;
    commit(&dirs[2], "committed.txt").await;
    for dir in &dirs {
        fs::remove_dir_all(dir).unwrap();
    }
    assert!(place.look(&dirs[0]).await.lost[0].contains(LOOSE));
    assert!(place.look(&dirs[1]).await.lost[0].contains("added.txt"));
    assert!(place.look(&dirs[2]).await.stays[0].contains(UNMERGED));
    let nothing = place.look(&dirs[3]).await;
    assert!(nothing.nothing() && nothing.stays.is_empty(), "{nothing:?}");
    // Its branch is there still when git was told to forget the folder.
    run(&place.ws, &["worktree", "prune"]).await;
    assert!(place.look(&dirs[2]).await.stays[0].contains(UNMERGED));

    // The project is not there, or not known: that is not nothing.
    let away = Item { path: dirs[0].clone(), repository: Some(place.ws.join("not-plugged-in")), registration: None };
    let report = look(&away).await;
    assert!(!report.nothing() && report.unclear[0].contains("项目现在也够不着"), "{report:?}");
    let report = look(&Item { repository: None, ..away }).await;
    assert!(!report.nothing() && report.unclear[0].contains("不知道它属于哪个项目"), "{report:?}");
}

#[tokio::test]
async fn a_folder_that_a_stop_left_under_another_name_is_not_gone() {
    let place = Place::new("wl-aside").await;
    let dir = place.dir("t1").await;
    for name in ["t1.af-probe-4321-0", "t1.deleting", "t1.deleting.af-probe-4321-7"] {
        let aside = dir.with_file_name(name);
        fs::rename(&dir, &aside).unwrap();
        assert_eq!(whereabouts(&dir), Whereabouts::As(aside.clone()));
        let report = place.look(&dir).await;
        assert!(!report.nothing() && report.unclear[0].contains(&format!("现在叫 {name}")), "{report:?}");
        // And there it is looked through like any other.
        assert!(place.look(&aside).await.nothing(), "{name}");
        fs::rename(&aside, &dir).unwrap();
    }
    assert_eq!(whereabouts(&dir), Whereabouts::Here);
    assert_eq!(whereabouts(&dir.with_file_name("t2")), Whereabouts::Gone);
    assert_eq!(plain_name("t1.af-probe-x"), "t1.af-probe-x", "no name of ours");
    assert_eq!(plain_name(".deleting"), ".deleting");
}

#[tokio::test]
async fn what_cannot_be_looked_at_is_not_taken_for_missing() {
    let place = Place::new("wl-link").await;
    let outside = test_dir("wl-link-outside");
    let link = place.data.join("link");
    dir_link(&link, &outside);
    let report = place.look(&link).await;
    assert!(report.unclear[0].contains("不是普通的文件夹"), "{report:?}");
    // One without `.git` in which there is nothing but a link: that is something.
    let dir = place.data.join("plain");
    fs::create_dir_all(dir.join("deep")).unwrap();
    assert!(place.look(&dir).await.nothing(), "folders alone are no work");
    dir_link(&dir.join("deep/link"), &outside);
    assert!(place.look(&dir).await.lost[0].contains("deep/link"));
    // A name the system does not take: neither there nor missing.
    let odd = place.data.join("a\0b");
    assert!(is_there(&odd).is_err() && matches!(whereabouts(&odd), Whereabouts::Unknown(_)));
    assert!(!look(&Item { path: odd, repository: Some(place.ws.to_path_buf()), registration: None }).await.nothing());
}

#[test]
fn an_answer_that_takes_too_long_is_told_as_such() {
    let stopped = || Git { ok: false, ended: Ended::Stopped, code: None, stdout: String::new(), stderr: String::new() };
    let late = answer("status", stopped(), Instant::now(), Duration::ZERO).unwrap_err();
    assert!(late.contains("status：超时，0 秒里没有答完"), "{late}");
    let failed = answer("status", stopped(), Instant::now(), LIMIT).unwrap_err();
    assert!(failed.contains("status：没有说明"), "{failed}");
}

/// Folders are told apart by what they are; what has no such mark, by one look at the names.
#[test]
fn two_names_are_two_only_when_both_are_there() {
    let dir = test_dir("wl-beside");
    let (plain, aside, link) = (dir.join("m1"), dir.join("m1.deleting"), dir.join("m1.af-probe-4321-0"));
    assert_eq!(beside(&plain, &aside), Ok(Beside::Gone));
    fs::create_dir(&aside).unwrap();
    assert_eq!(beside(&plain, &aside), Ok(Beside::One));
    assert_eq!(beside(&aside, &aside), Ok(Beside::One));
    assert_eq!(beside(&aside, &plain), Ok(Beside::Gone));
    fs::create_dir(&plain).unwrap();
    assert_eq!(beside(&plain, &aside), Ok(Beside::Two));
    dir_link(&link, &plain);
    assert_eq!((beside(&plain, &link), beside(&link, &plain)), (Ok(Beside::Two), Ok(Beside::Two)), "not what it leads to");
    fs::remove_dir(&plain).unwrap();
    fs::write(&plain, "x").unwrap();
    assert_eq!((beside(&plain, &aside), beside(&aside, &plain)), (Ok(Beside::Two), Ok(Beside::Two)));
    fs::remove_dir(&aside).unwrap();
    assert_eq!((beside(&plain, &aside), beside(&aside, &plain)), (Ok(Beside::Gone), Ok(Beside::One)));
}
