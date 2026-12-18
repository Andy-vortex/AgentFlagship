use super::*;
use crate::util::test_dir;
use serde_json::json;

async fn repo(label: &str) -> crate::util::TestDir {
    let dir = test_dir(label);
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "test@example.invalid"],
        vec!["config", "user.name", "Test"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        assert!(git(&dir, &args).await.ok);
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    assert!(git(&dir, &["add", "a.txt"]).await.ok);
    let c = git(&dir, &["commit", "-q", "-m", "first"]).await;
    assert!(c.ok, "{c:?}");
    dir
}

/// The database thread and the folder it lives in (removed when the test ends).
fn db(label: &str) -> (crate::db::Db, crate::util::TestDir) {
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
    assert_eq!(context.shared_links, ["node_modules"]);
    assert_eq!(worktrees.list("s1"), std::slice::from_ref(&context.execution_path));
    // The shared link is excluded, so the work tree looks clean to git.
    assert_eq!(git(&context.execution_path, &["status", "--porcelain"]).await.stdout, "");

    // A leftover is replaced when the same thread prepares again.
    let again = worktrees.prepare(&db, &ws, "s1", "t1", None).await.unwrap();
    assert_eq!(again.execution_path, context.execution_path);

    worktrees.cleanup(&again).await;
    assert!(!again.execution_path.exists());
    assert!(ws.join("node_modules").is_dir(), "the shared source stays");
    assert!(!git(&ws, &["rev-parse", "--verify", "agentoffice/t1"]).await.ok, "branch removed");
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
    worktrees.cleanup_session("..").await;
    assert!(worktrees.base().exists());
    worktrees.cleanup_session("s1").await;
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
async fn prune_removes_folders_of_sessions_that_are_gone() {
    let data = test_dir("wt-prune");
    let worktrees = Worktrees::new(&data);
    std::fs::create_dir_all(worktrees.base().join("gone").join("t1")).unwrap();
    std::fs::create_dir_all(worktrees.base().join("kept").join("t1")).unwrap();
    std::fs::create_dir_all(worktrees.base().join("empty")).unwrap();
    std::fs::write(worktrees.base().join("stray.txt"), "x").unwrap();
    let removed = worktrees.prune_stale(Some(&["kept".to_string()])).await;
    assert_eq!(removed, 3);
    assert!(worktrees.base().join("kept").join("t1").exists());
    assert!(!worktrees.base().join("gone").exists());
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

    // prepare removes a leftover branch first; a missing one is no error.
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
