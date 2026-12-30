use super::*;
use crate::routes::confirmed::Confirmed;
use crate::util::seed::Seed;
use crate::util::{NoEntry, test_dir};
use serde_json::json;
use std::time::SystemTime;

pub(super) async fn repo(label: &str) -> crate::util::TestDir {
    static SEED: Seed = Seed::new();
    let dir = test_dir(label);
    let make = async |dir: &Path| {
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "Test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            scene(dir, &args).await;
        }
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        scene(dir, &["add", "a.txt"]).await;
        scene(dir, &["commit", "-q", "-m", "first"]).await;
    };
    SEED.copy_to(&dir, make).await;
    dir
}

/// A git command that only sets the scene.
async fn scene(dir: &Path, args: &[&str]) {
    let done = git(dir, args).await;
    assert!(done.ok, "git {args:?}: {}\n{}", done.stderr, process::git::tests::how_it_ended());
}

/// The database thread and the folder it lives in (removed when the test ends).
pub(super) fn db(label: &str) -> (crate::db::Db, crate::util::TestDir) {
    let dir = test_dir(label);
    (crate::db::Db::start(crate::db::open_database(&dir).unwrap().conn), dir)
}

#[test]
fn ids_and_setup_commands_are_checked() {
    assert!(valid_id("t-1_A"));
    for bad in ["", "..", "a/b", "a\\b", "a b", "ü"] {
        assert!(!valid_id(bad), "{bad}");
    }
    assert_eq!(setup_argv("npm ci --prefer-offline").unwrap(), ["npm", "ci", "--prefer-offline"]);
    assert_eq!(setup_argv("node \"a b.js\"").unwrap(), ["node", "a b.js"]);
    for shell in ["a && b", "a | b", "a > f", "echo $HOME", "a; b", "`x`", "rm *"] {
        assert!(setup_argv(shell).is_err(), "{shell}");
    }
    let config = json!({ "worktree": { "setupCommands": [" a ", "", "b", "c"] } });
    assert_eq!(
        setup_commands(&config).iter().map(|c| (c.name.as_str(), c.command.as_str())).collect::<Vec<_>>(),
        [("setup 1", "a"), ("setup 3", "b")]
    );
}

#[test]
fn shared_folders_never_leave_the_workspace() {
    let ws = test_dir("wt-shared");
    for d in ["node_modules", "packages/x/node_modules", ".git/hooks", "custom"] {
        std::fs::create_dir_all(ws.join(d)).unwrap();
    }
    let found = shared_dir_candidates(&ws, &json!(["custom", "../outside", "/abs", ".git", ".git/hooks", "missing"]));
    assert_eq!(found, ["node_modules", "packages/x/node_modules", "custom"]);
}

#[tokio::test]
async fn a_thread_gets_its_own_branch_and_folder_and_cleanup_removes_both() {
    let ws = repo("wt-repo").await;
    let data_dir = test_dir("wt-data");
    let worktrees = Worktrees::new(&data_dir);
    let (db, _db_dir) = db("wt-db1");
    std::fs::create_dir_all(ws.join("node_modules")).unwrap();
    let context = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert!(context.is_git_worktree);
    assert_eq!(context.execution_path, worktrees.base().join("s1").join("t1"));
    assert_eq!(context.branch_name.as_deref(), Some("agentoffice/t1"));
    assert!(context.execution_path.join("a.txt").exists());
    // Without the right to make such a link, which is up to the computer, the folder is not shared.
    let may_link = symlink_dir(&ws, &data_dir.join("probe")).is_ok();
    assert_eq!(context.shared_links, if may_link { vec!["node_modules"] } else { vec![] });
    assert_eq!(worktrees.list("s1"), std::slice::from_ref(&context.execution_path));
    // The shared link is excluded, so the work tree looks clean to git.
    assert_eq!(git(&context.execution_path, &["status", "--porcelain"]).await.stdout, "");

    worktrees.cleanup(&context).await;
    assert!(!context.execution_path.exists());
    assert!(ws.join("node_modules").is_dir(), "the shared source stays");
    assert!(!git(&ws, &["rev-parse", "--verify", "agentoffice/t1"]).await.ok, "branch removed");
    db.close();
}

/// Nobody said that a folder or a branch from before may go, so the thread gets the next slot that has neither.
#[tokio::test]
async fn a_leftover_is_not_replaced_when_a_thread_prepares_again() {
    let ws = repo("wt-again").await;
    let data_dir = test_dir("wt-again-data");
    let worktrees = Worktrees::new(&data_dir);
    let (db, _db_dir) = db("wt-again-db");
    let first = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    std::fs::write(first.execution_path.join("new.txt"), "work").unwrap();
    assert!(git(&ws, &["branch", "agentoffice/t1-r2"]).await.ok);
    let folder = worktrees.base().join("s1").join("t1-r3");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("new.txt"), "work").unwrap();
    let again = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert_eq!(again.execution_path, worktrees.base().join("s1").join("t1-r4"));
    assert_eq!(again.branch_name.as_deref(), Some("agentoffice/t1-r4"));
    assert!(first.execution_path.join("new.txt").exists() && folder.join("new.txt").exists());
    assert!(branch_exists(&ws, "agentoffice/t1").await && branch_exists(&ws, "agentoffice/t1-r2").await);
    worktrees.cleanup(&again).await;
    assert!(!again.execution_path.exists() && first.execution_path.exists());
    db.close();
}

#[tokio::test]
async fn a_work_tree_git_did_not_make_is_never_the_users_folder_instead() {
    use answers::staged::{self, ENDS, asked_in, stage};
    let ws = repo("wt-not-made").await;
    let data = test_dir("wt-not-made-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wt-not-made-db");
    for (end, ended, ..) in ENDS {
        for base in [None, Some("HEAD")] {
            let _silence = stage(staged::end(end), asked_in(&ws, &["worktree", "add"]));
            let got = worktrees.prepare(&db, &ws, "s1", "t1", base).await;
            let why = got.expect_err("a folder was handed out");
            let silent = matches!(&why, WorktreeError::NoAnswer(no) if no.ended == ended);
            assert!(silent || matches!(why, WorktreeError::Create(_)), "{end}: {why:?}");
        }
    }
    db.close();
}

#[tokio::test]
async fn unsafe_ids_paths_and_bases_are_refused() {
    let ws = repo("wt-repo2").await;
    let data_dir = test_dir("wt-data2");
    let worktrees = Worktrees::new(&data_dir);
    let (db, _db_dir) = db("wt-db2");
    assert_eq!(worktrees.prepare(&db, &ws, "s1", "../x", None).await, Err(WorktreeError::InvalidId));
    assert!(matches!(worktrees.prepare(&db, &ws, "s1", "t1", Some("--output=/tmp/x")).await, Err(WorktreeError::BadBase(_))));
    let based = worktrees.prepare(&db, &ws, "s1", "t2", Some("HEAD")).await.unwrap();
    assert_eq!(based.base_commit.as_deref().map(str::len), Some(40));
    assert_eq!(worktrees.prepare(&db, &ws, "s1", "t2", Some("HEAD")).await, Err(WorktreeError::Exists));

    // A context pointing outside the worktrees folder is never removed.
    let outside = Context { is_git_worktree: true, workspace_path: ws.clone(), execution_path: ws.clone(), ..Context::default() };
    worktrees.cleanup(&outside).await;
    assert!(ws.join("a.txt").exists());
    worktrees.cleanup_session("..", &yes()).await;
    assert!(worktrees.base().exists());
    worktrees.cleanup_session("s1", &yes()).await;
    assert!(!worktrees.base().join("s1").exists());
    db.close();
}

