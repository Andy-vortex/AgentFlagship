//! What a start does with the folders of members: real repositories, real folders, a real database.

use std::collections::BTreeMap;

use serde_json::Value;

use super::super::tests::{db, repo};
use super::*;
use crate::repo as store;
use crate::server::Shared;
use crate::util::{TestDir, test_dir};
use crate::worktree::{Context, git};
use crate::worktree_quarantine::{self as quarantine, Kind, Quarantine, tests::test_state};

/// What `main` does with the work trees at a start, on the database as it is in `data`; the lines it logged about them.
async fn start(data: &Path, ws: &Path) -> Vec<Value> {
    let state: Shared = test_state(data);
    let workspace = ws.to_string_lossy().into_owned();
    state.db.call(move |conn| store::ensure_default_session(conn, &workspace, "claude")).await.unwrap();
    clean_up(&state, data).await
}

async fn clean_up(state: &Shared, data: &Path) -> Vec<Value> {
    crate::logging::taken_for_test();
    quarantine::clean_up_on_start(state, Worktrees::new(data)).await.unwrap();
    state.db.close();
    crate::logging::taken_for_test().into_iter().filter(|line| line["component"] == "WORKTREE").collect()
}

fn told(lines: &[Value], dir: &Path) -> String {
    let path = dir.to_string_lossy();
    let line = lines.iter().find(|line| line["fields"]["path"] == *path && line["fields"]["why"].is_string());
    line.map(|line| line["fields"]["why"].as_str().unwrap().to_string()).unwrap_or_else(|| format!("nothing: {lines:?}"))
}

fn lose_the_database(data: &Path) {
    for file in fs::read_dir(data).unwrap().flatten() {
        if file.file_name().to_string_lossy().starts_with("history.db") {
            fs::remove_file(file.path()).unwrap();
        }
    }
}

/// Every file below `dir` with its bytes, and every folder.
pub(in crate::worktree) fn contents(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let (mut all, mut open) = (BTreeMap::new(), vec![dir.to_path_buf()]);
    while let Some(next) = open.pop() {
        for entry in fs::read_dir(&next).unwrap().flatten() {
            let folder = entry.file_type().unwrap().is_dir();
            all.insert(entry.path(), (!folder).then(|| fs::read(entry.path()).unwrap()));
            if folder {
                open.push(entry.path());
            }
        }
    }
    all
}

pub(in crate::worktree) async fn run(dir: &Path, args: &[&str]) {
    let done = git(dir, args).await;
    assert!(done.ok, "git {args:?}: {}", done.stderr);
}

pub(in crate::worktree) async fn commit(dir: &Path, file: &str) {
    fs::write(dir.join(file), "work\n").unwrap();
    run(dir, &["add", "-A"]).await;
    run(dir, &["commit", "-q", "-m", file]).await;
}

pub(in crate::worktree) struct Place {
    pub ws: TestDir,
    _data: TestDir,
    pub trees: Worktrees,
    pub db: (crate::db::Db, TestDir),
}

impl Place {
    pub async fn new(label: &str) -> Place {
        let data = test_dir(&format!("{label}-data"));
        let trees = Worktrees::with_quarantine(&data, Quarantine::memory());
        Place { ws: repo(label).await, trees, _data: data, db: db(&format!("{label}-db")) }
    }

    pub async fn member(&self, session: &str, thread: &str) -> Context {
        self.trees.prepare(&self.db.0, &self.ws, session, thread, Some("HEAD")).await.unwrap()
    }

    pub async fn branch(&self, name: &str) -> bool {
        git(&self.ws, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).await.ok
    }
}