#[tokio::test]
async fn setup_commands_wait_for_approval_of_their_exact_text() {
    let ws = repo("wt-repo3").await;
    std::fs::write(ws.join(".agentoffice.json"), r#"{"worktree":{"setupCommands":["git config --local agentoffice.setup ran"]}}"#).unwrap();
    let data_dir = test_dir("wt-data3");
    let worktrees = Worktrees::new(&data_dir);
    let (db, _db_dir) = db("wt-db3");
    let refused = worktrees.prepare(&db, &ws, "s1", "t1", None).await;
    let Err(WorktreeError::NotApproved { request, refused: false }) = refused else { panic!("{refused:?}") };
    assert!(!worktrees.base().join("s1").join("t1").exists(), "removed again");
    let (id, hash) = (request["id"].as_str().unwrap().to_string(), request["contentHash"].as_str().unwrap().to_string());
    db.call(move |conn| consent::decide(conn, &id, true, &hash)).await.unwrap();
    let context = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert!(context.setup_notes[0].starts_with("setup OK"), "{:?}", context.setup_notes);
    assert_eq!(git(&context.execution_path, &["config", "--get", "agentoffice.setup"]).await.stdout.trim(), "ran");
    worktrees.cleanup(&context).await;
    db.close();
}

#[tokio::test]
async fn a_start_lists_folders_of_sessions_that_are_gone() {
    let data = test_dir("wt-prune");
    let worktrees = Worktrees::new(&data);
    std::fs::create_dir_all(worktrees.base().join("gone").join("t1")).unwrap();
    std::fs::create_dir_all(worktrees.base().join("kept").join("t1")).unwrap();
    std::fs::create_dir_all(worktrees.base().join("empty")).unwrap();
    std::fs::write(worktrees.base().join("stray.txt"), "x").unwrap();
    let listed = after_a_start(&worktrees, &["kept"]).await;
    let listed: Vec<PathBuf> = listed.into_iter().map(|one| one.path).collect();
    assert_eq!(listed, [worktrees.base().join("gone").join("t1"), worktrees.base().join("stray.txt")]);
    for name in ["gone/t1", "kept/t1", "empty", "stray.txt"] {
        assert!(worktrees.base().join(name).exists(), "{name}");
    }
}

/// What a rewrite of `.git/config` by lock and rename would change.
/// Windows keeps the creation time across such a rename and stable Rust has no file index
/// there, so the modification time is what shows it.
fn config_stamp(path: &Path) -> (String, SystemTime, Option<u64>) {
    let meta = std::fs::metadata(path).unwrap();
    #[cfg(unix)]
    let file_id = Some(std::os::unix::fs::MetadataExt::ino(&meta));
    #[cfg(not(unix))]
    let file_id = None;
    (std::fs::read_to_string(path).unwrap(), meta.modified().unwrap(), file_id)
}

#[tokio::test]
async fn branches_are_deleted_without_rewriting_the_git_config() {
    let ws = repo("wt-ref").await;
    let data_dir = test_dir("wt-ref-data");
    let worktrees = Worktrees::new(&data_dir);
    let (db, _db_dir) = db("wt-ref-db");
    let config = ws.join(".git").join("config");
    let before = config_stamp(&config);

    // A missing one is no error.
    let context = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert!(context.is_git_worktree);
    assert!(delete_branch(&ws, "agentoffice/never-existed", None, GIT_TIME_LIMIT).await.ok);
    // Like `branch -D`: a branch a work tree uses stays.
    let used = delete_branch(&ws, "agentoffice/t1", None, GIT_TIME_LIMIT).await;
    assert!(!used.ok && used.stderr.contains("used by a worktree"), "{used:?}");
    assert!(git(&ws, &["rev-parse", "--verify", "refs/heads/agentoffice/t1"]).await.ok);

    worktrees.cleanup(&context).await;
    assert!(!context.execution_path.exists());
    assert!(!git(&ws, &["rev-parse", "--verify", "refs/heads/agentoffice/t1"]).await.ok, "branch removed");
    let after = config_stamp(&config);
    assert_eq!(after, before, ".git/config untouched");
    assert!(!after.0.contains("[branch"), "{}", after.0);

    // With an expected commit, git deletes the branch only while it still points there.
    let sha = git(&ws, &["rev-parse", "HEAD"]).await.stdout.trim().to_string();
    assert!(git(&ws, &["branch", "agentoffice/moved"]).await.ok);
    let other = "0".repeat(39) + "1";
    assert!(!delete_branch(&ws, "agentoffice/moved", Some(&other), GIT_TIME_LIMIT).await.ok);
    assert_eq!(git(&ws, &["rev-parse", "refs/heads/agentoffice/moved"]).await.stdout.trim(), sha);
    assert!(delete_branch(&ws, "agentoffice/moved", Some(&sha), GIT_TIME_LIMIT).await.ok);
    assert!(!git(&ws, &["rev-parse", "--verify", "refs/heads/agentoffice/moved"]).await.ok);
    assert!(!delete_branch(&ws, "agentoffice/moved", Some(&sha), GIT_TIME_LIMIT).await.ok, "gone with an expected commit");
    db.close();
}

// ---------------------------------------------------------------------------------------------
// Quarantine (design 3.4, 7.3 "worktree"; Q1–Q3 at unit level)

use crate::orchestrator::git_run::RunIntegration;
use crate::worktree_quarantine::{Kind, Quarantine, path_key, resolve};

/// A process of the test (not of the kernel) whose current directory is `dir`: what a user's
/// terminal or editor would be. It is ended by its own handle when dropped.
pub(super) struct Outsider(std::process::Child, PathBuf, Option<std::process::ChildStdout>);

impl Outsider {
    pub(super) fn start(dir: &Path) -> Outsider {
        #[cfg(unix)]
        let mut command = {
            let mut c = std::process::Command::new("sleep");
            c.arg("300");
            c
        };
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "300", "127.0.0.1"]);
            // DETACHED_PROCESS: no console and no window at all.
            c.creation_flags(0x0000_0008);
            c
        };
        // On Windows the new process opens its current directory only once it starts running,
        // which may be after `spawn` returns (POSIX changes directory before `exec`, which
        // `spawn` waits for). Probing meanwhile would move the folder away under it, so the test
        // waits for its first output instead: by then it sits in the folder.
        let mut child = command
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .stdout(if cfg!(windows) { std::process::Stdio::piped() } else { std::process::Stdio::null() })
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut output = child.stdout.take();
        if let Some(out) = output.as_mut() {
            let mut first = [0u8; 1];
            assert_eq!(std::io::Read::read(out, &mut first).unwrap(), 1, "the outsider started");
        }
        // The pipe stays open (a full pipe only blocks the outsider, which is what it is for).
        Outsider(child, dir.to_path_buf(), output)
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    #[cfg(unix)]
    fn is_alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }

    fn stop(self) {}
}

impl Drop for Outsider {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        // Windows may release the directory a moment after the process is gone.
        #[cfg(windows)]
        {
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while contain::windows::probe_folder(&self.1).is_ok_and(|u| u.in_use()) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn private(data: &Path) -> Worktrees {
    Worktrees::with_quarantine(data, Quarantine::memory())
}

/// What a start puts on the list, when the database has these sessions.
pub(super) async fn after_a_start(worktrees: &Worktrees, sessions: &[&str]) -> Vec<list::Leftover> {
    let sessions = sessions.iter().map(|id| id.to_string()).collect();
    let scan = worktrees.unused(Some(&sessions), worktrees.quarantined_folders().await);
    let list = worktrees.list_of_leftovers();
    list.change(|all| unused::enter(all, scan.found, Some(&sessions), worktrees)).unwrap();
    list.entries().unwrap()
}

/// The user deletes it, whatever is in it.
async fn give_up(worktrees: &Worktrees, dir: &Path, workspace: &Path) -> Result<(), String> {
    let item = leftovers::Item { path: dir.to_path_buf(), repository: Some(workspace.to_path_buf()), registration: None };
    worktrees.remove(&item, &Confirmed::in_a_test(None)).await.map(drop)
}

fn yes() -> Confirmed {
    Confirmed::in_a_test(None)
}

async fn branch_exists(ws: &Path, branch: &str) -> bool {
    git(ws, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).await.ok
}

#[tokio::test]
async fn a_hidden_character_in_setup_commands_keeps_its_reason() {
    let ws = repo("wt-hidden").await;
    std::fs::write(ws.join(".agentoffice.json"), "{\"worktree\":{\"setupCommands\":[\"npm\u{200b} ci\"]}}").unwrap();
    let data = test_dir("wt-hidden-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wt-hidden-db");
    let refused = worktrees.prepare(&db, &ws, "s1", "t1", None).await;
    let Err(WorktreeError::CommandCheck(reason)) = &refused else { panic!("{refused:?}") };
    // Word for word the refusal of consent.rs (TS `UnsafeWorkspaceCommandsError`).
    let commands = [Command { name: "setup 1".into(), command: "npm\u{200b} ci".into() }];
    assert_eq!(Some(reason.clone()), consent::unsafe_reason(".agentoffice.json", &commands));
    assert_eq!(
        *reason,
        ".agentoffice.json 里的命令“setup 1”含有看不见的字符（\\u200B），显示出来的和实际会执行的可能不一样，所以不会请你确认，也不会执行。请先删掉这些字符。"
    );
    assert_eq!(refused.as_ref().unwrap_err().to_string(), *reason, "the reason is what the user sees");
    assert!(!worktrees.base().join("s1").join("t1").exists(), "removed again");
    assert!(!branch_exists(&ws, "agentoffice/t1").await);
    db.close();
}

#[tokio::test]
async fn cleanup_quarantines_a_folder_in_use_and_rework_moves_to_a_new_slot() {
    // Q1: the first attempt's folder has an outsider; the rework gets `-r2`.
    let ws = repo("wq-q1").await;
    let data = test_dir("wq-q1-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wq-q1-db");
    let first = worktrees.prepare(&db, &ws, "s1", "t1", Some("HEAD")).await.unwrap();
    let inner = first.execution_path.join("sub");
    std::fs::create_dir_all(&inner).unwrap();
    let outsider = Outsider::start(&inner);

    worktrees.cleanup(&first).await;
    assert!(first.execution_path.join("a.txt").exists(), "a folder in use is not removed");
    assert!(branch_exists(&ws, "agentoffice/t1").await, "nor its branch");
    assert!(worktrees.is_quarantined(&first.execution_path).await);
    let entries = worktrees.quarantine_list().list().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(path_key(Path::new(entries[0].path())), path_key(&first.execution_path));
    assert_eq!(entries[0].path(), resolve(&first.execution_path).to_string_lossy(), "stored resolved, without a prefix");
    assert_eq!(path_key(Path::new(entries[0].workspace_path())), path_key(&ws));
    assert_eq!(entries[0].branch_name(), Some("agentoffice/t1"));
    assert_eq!(entries[0].kind(), Some("outsider"));
    assert!(entries[0].reason().contains("清理前发现进程仍停留在工作树内"), "{}", entries[0].reason());
    if cfg!(unix) {
        assert_eq!(entries[0].pids(), [i64::from(outsider.pid())]);
    }
    // Cleaning up again leaves it alone (quarantined, not probed again).
    worktrees.cleanup(&first).await;
    assert!(first.execution_path.join("a.txt").exists());

    let second = worktrees.prepare(&db, &ws, "s1", "t1", Some("HEAD")).await.unwrap();
    assert_eq!(second.execution_path, worktrees.base().join("s1").join("t1-r2"));
    assert_eq!(second.branch_name.as_deref(), Some("agentoffice/t1-r2"));
    assert!(second.execution_path.join("a.txt").exists());
    assert!(first.execution_path.join("a.txt").exists(), "the first attempt's folder stays");
    worktrees.cleanup(&second).await;
    assert!(!second.execution_path.exists(), "an idle folder is cleaned up as before");
    assert!(!branch_exists(&ws, "agentoffice/t1-r2").await);

    // Q2: a start leaves it alone, whether somebody is in it or not; it goes when the user says so and nobody is.
    let stays = async || {
        let listed = after_a_start(&worktrees, &["s1"]).await;
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!((path_key(&listed[0].path), listed[0].state), (path_key(&first.execution_path), list::State::Left));
        assert!(first.execution_path.join("a.txt").exists() && branch_exists(&ws, "agentoffice/t1").await);
        assert!(worktrees.is_quarantined(&first.execution_path).await);
    };
    stays().await;
    assert!(give_up(&worktrees, &first.execution_path, &ws).await.is_err());
    stays().await;
    outsider.stop();
    stays().await;
    give_up(&worktrees, &first.execution_path, &ws).await.unwrap();
    assert!(!first.execution_path.exists());
    assert!(branch_exists(&ws, "agentoffice/t1").await, "no branch goes with a folder");
    assert!(worktrees.quarantine_list().list().await.is_empty());
    let registered = git(&ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(!registered.contains("t1"), "{registered}");
    db.close();
}

#[tokio::test]
async fn a_folder_in_use_is_skipped_when_a_thread_prepares_again() {
    let ws = repo("wq-slot").await;
    let data = test_dir("wq-slot-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wq-slot-db");
    // A leftover `t1` someone sits in, and a quarantined `t1-r2`: the thread gets `t1-r3`.
    let leftover = worktrees.base().join("s1").join("t1");
    std::fs::create_dir_all(&leftover).unwrap();
    let outsider = Outsider::start(&leftover);
    let listed = worktrees.base().join("s1").join("t1-r2");
    let target = crate::worktree_quarantine::Target { path: listed.clone(), workspace_path: ws.to_path_buf(), ..Default::default() };
    assert!(worktrees.quarantine(&target, Kind::Unconfirmed, "退出未确认", &[]).await);
    let context = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert_eq!(context.execution_path, worktrees.base().join("s1").join("t1-r3"));
    assert_eq!(context.branch_name.as_deref(), Some("agentoffice/t1-r3"));
    assert!(leftover.exists(), "the used leftover is not replaced");
    assert!(worktrees.is_quarantined(&leftover).await, "and is quarantined now");
    let reasons: Vec<String> = worktrees.quarantine_list().list().await.iter().map(|e| e.reason().to_string()).collect();
    assert!(reasons.iter().any(|r| r.contains("准备前发现进程仍停留在工作树内")), "{reasons:?}");
    worktrees.cleanup(&context).await;
    drop(outsider);

    // Every slot quarantined: an error, as in TS.
    let all = private(&data);
    for slot in 1..=MAX_SLOTS {
        let id = if slot == 1 { "t9".to_string() } else { format!("t9-r{slot}") };
        let target = crate::worktree_quarantine::Target {
            path: all.base().join("s1").join(id),
            workspace_path: ws.to_path_buf(),
            ..Default::default()
        };
        assert!(all.quarantine(&target, Kind::Outsider, "x", &[]).await);
    }
    assert_eq!(all.prepare(&db, &ws, "s1", "t9", Some("HEAD")).await, Err(WorktreeError::NoSlot));
    db.close();
}

#[tokio::test]
async fn deleting_a_session_and_pruning_keep_quarantined_folders() {
    // Q3.
    let data = test_dir("wq-q3");
    let worktrees = private(&data);
    let base = worktrees.base().to_path_buf();
    let listed = base.join("s1").join("t1");
    let other = base.join("s1").join("t2");
    for dir in [&listed, &other] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("f.txt"), "x").unwrap();
    }
    std::fs::write(base.join("s1").join("stray.txt"), "x").unwrap();
    let target = crate::worktree_quarantine::Target { path: listed.clone(), workspace_path: data.to_path_buf(), ..Default::default() };
    assert!(worktrees.quarantine(&target, Kind::Unconfirmed, "退出未确认，工作区已隔离", &[]).await);

    worktrees.cleanup_session("s1", &yes()).await;
    assert!(listed.join("f.txt").exists(), "the quarantined folder stays");
    assert!(!other.exists(), "the rest of the session goes");
    assert!(!base.join("s1").join("stray.txt").exists());
    assert!(worktrees.is_quarantined(&listed).await, "and stays listed");

    // A start keeps the folders of sessions that are gone, used or not, and puts them on the list.
    let used = base.join("s2").join("t1");
    std::fs::create_dir_all(used.join("deep")).unwrap();
    let outsider = Outsider::start(&used.join("deep"));
    let idle = base.join("s3").join("t1");
    std::fs::create_dir_all(&idle).unwrap();
    let found = after_a_start(&worktrees, &[]).await;
    for dir in [&listed, &used, &idle] {
        assert!(dir.exists());
        assert!(found.iter().any(|one| path_key(&one.path) == path_key(dir) && one.state == list::State::Left), "{found:?}");
    }
    assert!(listed.join("f.txt").exists() && used.join("deep").exists());
    assert!(!worktrees.is_quarantined(&used).await, "nobody looked whether it is in use");
    assert!(worktrees.is_quarantined(&listed).await);
    drop(outsider);
}

#[tokio::test]
async fn a_start_passes_over_folders_the_kernel_does_not_make() {
    let ws = repo("wq-safe").await;
    let data = test_dir("wq-safe-data");
    let base = data.join("worktrees");
    let deeper = base.join("s1").join("t1").join("deeper");
    std::fs::create_dir_all(&deeper).unwrap();
    // A plain folder of the kernel, listed with a branch that is not its own, and one with its own.
    let foreign_branch = base.join("s1").join("t8");
    let own_branch = base.join("s1").join("t9");
    for dir in [&foreign_branch, &own_branch] {
        std::fs::create_dir_all(dir).unwrap();
    }
    assert!(git(&ws, &["branch", "agentoffice/t9"]).await.ok);
    let missing = base.join("s1").join("gone");
    let entry = |path: &Path, branch: Option<&str>| {
        let mut e = json!({"path": path.to_string_lossy(), "workspacePath": ws.to_string_lossy(), "reason": "r", "pids": [1], "at": 1});
        if let Some(branch) = branch {
            e["branchName"] = json!(branch);
        }
        e
    };
    let text = json!([
        entry(&ws, None),
        entry(&deeper, None),
        entry(&data, None),
        entry(&missing, None),
        entry(&foreign_branch, Some("main")),
        entry(&own_branch, Some("agentoffice/t9")),
    ])
    .to_string();
    let worktrees = Worktrees::with_quarantine(&data, Quarantine::memory_with(Some(&text)));
    let found = after_a_start(&worktrees, &["s1"]).await;
    let of = |dir: &Path| found.iter().find(|one| path_key(&one.path) == path_key(dir)).map(|one| one.state);
    for (dir, state) in [
        (ws.as_path(), None),
        (&deeper, None),
        (&data, None),
        (&missing, Some(list::State::Gone)),
        (&foreign_branch, Some(list::State::Left)),
        (&own_branch, Some(list::State::Left)),
    ] {
        assert_eq!(of(dir), state, "{}: {found:?}", dir.display());
    }
    assert!(ws.join("a.txt").exists() && deeper.exists() && data.exists(), "untouched");
    assert!(foreign_branch.exists() && own_branch.exists());
    assert_eq!(worktrees.quarantine_list().list().await.len(), 6, "nothing leaves the quarantine list by itself");
    // Nor can the user delete those from here.
    for dir in [ws.as_path(), &deeper, &data] {
        assert!(give_up(&worktrees, dir, &ws).await.is_err() && dir.exists());
    }
    for dir in [&foreign_branch, &own_branch] {
        give_up(&worktrees, dir, &ws).await.unwrap();
        assert!(!dir.exists());
    }
    assert!(branch_exists(&ws, "main").await && branch_exists(&ws, "agentoffice/t9").await);
}

#[tokio::test]
async fn a_missing_quarantined_worktree_is_told_as_gone_and_keeps_its_registration() {
    let ws = repo("wq-missing-branch").await;
    let data = test_dir("wq-missing-branch-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wq-missing-branch-db");

    // Case 1: folder removed by `git worktree remove --force` (as during a shutdown between
    // folder removal and branch/list cleanup), leaving the own branch and quarantine entry behind.
    let gone_git = worktrees.prepare(&db, &ws, "s1", "t_gone_git", Some("HEAD")).await.unwrap();
    let target_git = crate::worktree_quarantine::Target {
        path: gone_git.execution_path.clone(),
        workspace_path: ws.to_path_buf(),
        branch_name: gone_git.branch_name.clone(),
        thread_id: Some("t_gone_git".into()),
    };
    assert!(worktrees.quarantine(&target_git, Kind::Outsider, "r", &[1]).await);
    let gone_git_str = gone_git.execution_path.to_string_lossy().into_owned();
    assert!(git(&ws, &["worktree", "remove", "--force", &gone_git_str]).await.ok);
    assert!(!gone_git.execution_path.exists());
    assert!(branch_exists(&ws, "agentoffice/t_gone_git").await);

    // Case 2: folder removed directly on disk (leaving a prunable git worktree registration,
    // its own branch, and the quarantine entry).
    let gone_fs = worktrees.prepare(&db, &ws, "s1", "t_gone_fs", Some("HEAD")).await.unwrap();
    let target_fs = crate::worktree_quarantine::Target {
        path: gone_fs.execution_path.clone(),
        workspace_path: ws.to_path_buf(),
        branch_name: gone_fs.branch_name.clone(),
        thread_id: Some("t_gone_fs".into()),
    };
    assert!(worktrees.quarantine(&target_fs, Kind::Outsider, "r", &[2]).await);
    std::fs::remove_dir_all(&gone_fs.execution_path).unwrap();
    assert!(!gone_fs.execution_path.exists());
    assert!(branch_exists(&ws, "agentoffice/t_gone_fs").await);

    // Case 3: missing folder entry carrying a non-own branch (`main`).
    let foreign_missing = worktrees.base().join("s1").join("t_foreign_missing");
    let target_foreign = crate::worktree_quarantine::Target {
        path: foreign_missing.clone(),
        workspace_path: ws.to_path_buf(),
        branch_name: Some("main".into()),
        thread_id: Some("t_foreign_missing".into()),
    };
    assert!(worktrees.quarantine(&target_foreign, Kind::Outsider, "r", &[3]).await);

    // Case 4: an occupied quarantined worktree coexisting in the same repo must not be disturbed.
    let occupied = worktrees.prepare(&db, &ws, "s1", "t_occupied", Some("HEAD")).await.unwrap();
    let outsider = Outsider::start(&occupied.execution_path);
    let target_occupied = crate::worktree_quarantine::Target {
        path: occupied.execution_path.clone(),
        workspace_path: ws.to_path_buf(),
        branch_name: occupied.branch_name.clone(),
        thread_id: Some("t_occupied".into()),
    };
    assert!(worktrees.quarantine(&target_occupied, Kind::Outsider, "r", &[4]).await);

    let found = after_a_start(&worktrees, &["s1"]).await;
    let of = |dir: &Path| found.iter().find(|one| path_key(&one.path) == path_key(dir)).map(|one| one.state);
    for dir in [&gone_git.execution_path, &gone_fs.execution_path, &foreign_missing] {
        assert_eq!(of(dir), Some(list::State::Gone), "{found:?}");
        assert!(worktrees.is_quarantined(dir).await);
    }
    assert_eq!(of(&occupied.execution_path), Some(list::State::Left));
    for branch in ["agentoffice/t_gone_git", "agentoffice/t_gone_fs", "main", "agentoffice/t_occupied"] {
        assert!(branch_exists(&ws, branch).await, "{branch}");
    }
    assert!(occupied.execution_path.exists());
    let registered = git(&ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(!registered.contains("t_gone_git"), "{registered}");
    assert!(registered.contains("t_gone_fs") && registered.contains("t_occupied"), "{registered}");

    // The user may have what is left of it forgotten.
    give_up(&worktrees, &gone_fs.execution_path, &ws).await.unwrap();
    let registered = git(&ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(!registered.contains("t_gone_fs") && registered.contains("t_occupied"), "{registered}");
    outsider.stop();
    db.close();
}

#[tokio::test]
async fn forgetting_a_missing_worktree_preserves_user_prunable_worktree() {
    let ws = repo("wq-keep-user-wt").await;
    let data = test_dir("wq-keep-user-wt-data");
    let user_parent = test_dir("wq-keep-user-wt-outside");
    let user_wt = user_parent.join("user-feature-wt");
    let user_wt_str = user_wt.to_string_lossy().into_owned();
    let worktrees = private(&data);
    let (db, _db_dir) = db("wq-keep-user-wt-db");

    // User creates their own worktree outside the kernel's worktrees root with a non-agentoffice
    // branch, then its directory goes missing (e.g. unmounted drive), leaving a prunable entry.
    assert!(git(&ws, &["worktree", "add", "-b", "user-feature", &user_wt_str, "HEAD"]).await.ok);
    std::fs::remove_dir_all(&user_wt).unwrap();
    assert!(!user_wt.exists());
    let before = git(&ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(before.contains("user-feature-wt"), "user prunable worktree must be registered before: {before}");

    // Kernel has its own quarantined worktree whose folder was removed directly on disk.
    let gone_kernel = worktrees.prepare(&db, &ws, "s1", "t_kernel_gone", Some("HEAD")).await.unwrap();
    let target = crate::worktree_quarantine::Target {
        path: gone_kernel.execution_path.clone(),
        workspace_path: ws.to_path_buf(),
        branch_name: gone_kernel.branch_name.clone(),
        thread_id: Some("t_kernel_gone".into()),
    };
    assert!(worktrees.quarantine(&target, Kind::Outsider, "r", &[1]).await);
    std::fs::remove_dir_all(&gone_kernel.execution_path).unwrap();
    assert!(!gone_kernel.execution_path.exists());

    give_up(&worktrees, &gone_kernel.execution_path, &ws).await.unwrap();
    assert!(!worktrees.is_quarantined(&gone_kernel.execution_path).await);
    assert!(branch_exists(&ws, "agentoffice/t_kernel_gone").await, "no branch goes with a folder");

    let after = git(&ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(!after.contains("t_kernel_gone"), "kernel worktree registration must be removed: {after}");
    assert!(after.contains("user-feature-wt"), "user's own prunable worktree registration must remain: {after}");
    assert!(branch_exists(&ws, "user-feature").await, "user's own branch must remain");

    db.close();
}

#[tokio::test]
async fn a_candidate_in_use_is_quarantined_and_kept_on_close() {
    let ws = repo("wq-cand").await;
    let run = RunIntegration::open(&ws, "run_q").await.unwrap();
    let path = run.execution_path.clone();
    let outsider = Outsider::start(&path);
    let err = run.close(false).await.unwrap_err().to_string();
    assert!(err.contains("还有程序在运行") && err.contains(&run.candidate_branch), "{err}");
    assert!(path.exists(), "the candidate stays");
    assert!(branch_exists(&ws, &run.candidate_branch).await, "with its branch");
    let global = Quarantine::global();
    assert!(global.contains(&path).await);
    let entry = global.list().await.into_iter().find(|e| path_key(Path::new(e.path())) == path_key(&path)).unwrap();
    assert_eq!(entry.branch_name(), None, "a candidate's branch is none of its own");
    assert!(run.close(false).await.is_ok(), "closed: nothing more happens");
    // On the list after a start, and deleted when the user says so, with its temp folder; the branch stays.
    outsider.stop();
    global.remove(&path).await.unwrap();
    let text = Value::Array(vec![Value::Object(entry.fields_for_test())]).to_string();
    let data = test_dir("wq-cand-data");
    let worktrees = Worktrees::with_quarantine(&data, Quarantine::memory_with(Some(&text)));
    let found = after_a_start(&worktrees, &[]).await;
    assert_eq!(found.iter().map(|one| one.state).collect::<Vec<_>>(), [list::State::Left], "{found:?}");
    assert!(path.exists() && branch_exists(&ws, &run.candidate_branch).await);
    assert!(leftovers::look(&found[0].item()).await.nothing());
    worktrees.remove(&found[0].item(), &yes()).await.unwrap();
    assert!(!path.exists());
    assert!(!path.parent().unwrap().exists(), "the empty temp folder goes too");
    assert!(branch_exists(&ws, &run.candidate_branch).await);
}

// ---------------------------------------------------------------------------------------------
// Metadata queue (design 4.3 N15; TS `worktree-queue.test.ts`) & worktree/quarantine edge cases

async fn queue_fixture(label: &str) -> (crate::util::TestDir, PathBuf, PathBuf, PathBuf) {
    let root = test_dir(&format!("af nested {label} "));
    let main_repo = root.join("repo");
    let linked = root.join("linked");
    let other = root.join("other");
    static SEED: Seed = Seed::new();
    let make = async |dir: &Path| {
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "fixture@example.invalid"],
            vec!["config", "user.name", "fixture"],
            vec!["config", "commit.gpgsign", "false"],
            vec!["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            scene(dir, &args).await;
        }
    };
    SEED.copy_to(&main_repo, make).await;
    SEED.copy_to(&other, make).await;
    let linked_str = linked.to_string_lossy().to_string();
    assert!(git(&main_repo, &["worktree", "add", "--detach", &linked_str]).await.ok);
    (root, main_repo, linked, other)
}

#[tokio::test]
async fn metadata_queue_serializes_same_repo_worktrees_and_recovers_from_errors() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (_root, main_repo, linked, _other) = queue_fixture("queue-ser").await;
    let lock_main = metadata_lock(&main_repo, GIT_TIME_LIMIT).await.expect("main repo lock").expect("a repository");
    let lock_linked = metadata_lock(&linked, GIT_TIME_LIMIT).await.expect("linked worktree lock").expect("a repository");
    assert!(Arc::ptr_eq(&lock_main, &lock_linked), "main repo and linked worktree share one metadata lock");

    let busy = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for i in 0..18usize {
        let cwd = if i % 2 == 1 { main_repo.clone() } else { linked.clone() };
        let busy = busy.clone();
        let peak = peak.clone();
        handles.push(tokio::spawn(async move {
            let lock = metadata_lock(&cwd, GIT_TIME_LIMIT).await.expect("lock").expect("a repository");
            let _guard = lock.lock().await;
            let now = busy.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::task::yield_now().await;
            busy.fetch_sub(1, Ordering::SeqCst);
            if i == 3 { Err("expected") } else { Ok(i) }
        }));
    }
    let mut ok_count = 0usize;
    let mut err_three = false;
    for (i, h) in handles.into_iter().enumerate() {
        match h.await.unwrap() {
            Ok(_) => ok_count += 1,
            Err(_) if i == 3 => err_three = true,
            Err(e) => panic!("unexpected error on {i}: {e}"),
        }
    }
    assert_eq!(peak.load(Ordering::SeqCst), 1, "metadata queue runs one at a time");
    assert_eq!(ok_count, 17);
    assert!(err_three);

    // Real concurrent metadata git commands across main_repo and linked succeed without lock contention.
    let mut git_handles = Vec::new();
    for i in 0..6usize {
        let cwd = if i % 2 == 0 { main_repo.clone() } else { linked.clone() };
        let branch = format!("agentoffice/q-{i}");
        git_handles.push(tokio::spawn(async move {
            let created = git(&cwd, &["branch", &branch]).await;
            assert!(created.ok, "{created:?}");
            let deleted = delete_branch(&cwd, &branch, None, GIT_TIME_LIMIT).await;
            assert!(deleted.ok, "{deleted:?}");
        }));
    }
    for h in git_handles {
        h.await.unwrap();
    }
}

#[tokio::test]
async fn metadata_queue_does_not_block_other_repos_or_plain_commands() {
    let (_root, main_repo, linked, other) = queue_fixture("queue-noblock").await;
    let lock_main = metadata_lock(&main_repo, GIT_TIME_LIMIT).await.expect("main lock").expect("a repository");
    let lock_other = metadata_lock(&other, GIT_TIME_LIMIT).await.expect("other lock").expect("a repository");
    assert!(!Arc::ptr_eq(&lock_main, &lock_other), "distinct repositories have distinct metadata locks");

    // Hold main_repo's metadata lock while running metadata on `other` and plain `status` on `linked`.
    let _held = lock_main.lock().await;
    let other_branch = git(&other, &["branch", "agentoffice/other-ok"]).await;
    assert!(other_branch.ok, "{other_branch:?}");
    let linked_status = git(&linked, &["status", "--porcelain"]).await;
    assert!(linked_status.ok, "{linked_status:?}");
    drop(_held);

    // Deleting a non-existent branch with an expected SHA fails (TS `worktree-queue.test.ts`).
    let sha = git(&main_repo, &["rev-parse", "HEAD"]).await.stdout.trim().to_string();
    let missing_with_sha = delete_branch(&main_repo, "agentoffice/never-existed", Some(&sha), GIT_TIME_LIMIT).await;
    assert!(!missing_with_sha.ok, "expected SHA on missing branch must fail");
    assert!(delete_branch(&other, "agentoffice/other-ok", None, GIT_TIME_LIMIT).await.ok);
}

#[tokio::test]
async fn prepare_handles_non_git_workspaces_explicit_base_and_invalid_list_ids() {
    let data = test_dir("wt-nongit-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wt-nongit-db");

    // Nothing to start from: no folder is handed out, neither the user's own nor an empty one.
    let plain = test_dir("wt-plain");
    let unborn = test_dir("wt-unborn");
    assert!(git(&unborn, &["init", "-q"]).await.ok);
    let missing = data.join("does-not-exist");
    let (adrift, shut) = (repo("wt-adrift").await, repo("wt-shut").await);
    assert!(git(&adrift, &["checkout", "-q", "--orphan", "own"]).await.ok);
    let _denied = NoEntry::new(&shut);
    let storage = test_dir("wt-storage");
    assert!(git(&storage, &["clone", "-q", "--bare", &repo("wt-stored").await.to_string_lossy(), "."]).await.ok);
    // Each is told as what it is, with what to do next, and none as another one.
    let cases = [
        (plain.to_path_buf(), NoStart::NotGit, "不是 git 项目", "当作本地文件夹项目打开"),
        (unborn.to_path_buf(), NoStart::NoCommit, "还没有任何提交", "先在这个文件夹里提交一次"),
        (missing, NoStart::Gone, "找不到这个文件夹", "放回原处"),
        (shut.to_path_buf(), NoStart::Unread, "读不了这个文件夹", "请检查它的权限"),
        (adrift.to_path_buf(), NoStart::Adrift, "这个项目里有历史", "先不要在这里提交"),
        (storage.to_path_buf(), NoStart::Storage, "没有项目文件", "打开放着项目文件的那个文件夹"),
    ];
    for (workspace, why, case, next) in &cases {
        for base in [None, Some("HEAD")] {
            let refused = worktrees.prepare(&db, workspace, "s1", "t1", base).await.unwrap_err();
            assert_eq!(refused, WorktreeError::NoStart(*why), "{}", workspace.display());
            let told = refused.to_string();
            for part in [case, next, "再派工", "没有动你的文件夹"] {
                assert!(told.contains(part), "{part} missing: {told}");
            }
            assert!(cases.iter().all(|(_, other, words, _)| other == why || !told.contains(words)), "{told}");
        }
    }
    assert!(!worktrees.base().join("s1").exists());

    // Invalid session id and non-existent base ref on a real git repo.
    let ws = repo("wt-explicit-base").await;
    std::fs::write(ws.join(".agentoffice.json"), r#"{"worktree":{"setupCommands":["git status"]}}"#).unwrap();
    assert_eq!(worktrees.prepare(&db, &ws, "../bad", "t1", None).await, Err(WorktreeError::InvalidId));
    assert!(matches!(worktrees.prepare(&db, &ws, "s1", "t1", Some("refs/heads/no-such-ref")).await, Err(WorktreeError::BadBase(_))));

    // Explicit base_ref (managed run) skips setupCommands consent and sharedDirs.
    let managed_ctx = worktrees.prepare(&db, &ws, "s1", "t_base", Some("HEAD")).await.unwrap();
    assert!(managed_ctx.is_git_worktree);
    assert_eq!(managed_ctx.base_commit.as_deref().map(str::len), Some(40));
    assert!(managed_ctx.setup_notes.is_empty());
    assert!(managed_ctx.shared_links.is_empty());
    worktrees.cleanup(&managed_ctx).await;

    // list rejects invalid session ids.
    assert!(worktrees.list("../s1").is_empty());
    assert!(worktrees.list("").is_empty());
    db.close();
}

#[tokio::test]
async fn setup_commands_refusal_and_failure_notes() {
    let ws = repo("wt-setup-fail").await;
    std::fs::write(
        ws.join(".agentoffice.json"),
        r#"{"worktree":{"setupCommands":["git rev-parse --verify refs/heads/missing","echo a && echo b"]}}"#,
    )
    .unwrap();
    let data = test_dir("wt-setup-fail-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wt-setup-fail-db");

    // First call: pending approval -> cleaned up.
    let Err(WorktreeError::NotApproved { request, refused: false }) = worktrees.prepare(&db, &ws, "s1", "t1", None).await else {
        panic!("expected pending approval");
    };
    let (id, hash) = (request["id"].as_str().unwrap().to_string(), request["contentHash"].as_str().unwrap().to_string());
    assert!(!worktrees.base().join("s1").join("t1").exists());
    assert!(!branch_exists(&ws, "agentoffice/t1").await);

    // Refuse -> returns NotApproved { refused: true } and cleans up again.
    let (id_refuse, hash_refuse) = (id.clone(), hash.clone());
    db.call(move |conn| consent::decide(conn, &id_refuse, false, &hash_refuse)).await.unwrap();
    let Err(WorktreeError::NotApproved { refused: true, .. }) = worktrees.prepare(&db, &ws, "s1", "t1", None).await else {
        panic!("expected refused approval");
    };
    assert!(!worktrees.base().join("s1").join("t1").exists());
    assert!(!branch_exists(&ws, "agentoffice/t1").await);

    // Approve -> failing command and shell-syntax command produce failure notes without failing prepare.
    db.call(move |conn| consent::decide(conn, &id, true, &hash)).await.unwrap();
    let ctx = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert_eq!(ctx.setup_notes.len(), 2, "{:?}", ctx.setup_notes);
    assert!(ctx.setup_notes[0].starts_with("setup failed ("), "{:?}", ctx.setup_notes);
    assert!(ctx.setup_notes[1].contains("needs a shell"), "{:?}", ctx.setup_notes);
    worktrees.cleanup(&ctx).await;
    db.close();
}

#[tokio::test]
async fn without_a_list_of_sessions_no_folder_is_a_leftover() {
    let data = test_dir("wt-prune-age");
    let worktrees = private(&data);
    std::fs::create_dir_all(worktrees.base().join("fresh").join("t1")).unwrap();
    std::fs::create_dir_all(worktrees.base().join("empty")).unwrap();
    std::fs::write(worktrees.base().join("stray.txt"), "x").unwrap();

    let scan = worktrees.unused(None, vec![]);
    assert_eq!(scan.found.iter().map(|one| &one.path).collect::<Vec<_>>(), [&worktrees.base().join("stray.txt")], "{scan:?}");
    assert!(worktrees.base().join("fresh").join("t1").exists());
    assert!(worktrees.base().join("empty").exists());
    assert!(worktrees.base().join("stray.txt").exists());
}

#[tokio::test]
async fn quarantine_covers_explicit_base_slot_non_git_cleanup_session_and_outsider() {
    let ws = repo("wq-extra").await;
    let data = test_dir("wq-extra-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wq-extra-db");

    // Explicit base_ref skips a quarantined slot and moves to -r2.
    let q_slot = worktrees.base().join("s1").join("t1");
    let target = crate::worktree_quarantine::Target {
        path: q_slot.clone(),
        workspace_path: ws.to_path_buf(),
        branch_name: Some("agentoffice/t1".into()),
        thread_id: Some("t1".into()),
    };
    assert!(worktrees.quarantine(&target, Kind::Unconfirmed, "退出未确认", &[]).await);
    let moved = worktrees.prepare(&db, &ws, "s1", "t1", Some("HEAD")).await.unwrap();
    assert_eq!(moved.execution_path, worktrees.base().join("s1").join("t1-r2"));
    assert_eq!(moved.branch_name.as_deref(), Some("agentoffice/t1-r2"));
    assert_eq!(moved.base_commit.as_deref().map(str::len), Some(40));
    worktrees.cleanup(&moved).await;

    // A quarantined folder that does not exist on disk is told as gone.
    let found = after_a_start(&worktrees, &["s1"]).await;
    assert_eq!(found.iter().map(|one| one.state).collect::<Vec<_>>(), [list::State::Gone], "{found:?}");
    assert_eq!(worktrees.quarantine_list().list().await.len(), 1);

    // cleanup on a non-git Context leaves the folder alone and does not quarantine it.
    let plain_dir = worktrees.base().join("s_plain").join("t_plain");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let non_git =
        Context { is_git_worktree: false, workspace_path: ws.to_path_buf(), execution_path: plain_dir.clone(), ..Context::default() };
    worktrees.cleanup(&non_git).await;
    assert!(plain_dir.exists());
    assert!(!worktrees.is_quarantined(&plain_dir).await);

    // cleanup_session keeps an in-use folder (which is not quarantined for it) while removing idle siblings.
    let busy_dir = worktrees.base().join("s_mix").join("t_busy");
    let idle_dir = worktrees.base().join("s_mix").join("t_idle");
    std::fs::create_dir_all(&busy_dir).unwrap();
    std::fs::create_dir_all(&idle_dir).unwrap();
    let outsider = Outsider::start(&busy_dir);
    worktrees.cleanup_session("s_mix", &yes()).await;
    assert!(busy_dir.exists(), "in-use folder stays");
    assert!(!idle_dir.exists(), "idle sibling is removed");
    assert!(!worktrees.is_quarantined(&busy_dir).await);
    drop(outsider);

    after_a_start(&worktrees, &["s_mix", "s_plain"]).await;
    assert!(busy_dir.exists());
    give_up(&worktrees, &busy_dir, &ws).await.unwrap();
    assert!(!busy_dir.exists());
    db.close();
}

#[test]
fn setup_argv_keeps_quoted_spaces_and_refuses_shell_syntax() {
    assert_eq!(setup_argv(r#"node write.js "two words""#).unwrap(), ["node", "write.js", "two words"]);
    // Intentional difference from the TS kernel (docs/kernel-contract/open-questions.md #17):
    // Rust splits setup commands into argv without a shell and rejects shell metacharacters like `()`.
    assert!(setup_argv(r#"node -e "require('fs')""#).is_err());
}

#[tokio::test]
async fn approved_setup_command_preserves_quoted_argument_with_spaces() {
    let ws = repo("wt-repo-quoted").await;
    std::fs::write(ws.join("write.js"), "require('fs').writeFileSync('quoted.txt', process.argv[2]);\n").unwrap();
    assert!(git(&ws, &["add", "write.js"]).await.ok);
    assert!(git(&ws, &["commit", "-q", "-m", "add write.js"]).await.ok);
    std::fs::write(ws.join(".agentoffice.json"), r#"{"worktree":{"setupCommands":["node write.js \"two words\""]}}"#).unwrap();

    let data_dir = test_dir("wt-data-quoted");
    let worktrees = Worktrees::new(&data_dir);
    let (db, _db_dir) = db("wt-db-quoted");

    let refused = worktrees.prepare(&db, &ws, "s1", "t1", None).await;
    let Err(WorktreeError::NotApproved { request, refused: false }) = refused else { panic!("{refused:?}") };
    let (id, hash) = (request["id"].as_str().unwrap().to_string(), request["contentHash"].as_str().unwrap().to_string());
    db.call(move |conn| consent::decide(conn, &id, true, &hash)).await.unwrap();

    let context = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert!(context.setup_notes[0].starts_with("setup OK"), "{:?}", context.setup_notes);
    assert_eq!(std::fs::read_to_string(context.execution_path.join("quoted.txt")).unwrap(), "two words");

    worktrees.cleanup(&context).await;
    db.close();
}

// TS: exit-confirm.test.ts — 清理前发现进程停留在工作树内：只报告不结束，隔离该目录，返工改用新目录
// TS: exit-confirm.test.ts — 内核重启：回收已无进程的隔离目录，仍有进程的继续隔离
// TS: exit-confirm.test.ts — 运行集成移除候选工作树前发现进程停留：只报告不结束，隔离而不移除；无进程后可回收
#[cfg(unix)]
#[tokio::test]
async fn outsider_process_stays_alive_across_cleanup_deletion_and_candidate_close() {
    let ws = repo("wq-outsider-alive").await;
    let data = test_dir("wq-outsider-alive-data");
    let worktrees = private(&data);
    let (db, _db_dir) = db("wq-outsider-alive-db");

    // 1. Cleanup and reclaim keep the outsider alive.
    let first = worktrees.prepare(&db, &ws, "s1", "t1", Some("HEAD")).await.unwrap();
    let mut outsider_wt = Outsider::start(&first.execution_path);
    worktrees.cleanup(&first).await;
    assert!(outsider_wt.is_alive(), "outsider in worktree must not be killed by cleanup");
    after_a_start(&worktrees, &["s1"]).await;
    assert!(outsider_wt.is_alive() && first.execution_path.exists(), "outsider in worktree must not be killed by a start");
    assert!(give_up(&worktrees, &first.execution_path, &ws).await.is_err());
    assert!(outsider_wt.is_alive(), "nor by the user deleting the folder");

    // 2. Preparing again skips the occupied folder without killing the outsider.
    let second = worktrees.prepare(&db, &ws, "s1", "t1", Some("HEAD")).await.unwrap();
    assert_eq!(second.execution_path, worktrees.base().join("s1").join("t1-r2"));
    assert!(outsider_wt.is_alive(), "outsider must stay alive after rework prepare");
    worktrees.cleanup(&second).await;
    outsider_wt.stop();

    // 3. Candidate worktree close quarantines without killing the outsider and records workspace_path.
    let run = RunIntegration::open(&ws, "run_alive").await.unwrap();
    let cand_path = run.execution_path.clone();
    let mut outsider_cand = Outsider::start(&cand_path);
    assert!(run.close(false).await.is_err());
    assert!(outsider_cand.is_alive(), "outsider in candidate worktree must not be killed on close");
    let global = Quarantine::global();
    let entry = global.list().await.into_iter().find(|e| path_key(Path::new(e.path())) == path_key(&cand_path)).unwrap();
    assert_eq!(path_key(Path::new(entry.workspace_path())), path_key(&ws));
    outsider_cand.stop();
    let _ = global.remove(&cand_path).await;
    db.close();
}

// TS: exit-confirm.test.ts — 运行集成移除候选工作树前发现进程停留：只报告不结束，隔离而不移除；无进程后可回收
#[tokio::test]
async fn candidate_quarantine_entry_records_workspace_path() {
    let ws = repo("wq-cand-ws").await;
    let run = RunIntegration::open(&ws, "run_ws_path").await.unwrap();
    let path = run.execution_path.clone();
    let outsider = Outsider::start(&path);
    assert!(run.close(false).await.is_err());
    let global = Quarantine::global();
    let entry = global.list().await.into_iter().find(|e| path_key(Path::new(e.path())) == path_key(&path)).unwrap();
    assert_eq!(path_key(Path::new(entry.workspace_path())), path_key(&ws));
    outsider.stop();
    global.remove(&path).await.unwrap();
    let text = Value::Array(vec![Value::Object(entry.fields_for_test())]).to_string();
    let data = test_dir("wq-cand-ws-data");
    let worktrees = Worktrees::with_quarantine(&data, Quarantine::memory_with(Some(&text)));
    let found = after_a_start(&worktrees, &[]).await;
    assert_eq!(found[0].repository.as_deref().map(path_key), Some(path_key(&ws)));
    worktrees.remove(&found[0].item(), &yes()).await.unwrap();
}

// TS: workspace-command-consent.test.ts — setup commands from .agentoffice.json never run unapproved, and a change asks again
#[tokio::test]
async fn setup_commands_from_agentoffice_json_reask_on_change_and_format_refusal() {
    let ws = repo("wt-consent-change").await;
    let first_cmd = "git config --local agentoffice.setup v1";
    std::fs::write(ws.join(".agentoffice.json"), format!(r#"{{"worktree":{{"setupCommands":["{first_cmd}"]}}}}"#)).unwrap();
    let data_dir = test_dir("wt-consent-change-data");
    let worktrees = private(&data_dir);
    let (db, _db_dir) = db("wt-consent-change-db");

    let first_err = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap_err();
    assert!(first_err.to_string().contains("确认"), "pending error text: {first_err}");
    let WorktreeError::NotApproved { request: first_req, refused: false } = first_err else { panic!("unexpected error") };
    assert_eq!(first_req["source"], ".agentoffice.json");
    assert_eq!(first_req["commands"], json!([{ "name": "setup 1", "command": first_cmd }]));

    let (id, hash) = (first_req["id"].as_str().unwrap().to_string(), first_req["contentHash"].as_str().unwrap().to_string());
    db.call(move |conn| consent::decide(conn, &id, true, &hash)).await.unwrap();
    let ok_ctx = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert_eq!(git(&ok_ctx.execution_path, &["config", "--get", "agentoffice.setup"]).await.stdout.trim(), "v1");
    worktrees.cleanup(&ok_ctx).await;

    // Changing .agentoffice.json invalidates the previous approval and asks again.
    let second_cmd = "git config --local agentoffice.setup v2";
    std::fs::write(ws.join(".agentoffice.json"), format!(r#"{{"worktree":{{"setupCommands":["{second_cmd}"]}}}}"#)).unwrap();
    let changed_err = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap_err();
    assert!(changed_err.to_string().contains("确认"), "changed pending error text: {changed_err}");
    let WorktreeError::NotApproved { request: second_req, refused: false } = changed_err else { panic!("unexpected error") };
    assert_eq!(second_req["source"], ".agentoffice.json");
    assert_eq!(second_req["commands"], json!([{ "name": "setup 1", "command": second_cmd }]));
    assert_ne!(second_req["contentHash"], first_req["contentHash"]);

    // Refusing the new command set reports refused=true with "不执行".
    let (id2, hash2) = (second_req["id"].as_str().unwrap().to_string(), second_req["contentHash"].as_str().unwrap().to_string());
    db.call(move |conn| consent::decide(conn, &id2, false, &hash2)).await.unwrap();
    let refused_err = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap_err();
    assert!(refused_err.to_string().contains("不执行"), "refused error text: {refused_err}");
    assert!(matches!(refused_err, WorktreeError::NotApproved { refused: true, .. }));
    db.close();
}

// A killed program has an exit code too on Windows, 1 of all things: git's "no".
#[test]
fn the_exit_code_of_a_git_that_was_ended_is_not_its_answer() {
    let done = |timed_out, stopped| process::Finished { code: Some(1), timed_out, stopped, ..Default::default() };
    assert_eq!(Git::of(&done(false, false)).code, Some(1));
    for ended in [done(true, false), done(false, true)] {
        assert_eq!(Git::of(&ended).code, None);
    }
}