#[tokio::test]
async fn a_result_outlives_the_database() {
    let (ws, data) = (repo("wl-lost").await, test_dir("wl-lost-data"));
    let state = test_state(&data);
    let workspace = ws.to_string_lossy().into_owned();
    let session = state.db.call(move |conn| store::ensure_default_session(conn, &workspace, "claude")).await.unwrap();
    let session = session["id"].as_str().unwrap().to_string();
    let trees = Worktrees::new(&data);
    let files = trees.prepare(&state.db, &ws, &session, "t1", Some("HEAD")).await.unwrap().execution_path;
    let commits = trees.prepare(&state.db, &ws, &session, "t2", Some("HEAD")).await.unwrap().execution_path;
    state.db.close();
    fs::write(files.join("a.txt"), "hours of work\n").unwrap();
    fs::write(files.join("new.txt"), "more of it\n").unwrap();
    commit(&commits, "committed.txt").await;
    let before = contents(trees.base());

    assert_eq!(start(&data, &ws).await, Vec::<Value>::new(), "a known session is left alone");
    assert_eq!(contents(trees.base()), before);

    lose_the_database(&data);
    let lines = start(&data, &ws).await;
    assert_eq!(contents(trees.base()), before, "nothing is lost with the database");
    for dir in [&files, &commits] {
        assert!(told(&lines, dir).contains("数据库可能丢了或换过"), "{}", told(&lines, dir));
    }

    // By the next start the new database knows a session with a work tree of its own: the folders are asked.
    let state = test_state(&data);
    let known = state.db.call(|conn| store::list_sessions(conn)).await.unwrap()[0]["id"].as_str().unwrap().to_string();
    trees.prepare(&state.db, &ws, &known, "t3", Some("HEAD")).await.unwrap();
    let before = contents(trees.base());
    let lines = clean_up(&state, &data).await;
    assert_eq!(contents(trees.base()), before, "nor later");
    assert!(told(&lines, &files).contains("有改过但没提交，或者没有记录过的文件：a.txt、new.txt"), "{}", told(&lines, &files));
    assert!(told(&lines, &commits).contains("有提交还没有合入："), "{}", told(&lines, &commits));
}

#[tokio::test]
async fn a_list_that_cannot_be_believed_takes_nothing_away() {
    let place = Place::new("wl-list").await;
    let dir = place.member("gone", "t1").await.execution_path;
    for (list, why) in [(None, "读不到对话列表"), (Some(vec![]), "丢了或换过"), (Some(vec!["new".to_string()]), "丢了或换过")]
    {
        let done = place.trees.prune(place.trees.entries(), list.as_deref()).await;
        assert!(dir.join("a.txt").exists(), "{list:?}");
        assert_eq!(done.removed, 0);
        assert_eq!(done.kept.iter().map(|k| &k.path).collect::<Vec<_>>(), [&dir]);
        assert!(done.kept[0].why.contains(why), "{:?}", done.kept);
    }
    // One that knows somebody here is believed, and an untouched folder goes, with its registration.
    let known = place.member("known", "t2").await.execution_path;
    let done = place.trees.prune(place.trees.entries(), Some(&["known".to_string()])).await;
    assert_eq!((done.removed, done.kept), (1, vec![]));
    assert!(!place.trees.base().join("gone").exists() && known.join("a.txt").exists());
    let registered = git(&place.ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(!registered.contains("/t1") && registered.contains("/t2"), "{registered}");
}

#[tokio::test]
async fn a_start_that_cannot_read_the_sessions_takes_nothing_away() {
    let (ws, data) = (repo("wl-unread").await, test_dir("wl-unread-data"));
    let state = test_state(&data);
    let dir = Worktrees::new(&data).prepare(&state.db, &ws, "gone", "t1", Some("HEAD")).await.unwrap().execution_path;
    state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE sessions RENAME TO elsewhere")?)).await.unwrap();
    let lines = clean_up(&state, &data).await;
    assert!(dir.join("a.txt").exists());
    assert!(told(&lines, &dir).contains("读不到对话列表"), "{lines:?}");
    assert!(lines.iter().any(|line| line["message"] == "没有清理成员的旧工作树：读不到对话列表"), "{lines:?}");
}

/// Leaves something in the work tree `dir` of `ws` that nothing else has, and says what is told about it.
pub(in crate::worktree) async fn leave(case: &str, ws: &Path, dir: &Path) -> &'static str {
    const FILES: &str = "有改过但没提交，或者没有记录过的文件：";
    const COMMITS: &str = "有提交还没有合入：";
    const UNKNOWN: &str = "git 答不出里面有没有别处没有的成果";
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
            commit(dir, "new.txt").await;
            run(dir, &["reset", "-q", "--hard", "HEAD~1"]).await;
        }
        "detached" => {
            run(dir, &["checkout", "-q", "--detach"]).await;
            commit(dir, "new.txt").await;
            run(dir, &["checkout", "-q", "-"]).await;
        }
        "own branch" => {
            commit(dir, "new.txt").await;
            run(dir, &["checkout", "-q", "-b", "mine", "HEAD~1"]).await;
        }
        "stashed" => {
            write("a.txt");
            run(dir, &["stash", "push", "-q", "-m", "later"]).await;
        }
        "half done" => fs::write(own.join("MERGE_HEAD"), git(dir, &["rev-parse", "HEAD"]).await.stdout).unwrap(),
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
        "changed" | "deleted" | "untracked" | "ignored" | "staged" | "nested" => FILES,
        "committed" | "reset away" | "detached" | "own branch" => COMMITS,
        "stashed" => "有用 git stash 存起来的改动",
        "half done" => "有做到一半的合并",
        "locked" => "git worktree lock",
        "skipped" | "unchanged" => "有让 git 不要检查的文件：a.txt",
        "no history" => "没有留下这个工作树的历史记录",
        "repository of its own" => "不是程序建的那种工作树",
        "no git" => "它不是 git 工作树，但里面有文件：a.txt",
        _ => UNKNOWN,
    }
}

#[tokio::test]
async fn a_folder_with_anything_only_it_has_is_never_taken_away() {
    let place = Place::new("wl-any").await;
    fs::write(place.ws.join(".git/info/exclude"), "*.log\n").unwrap();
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
        "stashed",
        "half done",
        "locked",
        "skipped",
        "unchanged",
        "no history",
        "broken index",
        "no repository",
        "repository of its own",
        "no git",
    ];
    for (i, case) in cases.iter().enumerate() {
        let dir = place.member("s1", &format!("t{i}")).await.execution_path;
        let why = leave(case, &place.ws, &dir).await;
        let before = contents(&dir);
        let kept = take_away(&dir).await.expect_err(case);
        assert!(kept.contains(why), "{case}: {kept}");
        assert_eq!(contents(&dir), before, "{case}");
    }
    // None of them speaks for another one.
    let dir = place.member("s1", "untouched").await.execution_path;
    assert_eq!(take_away(&dir).await, Ok(()));
    assert!(!dir.exists());
}

#[tokio::test]
async fn what_the_repository_cannot_tell_keeps_the_folder() {
    let place = Place::new("wl-repo").await;
    let dir = place.member("s1", "t1").await.execution_path;
    let git_dir = place.ws.join(".git");

    // Git only warns about a stash that was cut off, leaves it out and ends well.
    let broken = git_dir.join("refs/stash");
    fs::write(&broken, "").unwrap();
    let kept = take_away(&dir).await.unwrap_err();
    assert!(kept.contains("for-each-ref") && kept.contains("broken ref"), "{kept}");
    fs::remove_file(broken).unwrap();

    // A candidate branch that was.
    fs::create_dir_all(git_dir.join("refs/heads/agentoffice")).unwrap();
    let broken = git_dir.join("refs/heads/agentoffice/run-broken");
    fs::write(&broken, "").unwrap();
    let kept = take_away(&dir).await.unwrap_err();
    assert!(kept.contains("git 答不出"), "{kept}");
    fs::remove_file(broken).unwrap();

    run(&place.ws, &["checkout", "-q", "--detach"]).await;
    let kept = take_away(&dir).await.unwrap_err();
    assert!(kept.contains("git 答不出"), "{kept}");
    run(&place.ws, &["checkout", "-q", "main"]).await;

    // A stash made on no branch may be from here.
    fs::write(dir.join("a.txt"), "work\n").unwrap();
    run(&dir, &["checkout", "-q", "--detach"]).await;
    run(&dir, &["stash", "-q"]).await;
    let kept = take_away(&dir).await.unwrap_err();
    assert!(kept.contains("git stash"), "{kept}");
    run(&dir, &["stash", "drop", "-q"]).await;

    // One of the user's own is none of the member's.
    fs::write(place.ws.join("a.txt"), "mine\n").unwrap();
    run(&place.ws, &["stash", "-q"]).await;
    assert_eq!(take_away(&dir).await, Ok(()));
    assert!(!dir.exists());
    assert!(!git(&place.ws, &["stash", "list"]).await.stdout.is_empty(), "and is still there");
}

#[tokio::test]
async fn work_that_was_taken_over_does_not_keep_the_folder() {
    let place = Place::new("wl-over").await;
    // Into the candidate of its run, as `stage` does it.
    let dir = place.member("s1", "t1").await.execution_path;
    commit(&dir, "one.txt").await;
    run(&place.ws, &["branch", "agentoffice/run-abc", "agentoffice/t1"]).await;
    assert_eq!(take_away(&dir).await, Ok(()));
    // Into the branch the user is on.
    let dir = place.member("s1", "t2").await.execution_path;
    commit(&dir, "two.txt").await;
    run(&place.ws, &["merge", "-q", "agentoffice/t2"]).await;
    assert_eq!(take_away(&dir).await, Ok(()));
    // A member whose own branch is called like a candidate says nothing for itself.
    let dir = place.member("s1", "run-x").await.execution_path;
    commit(&dir, "three.txt").await;
    let kept = take_away(&dir).await.unwrap_err();
    assert!(kept.contains("有提交还没有合入："), "{kept}");
}

#[tokio::test]
async fn what_comes_in_after_the_first_look_is_seen() {
    let place = Place::new("wl-late").await;
    let dir = place.member("s1", "t1").await.execution_path;
    // Somebody who had a file open there.
    meanwhile::set(|dir, going| {
        assert!(!dir.exists(), "nobody finds it by its name");
        fs::write(going.join("late.txt"), "work\n").unwrap();
    });
    let kept = take_away(&dir).await.unwrap_err();
    assert!(kept.contains("late.txt"), "{kept}");
    assert_eq!(fs::read_to_string(dir.join("late.txt")).unwrap(), "work\n", "under its own name again");
    fs::remove_file(dir.join("late.txt")).unwrap();

    // Somebody who made the folder anew: neither of the two goes.
    meanwhile::set(|dir, going| {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("anew.txt"), "work\n").unwrap();
        fs::write(going.join("late.txt"), "work\n").unwrap();
    });
    let kept = take_away(&dir).await.unwrap_err();
    assert!(kept.contains("late.txt") && kept.contains("它现在叫 t1.deleting"), "{kept}");
    let going = dir.with_file_name("t1.deleting");
    assert!(dir.join("anew.txt").exists() && going.join("late.txt").exists());

    // The other name proves nothing: it is looked through, and goes only when there is nothing in it.
    assert!(take_away(&going).await.unwrap_err().contains("late.txt"));
    fs::remove_file(going.join("late.txt")).unwrap();
    assert_eq!(take_away(&going).await, Ok(()));
    assert!(!going.exists() && dir.join("anew.txt").exists());
}

#[tokio::test]
async fn a_folder_that_leads_elsewhere_is_left_alone() {
    let (data, outside) = (test_dir("wl-link"), test_dir("wl-link-outside"));
    fs::create_dir(outside.join("empty")).unwrap();
    let trees = Worktrees::with_quarantine(&data, Quarantine::memory());
    fs::create_dir_all(trees.base().join("gone/t1")).unwrap();
    crate::util::dir_link(&trees.base().join("gone/t2"), &outside);
    crate::util::dir_link(&trees.base().join("gone/t1/link"), &outside);
    fs::write(trees.base().join("gone/note.txt"), "x").unwrap();
    let done = trees.prune(trees.entries(), Some(&[])).await;
    assert_eq!((done.removed, done.kept.len()), (0, 3), "{done:?}");
    assert!(outside.join("empty").is_dir());
    assert!(trees.base().join("gone/note.txt").exists());
}

#[tokio::test]
async fn a_quarantined_folder_with_a_result_stays() {
    let place = Place::new("wl-quarantine").await;
    let mut dirs = Vec::new();
    for thread in ["files", "commits", "gone", "nothing"] {
        let member = place.member("s1", thread).await;
        let target = Target {
            path: member.execution_path.clone(),
            workspace_path: place.ws.to_path_buf(),
            branch_name: member.branch_name,
            thread_id: Some(thread.into()),
        };
        // As a member that was still at work when the program was closed.
        assert!(place.trees.quarantine(&target, Kind::Shutdown, "关机时退出仍未确认", &[]).await);
        dirs.push(member.execution_path);
    }
    fs::write(dirs[0].join("new.txt"), "work\n").unwrap();
    commit(&dirs[1], "new.txt").await;
    // Another file: two commits that are alike in everything are one commit.
    commit(&dirs[2], "other.txt").await;
    fs::remove_dir_all(&dirs[2]).unwrap();

    crate::logging::taken_for_test();
    let done = place.trees.reclaim_quarantined().await;
    let lines = crate::logging::taken_for_test();
    assert_eq!((done.reclaimed.len(), done.kept.len()), (1, 3), "{done:?}");
    assert_eq!(fs::read_to_string(dirs[0].join("new.txt")).unwrap(), "work\n");
    assert!(dirs[1].join("new.txt").exists() && !dirs[3].exists());
    for (thread, left) in [("files", true), ("commits", true), ("gone", true), ("nothing", false)] {
        assert_eq!(place.branch(&format!("agentoffice/{thread}")).await, left, "{thread}");
    }
    assert!(told(&lines, &dirs[0]).contains("new.txt"), "{lines:?}");
    assert!(told(&lines, &dirs[1]).contains("有提交还没有合入"), "{lines:?}");
    assert!(told(&lines, &dirs[2]).contains("分支 agentoffice/gone 上有提交还没有合入"), "{lines:?}");

    // Still listed, so nobody uses the folder again; and it goes once its work was taken over.
    assert!(place.trees.is_quarantined(&dirs[1]).await);
    run(&place.ws, &["merge", "-q", "agentoffice/commits"]).await;
    let done = place.trees.reclaim_quarantined().await;
    assert_eq!((done.reclaimed.len(), done.kept.len()), (1, 2), "{done:?}");
    assert!(!dirs[1].exists() && !place.branch("agentoffice/commits").await);
}
