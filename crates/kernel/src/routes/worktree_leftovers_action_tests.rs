//! Route-level tests for `POST /api/worktree-leftovers/inspect` and `POST /api/worktree-leftovers/remove`.
//! Uses real git repositories, real member work trees, real candidate directories, and byte-level snapshots.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::{Value, json};

use crate::server::{AppState, Hub, Shared};
use crate::util::{self, TestDir, dir_link, test_dir};
use crate::worktree::list::FILE;
use crate::worktree::{Worktrees, git};

struct TestServer {
    state: Shared,
    base: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<io::Result<()>>,
    data: TestDir,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.server.abort();
        self.state.db.close();
    }
}

async fn start(label: &str) -> TestServer {
    let data = test_dir(&format!("wt-leftovers-act-{label}"));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hub = Arc::new(Hub::default());
    let state: Shared = Arc::new(AppState {
        access: crate::access::Access::new(port, false),
        db: crate::db::Db::start(crate::db::open_database(&data).unwrap().conn),
        secrets: Arc::new(crate::secret::SecretBox::new(data.join("secret.key"))),
        pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
        hub,
        installs: crate::install::Installs::default(),
        home: data.to_path_buf(),
        data_dir: data.to_path_buf(),
        workspace: data.to_string_lossy().into_owned(),
        ui: None,
        cli_store: RwLock::new(Vec::new()),
        first_installed_cli: "claude".into(),
        orchestrator: crate::orchestrator::Orchestrator::default(),
        quotas: crate::quota::Tracker::load(&data),
        skills: crate::skills::Library::open(&data),
        relays: crate::relays::Cache::default(),
        code_index: crate::code_index::Indexer::default(),
    });
    let app = crate::server::router(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    TestServer { state, base: format!("http://127.0.0.1:{port}"), client, server, data }
}

impl TestServer {
    async fn get(&self) -> (u16, Value) {
        let response =
            self.client.get(format!("{}/api/worktree-leftovers", self.base)).bearer_auth(self.state.access.token()).send().await.unwrap();
        let status = response.status().as_u16();
        let body = serde_json::from_str(&response.text().await.unwrap()).unwrap_or(Value::Null);
        (status, body)
    }

    async fn post(&self, suffix: &str, payload: Value) -> (u16, Value) {
        let response = self
            .client
            .post(format!("{}/api/worktree-leftovers/{suffix}", self.base))
            .bearer_auth(self.state.access.token())
            .header("content-type", "application/json")
            .body(payload.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let body = serde_json::from_str(&response.text().await.unwrap()).unwrap_or(Value::Null);
        (status, body)
    }

    async fn post_without_token(&self, suffix: &str, payload: Value) -> (u16, Value) {
        let response = self
            .client
            .post(format!("{}/api/worktree-leftovers/{suffix}", self.base))
            .header("content-type", "application/json")
            .body(payload.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let body = serde_json::from_str(&response.text().await.unwrap()).unwrap_or(Value::Null);
        (status, body)
    }
}

async fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {out:?}");
    out.stdout
}

async fn init_repo(label: &str) -> TestDir {
    let dir = test_dir(&format!("wt-leftovers-repo-{label}"));
    run_git(&dir, &["init", "-q", "-b", "main"]).await;
    run_git(&dir, &["config", "user.email", "test@example.invalid"]).await;
    run_git(&dir, &["config", "user.name", "Test"]).await;
    fs::write(dir.join("a.txt"), "hello\n").unwrap();
    run_git(&dir, &["add", "-A"]).await;
    run_git(&dir, &["commit", "-q", "-m", "init"]).await;
    dir
}

async fn make_member_worktree(srv: &TestServer, repo: &Path, session: &str, thread: &str) -> PathBuf {
    let worktrees = Worktrees::new(&srv.data);
    worktrees.prepare(&srv.state.db, repo, session, thread, Some("HEAD")).await.unwrap().execution_path
}

fn write_list(data: &Path, entries: Value) {
    let payload = json!({ "version": 1, "entries": entries });
    fs::write(data.join(FILE), serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
}

/// Byte-level snapshot of every entry under `dir` (without following links).
fn snapshot_dir(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path.strip_prefix(dir).unwrap().to_path_buf();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_symlink() {
                out.insert(rel, Some(fs::read_link(&path).unwrap().to_string_lossy().into_owned().into_bytes()));
            } else if meta.is_file() {
                out.insert(rel, Some(fs::read(&path).unwrap()));
            } else if meta.is_dir() {
                out.insert(rel, None);
                stack.push(path);
            } else {
                out.insert(rel, None);
            }
        }
    }
    out
}

/// Counts regular files and their total bytes under `dir` (without following links).
fn count_regular_files(dir: &Path) -> (usize, u64) {
    let mut files = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_symlink() {
                continue;
            }
            if meta.is_file() {
                files += 1;
                bytes += meta.len();
            } else if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    (files, bytes)
}

fn member_entry(path: &Path, repo: &Path, session: &str, thread: &str) -> Value {
    json!({
        "path": path,
        "session": session,
        "thread": thread,
        "repository": repo,
        "why": "数据库里没有它的对话",
        "foundAt": 1700000000000_i64,
        "state": "left"
    })
}

fn assert_snapshot_eq(before: &BTreeMap<PathBuf, Option<Vec<u8>>>, after: &BTreeMap<PathBuf, Option<Vec<u8>>>, label: &str) {
    if before == after {
        return;
    }
    let mut diffs = Vec::new();
    for (k, v) in before {
        match after.get(k) {
            None => diffs.push(format!("removed: {}", k.display())),
            Some(av) if av != v => diffs.push(format!("modified: {}", k.display())),
            _ => {}
        }
    }
    for k in after.keys() {
        if !before.contains_key(k) {
            diffs.push(format!("added: {}", k.display()));
        }
    }
    panic!("{label} changed: {diffs:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn t01_inspect_leaves_folder_repo_data_and_list_byte_identical() {
    let srv = start("t01").await;
    let repo = init_repo("t01").await;
    let dir = make_member_worktree(&srv, &repo, "s1", "t1").await;
    fs::write(dir.join("untracked.txt"), "keep me\n").unwrap();
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s1", "t1")]));

    let (list_status, list_body) = srv.get().await;
    assert_eq!(list_status, 200);

    let before_folder = snapshot_dir(&dir);
    let before_repo = snapshot_dir(&repo);
    let before_data = snapshot_dir(&srv.data);
    let before_list = fs::read(srv.data.join(FILE)).unwrap();

    let (status, body) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(status, 200, "body={body}");
    assert_eq!(body["entry"], list_body["entries"][0]);
    let seen = body["report"]["seen"].as_str().expect("seen should be present");
    assert_eq!(seen.len(), 64);
    assert!(seen.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(body["report"]["nothing"], false);
    assert!(body["report"]["lost"].as_array().unwrap().iter().any(|v| v.as_str().unwrap().contains("untracked.txt")));

    assert_snapshot_eq(&before_folder, &snapshot_dir(&dir), "worktree folder during inspect");
    assert_snapshot_eq(&before_repo, &snapshot_dir(&repo), "project repo during inspect");
    assert_snapshot_eq(&before_data, &snapshot_dir(&srv.data), "data dir during inspect");
    assert_eq!(fs::read(srv.data.join(FILE)).unwrap(), before_list, "list file bytes changed during inspect");
}

#[tokio::test(flavor = "multi_thread")]
async fn t02_unlisted_paths_return_404_and_leave_disk_byte_identical() {
    let srv = start("t02").await;
    let repo = init_repo("t02").await;
    let unlisted_member = make_member_worktree(&srv, &repo, "s-unlisted", "t-unlisted").await;
    fs::write(unlisted_member.join("mine.txt"), "do not touch\n").unwrap();

    let outside = test_dir("wt-leftovers-act-t02-outside");
    fs::write(outside.join("outside.txt"), "outside bytes\n").unwrap();

    // Empty leftover list: neither path is on the list.
    write_list(&srv.data, json!([]));

    let before_member = snapshot_dir(&unlisted_member);
    let before_outside = snapshot_dir(&outside);
    let fake_seen = "a".repeat(64);

    for target in [&unlisted_member, outside.as_path()] {
        let (st_i, body_i) = srv.post("inspect", json!({ "path": target })).await;
        assert_eq!(st_i, 404, "inspect {target:?} -> {body_i}");
        assert_eq!(body_i["code"], "WORKTREE_LEFTOVER_NOT_FOUND");

        let (st_r, body_r) = srv.post("remove", json!({ "path": target, "seen": fake_seen })).await;
        assert_eq!(st_r, 404, "remove {target:?} -> {body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_FOUND");
    }

    assert_eq!(snapshot_dir(&unlisted_member), before_member, "unlisted member folder changed");
    assert_eq!(snapshot_dir(&outside), before_outside, "outside folder changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn t03_remove_with_missing_or_invalid_seen_returns_400_and_leaves_folder_unchanged() {
    let srv = start("t03").await;
    let repo = init_repo("t03").await;
    let dir = make_member_worktree(&srv, &repo, "s3", "t3").await;
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s3", "t3")]));
    let before = snapshot_dir(&dir);

    let bad_payloads = [
        json!({ "path": dir }),
        json!({ "path": dir, "seen": Value::Null }),
        json!({ "path": dir, "seen": "" }),
        json!({ "path": dir, "seen": "0".repeat(63) }),
        json!({ "path": dir, "seen": format!("{}z", "0".repeat(63)) }),
        json!({ "path": dir, "seen": "null" }),
    ];

    for payload in bad_payloads {
        let (status, body) = srv.post("remove", payload.clone()).await;
        assert_eq!(status, 400, "payload={payload} body={body}");
        assert_eq!(body["code"], "WORKTREE_LEFTOVER_SEEN_REQUIRED");
    }

    assert_eq!(snapshot_dir(&dir), before, "folder must remain byte-identical");
}

#[tokio::test(flavor = "multi_thread")]
async fn t04_remove_after_folder_mutated_is_refused_and_preserves_changes() {
    let srv = start("t04").await;
    let repo = init_repo("t04").await;
    let dir = make_member_worktree(&srv, &repo, "s4", "t4").await;
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s4", "t4")]));

    // Case 1: write a new file after inspect.
    let (st1, inspect1) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st1, 200);
    let seen1 = inspect1["report"]["seen"].as_str().unwrap().to_string();

    fs::write(dir.join("added-later.txt"), "fresh work\n").unwrap();
    let expected_after_add = snapshot_dir(&dir);

    let (rm1, rm_body1) = srv.post("remove", json!({ "path": dir, "seen": seen1 })).await;
    assert_eq!(rm1, 409, "body={rm_body1}");
    assert_eq!(rm_body1["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
    assert_ne!(rm_body1["entry"]["state"], "removed");
    assert_eq!(snapshot_dir(&dir), expected_after_add, "new file and all other bytes must stay intact");

    // Case 2: modify a single byte of an existing file after a fresh inspect.
    let (st2, inspect2) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st2, 200);
    let seen2 = inspect2["report"]["seen"].as_str().unwrap().to_string();

    let mut bytes = fs::read(dir.join("a.txt")).unwrap();
    bytes[0] = b'H';
    fs::write(dir.join("a.txt"), &bytes).unwrap();
    let expected_after_edit = snapshot_dir(&dir);

    let (rm2, rm_body2) = srv.post("remove", json!({ "path": dir, "seen": seen2 })).await;
    assert_eq!(rm2, 409, "body={rm_body2}");
    assert_eq!(rm_body2["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
    assert_ne!(rm_body2["entry"]["state"], "removed");
    assert_eq!(snapshot_dir(&dir), expected_after_edit, "modified byte and all other bytes must stay intact");
}

#[tokio::test(flavor = "multi_thread")]
async fn t05_remove_deletes_folder_keeps_member_branch_and_returns_refreshed_entry() {
    let srv = start("t05").await;
    let repo = init_repo("t05").await;
    let dir = make_member_worktree(&srv, &repo, "s5", "t5").await;
    fs::write(dir.join("member-commit.txt"), "committed\n").unwrap();
    run_git(&dir, &["add", "-A"]).await;
    run_git(&dir, &["commit", "-q", "-m", "member work"]).await;
    let repo_a_before = fs::read(repo.join("a.txt")).unwrap();

    write_list(&srv.data, json!([member_entry(&dir, &repo, "s5", "t5")]));

    let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st_i, 200, "body={inspect_body}");
    let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

    let (st_r, remove_body) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
    assert_eq!(st_r, 200, "body={remove_body}");
    assert_eq!(remove_body["ok"], true);
    assert!(remove_body["rest"].is_null(), "body={remove_body}");
    assert!(!dir.exists(), "worktree folder should be deleted");

    // Member branch must remain in the project repo.
    let branches = run_git(&repo, &["branch", "--list", "agentoffice/t5"]).await;
    assert!(branches.contains("agentoffice/t5"), "member branch disappeared: {branches:?}");
    assert_eq!(fs::read(repo.join("a.txt")).unwrap(), repo_a_before, "project repo working file changed");

    // Returned entry must match the entry re-read from the list.
    let (st_l, list_body) = srv.get().await;
    assert_eq!(st_l, 200);
    assert_eq!(remove_body["entry"], list_body["entries"][0]);
    assert_eq!(remove_body["entry"]["state"], "removed");
    assert_eq!(remove_body["entry"]["stillRegistered"], false);
    assert_eq!(remove_body["entry"]["stillOver"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn t06_unseen_report_has_null_seen_and_cannot_be_removed() {
    let srv = start("t06").await;
    let repo = init_repo("t06").await;
    let gone_path = srv.data.join("worktrees").join("s6").join("t6-gone");
    let missing_repo = srv.data.join("not-plugged-in-repo");

    // Folder is gone and its repository is unreachable -> look cannot see its registration -> seen is None.
    write_list(
        &srv.data,
        json!([{
            "path": gone_path,
            "session": "s6",
            "thread": "t6-gone",
            "repository": missing_repo,
            "why": "数据库里没有它的对话",
            "foundAt": 1700000000000_i64,
            "state": "gone",
            "stillRegistered": true
        }]),
    );

    let (st_i, inspect_body) = srv.post("inspect", json!({ "path": gone_path })).await;
    assert_eq!(st_i, 200, "body={inspect_body}");
    assert!(inspect_body["report"]["seen"].is_null(), "body={inspect_body}");
    assert!(inspect_body["report"]["files"].is_null(), "body={inspect_body}");
    assert!(inspect_body["report"]["bytes"].is_null(), "body={inspect_body}");

    // Without seen -> 400.
    let (st_r1, body_r1) = srv.post("remove", json!({ "path": gone_path })).await;
    assert_eq!(st_r1, 400, "body={body_r1}");
    assert_eq!(body_r1["code"], "WORKTREE_LEFTOVER_SEEN_REQUIRED");

    // With another 64-hex digest -> refused by kernel (409).
    let (st_r2, body_r2) = srv.post("remove", json!({ "path": gone_path, "seen": "b".repeat(64) })).await;
    assert_eq!(st_r2, 409, "body={body_r2}");
    assert_eq!(body_r2["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");

    // Also verify a real folder refuses a mismatched 64-hex digest and stays byte-identical.
    let real_dir = make_member_worktree(&srv, &repo, "s6", "t6-real").await;
    write_list(&srv.data, json!([member_entry(&real_dir, &repo, "s6", "t6-real")]));
    let before = snapshot_dir(&real_dir);
    let (st_r3, body_r3) = srv.post("remove", json!({ "path": real_dir, "seen": "c".repeat(64) })).await;
    assert_eq!(st_r3, 409, "body={body_r3}");
    assert_eq!(body_r3["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
    assert_eq!(snapshot_dir(&real_dir), before, "folder must stay unchanged on wrong seen");
}

#[tokio::test(flavor = "multi_thread")]
async fn t07_entry_under_way_refuses_inspect_409_and_remove_409() {
    let srv = start("t07").await;
    let repo = init_repo("t07").await;
    let dir = make_member_worktree(&srv, &repo, "s7", "t7").await;

    let run_id = "busyrun1234567890a";
    let lock_path = srv.data.join(format!("worktree-leftovers.{run_id}.lock"));
    let lock_file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock_path).unwrap();
    lock_file.try_lock().unwrap();

    write_list(
        &srv.data,
        json!([{
            "path": dir,
            "session": "s7",
            "thread": "t7",
            "repository": repo.as_path(),
            "why": "数据库里没有它的对话",
            "foundAt": 1700000000000_i64,
            "state": "removing",
            "run": run_id
        }]),
    );
    let before = snapshot_dir(&dir);

    let (st_i, body_i) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st_i, 409, "body={body_i}");
    assert_eq!(body_i["code"], "WORKTREE_LEFTOVER_BUSY");

    let (st_r, body_r) = srv.post("remove", json!({ "path": dir, "seen": "d".repeat(64) })).await;
    assert_eq!(st_r, 409, "body={body_r}");
    assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
    assert_eq!(body_r["entry"]["underWay"], true);
    assert_eq!(snapshot_dir(&dir), before, "folder must stay unchanged while under way");

    drop(lock_file);
}

#[tokio::test(flavor = "multi_thread")]
async fn t08_whole_session_directory_is_refused_and_left_unchanged() {
    let srv = start("t08").await;
    let repo = init_repo("t08").await;
    let member_dir = make_member_worktree(&srv, &repo, "s8", "t8").await;
    let session_dir = member_dir.parent().unwrap().to_path_buf();

    write_list(
        &srv.data,
        json!([{
            "path": session_dir,
            "session": "s8",
            "why": "测试整个对话目录",
            "foundAt": 1700000000000_i64,
            "state": "left"
        }]),
    );
    let before = snapshot_dir(&session_dir);

    let (st_i, inspect_body) = srv.post("inspect", json!({ "path": session_dir })).await;
    assert_eq!(st_i, 200, "body={inspect_body}");
    let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

    let (st_r, body_r) = srv.post("remove", json!({ "path": session_dir, "seen": seen })).await;
    assert_eq!(st_r, 409, "body={body_r}");
    assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
    assert!(body_r["error"].as_str().unwrap().contains("整个对话的目录"), "body={body_r}");
    assert_eq!(snapshot_dir(&session_dir), before, "session directory must stay unchanged");
}

#[tokio::test(flavor = "multi_thread")]
async fn t09_remove_does_not_follow_link_or_junction_outside_worktree() {
    let srv = start("t09").await;
    let repo = init_repo("t09").await;
    let dir = make_member_worktree(&srv, &repo, "s9", "t9").await;

    let outside = test_dir("wt-leftovers-act-t09-outside");
    fs::write(outside.join("secret.txt"), "precious outside content\n").unwrap();
    let before_outside = snapshot_dir(&outside);

    dir_link(&dir.join("link-out"), &outside);
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s9", "t9")]));

    let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st_i, 200, "body={inspect_body}");
    let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

    let (st_r, remove_body) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
    assert_eq!(st_r, 200, "body={remove_body}");
    assert!(!dir.exists(), "worktree folder should be deleted");
    assert_eq!(snapshot_dir(&outside), before_outside, "outside link target must remain byte-identical");
}

#[tokio::test(flavor = "multi_thread")]
async fn t10_half_deleted_candidate_via_routes_inspect_and_remove() {
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let srv = start("t10").await;
    let repo = init_repo("t10").await;
    let scratch = std::env::temp_dir().join(format!("agentoffice-run-wp1ui2a-route-{}", util::uuid_prefix(12)));
    let _cleanup = Cleanup(scratch.clone());
    fs::create_dir_all(&scratch).unwrap();
    let checkout = scratch.join("checkout");
    let going = scratch.join(format!("checkout{}", crate::worktree::leftovers::GOING));
    run_git(&repo, &["worktree", "add", "--detach", &checkout.to_string_lossy(), "HEAD"]).await;
    fs::write(checkout.join("half.txt"), "part left\n").unwrap();
    fs::rename(&checkout, &going).unwrap();

    write_list(
        &srv.data,
        json!([{
            "path": checkout,
            "nowAt": going,
            "repository": repo.as_path(),
            "why": "候选目录上次删到一半停下了",
            "foundAt": 1700000000000_i64,
            "state": "half",
            "touched": true
        }]),
    );

    let (st_i, inspect_body) = srv.post("inspect", json!({ "path": checkout })).await;
    assert_eq!(st_i, 200, "body={inspect_body}");
    let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

    let (st_r, remove_body) = srv.post("remove", json!({ "path": checkout, "seen": seen })).await;
    assert_eq!(st_r, 200, "body={remove_body}");
    assert_eq!(remove_body["ok"], true);
    assert!(remove_body["rest"].is_null(), "body={remove_body}");
    assert!(!going.exists(), "checkout.deleting should be deleted");
    assert!(!scratch.exists(), "empty scratch parent should be deleted");
    assert_eq!(remove_body["entry"]["state"], "removed");
    assert!(remove_body["entry"]["nowAt"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn t11_report_files_and_bytes_match_actual_when_whole_and_null_when_incomplete() {
    let srv = start("t11").await;
    let repo = init_repo("t11").await;
    let dir = make_member_worktree(&srv, &repo, "s11", "t11").await;
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/one.bin"), [1u8; 17]).unwrap();
    fs::write(dir.join("two.txt"), "abcdef").unwrap();
    let (expected_files, expected_bytes) = count_regular_files(&dir);

    let missing_path = srv.data.join("worktrees").join("s11").join("t11-gone");
    write_list(
        &srv.data,
        json!([
            member_entry(&dir, &repo, "s11", "t11"),
            {
                "path": missing_path,
                "session": "s11",
                "thread": "t11-gone",
                "why": "数据库里没有它的对话",
                "foundAt": 1700000000000_i64,
                "state": "gone",
                "stillRegistered": true
            }
        ]),
    );

    let (st_whole, whole_body) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st_whole, 200, "body={whole_body}");
    assert!(whole_body["report"]["seen"].is_string());
    assert_eq!(whole_body["report"]["files"].as_u64(), Some(expected_files as u64));
    assert_eq!(whole_body["report"]["bytes"].as_u64(), Some(expected_bytes));

    let (st_inc, inc_body) = srv.post("inspect", json!({ "path": missing_path })).await;
    assert_eq!(st_inc, 200, "body={inc_body}");
    assert!(inc_body["report"]["seen"].is_null(), "body={inc_body}");
    assert!(inc_body["report"]["files"].is_null(), "body={inc_body}");
    assert!(inc_body["report"]["bytes"].is_null(), "body={inc_body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn t12_inspect_and_remove_without_token_return_401() {
    let srv = start("t12").await;
    let (st_i, _) = srv.post_without_token("inspect", json!({ "path": "/any" })).await;
    assert_eq!(st_i, 401);
    let (st_r, _) = srv.post_without_token("remove", json!({ "path": "/any", "seen": "0".repeat(64) })).await;
    assert_eq!(st_r, 401);
}

fn flip_ascii_case(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                c.to_ascii_uppercase()
            } else if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn t13_lookup_key_variants_and_invalid_path_shapes() {
    let srv = start("t13").await;
    let repo = init_repo("t13").await;
    let dir = make_member_worktree(&srv, &repo, "s13", "t13").await;
    fs::write(dir.join("keep.txt"), "listed bytes\n").unwrap();

    let outside = test_dir("wt-leftovers-act-t13-outside");
    fs::write(outside.join("outside.txt"), "outside bytes\n").unwrap();

    write_list(&srv.data, json!([member_entry(&dir, &repo, "s13", "t13")]));
    let (list_status, list_body) = srv.get().await;
    assert_eq!(list_status, 200);
    let listed_path = list_body["entries"][0]["path"].as_str().unwrap().to_string();

    let before_dir = snapshot_dir(&dir);
    let before_outside = snapshot_dir(&outside);

    let dir_str = dir.to_string_lossy().into_owned();
    let parent = dir.parent().unwrap();
    let leaf = dir.file_name().unwrap().to_string_lossy().into_owned();
    let worktrees_root = parent.parent().unwrap();
    let session = parent.file_name().unwrap().to_string_lossy().into_owned();

    let flipped = flip_ascii_case(&dir_str);
    let trailing_slash = format!("{dir_str}/");
    let trailing_backslash = format!("{dir_str}\\");
    let with_dot_mid = format!("{}/./{leaf}", parent.display());
    let with_dot_end = format!("{dir_str}/.");
    let with_dotdot_mid = format!("{}/{leaf}/../{leaf}", parent.display());
    let mixed_sep = format!("{}/{session}\\{leaf}", worktrees_root.display());

    type Cases = Vec<(&'static str, String)>;

    // Variants that resolve to the same entry on every platform (`.` / `..` / trailing `/` are normalized by `own_key`).
    let mut expect_hit: Cases =
        vec![("trailing /", trailing_slash), ("mid .", with_dot_mid), ("end .", with_dot_end), ("mid ..", with_dotdot_mid)];
    let mut expect_miss: Cases =
        vec![("relative path", format!("worktrees/{session}/{leaf}")), ("64 KiB path", format!("{}/{}", dir_str, "a".repeat(64 * 1024)))];

    // On Windows: `own_key` folds ASCII case, treats `\` as a path separator, and `plain()` strips `\\?\`.
    // On Unix: `own_key` preserves exact case on the leaf component, and `\` is a literal filename character rather than a separator.
    let (platform_hit, platform_miss): (Cases, Cases) = {
        #[cfg(windows)]
        {
            let verbatim = if dir_str.starts_with(r"\\?\") { dir_str.clone() } else { format!(r"\\?\{dir_str}") };
            (
                vec![
                    ("case flipped (windows)", flipped),
                    ("trailing \\ (windows)", trailing_backslash),
                    ("mixed / and \\ (windows)", mixed_sep),
                    ("\\\\?\\ prefix (windows)", verbatim),
                ],
                Vec::new(),
            )
        }
        #[cfg(unix)]
        {
            (
                Vec::new(),
                vec![("case flipped (unix)", flipped), ("trailing \\ (unix)", trailing_backslash), ("mixed / and \\ (unix)", mixed_sep)],
            )
        }
    };
    expect_hit.extend(platform_hit);
    expect_miss.extend(platform_miss);

    for (label, candidate) in expect_hit {
        let (status, body) = srv.post("inspect", json!({ "path": candidate })).await;
        assert_ne!(status, 500, "{label}: unexpected 500 body={body}");
        assert_eq!(status, 200, "{label}: expected 200 body={body}");
        assert_eq!(body["entry"]["path"].as_str(), Some(listed_path.as_str()), "{label}: entry.path mismatch");
    }

    for (label, candidate) in expect_miss {
        let (status, body) = srv.post("inspect", json!({ "path": candidate })).await;
        assert_ne!(status, 500, "{label}: unexpected 500 body={body}");
        assert_eq!(status, 404, "{label}: expected 404 body={body}");
        assert_eq!(body["code"], "WORKTREE_LEFTOVER_NOT_FOUND", "{label}: body={body}");
    }

    for (label, payload) in [
        ("empty string", json!({ "path": "" })),
        ("whitespace only", json!({ "path": "   \t\n " })),
        ("number", json!({ "path": 42 })),
        ("array", json!({ "path": ["/tmp/x"] })),
        ("object", json!({ "path": { "p": "/tmp/x" } })),
    ] {
        let (status, body) = srv.post("inspect", payload).await;
        assert_ne!(status, 500, "{label}: unexpected 500 body={body}");
        assert_eq!(status, 400, "{label}: expected 400 body={body}");
        assert_eq!(body["code"], "WORKTREE_LEFTOVER_INVALID", "{label}: body={body}");
    }

    assert_snapshot_eq(&before_dir, &snapshot_dir(&dir), "listed folder during t13");
    assert_snapshot_eq(&before_outside, &snapshot_dir(&outside), "outside folder during t13");
}

#[tokio::test(flavor = "multi_thread")]
async fn t14_neighbors_parent_child_and_same_prefix_sibling_return_404() {
    let srv = start("t14").await;
    let repo = init_repo("t14").await;
    let dir_a = make_member_worktree(&srv, &repo, "s14", "t14").await;
    let parent = dir_a.parent().unwrap().to_path_buf();
    let child_sub = dir_a.join("sub");
    fs::create_dir_all(&child_sub).unwrap();
    fs::write(child_sub.join("child.txt"), "inside sub\n").unwrap();

    let sibling_a2 = parent.join("t142");
    fs::create_dir_all(&sibling_a2).unwrap();
    fs::write(sibling_a2.join("sibling.txt"), "same-prefix sibling\n").unwrap();

    write_list(&srv.data, json!([member_entry(&dir_a, &repo, "s14", "t14")]));

    let before_a = snapshot_dir(&dir_a);
    let before_sub = snapshot_dir(&child_sub);
    let before_a2 = snapshot_dir(&sibling_a2);
    let fake_seen = "a".repeat(64);

    for (label, target) in [("parent", parent.as_path()), ("child A/sub", child_sub.as_path()), ("sibling A2", sibling_a2.as_path())] {
        let (st_i, body_i) = srv.post("inspect", json!({ "path": target })).await;
        assert_eq!(st_i, 404, "inspect {label}: body={body_i}");
        assert_eq!(body_i["code"], "WORKTREE_LEFTOVER_NOT_FOUND", "inspect {label}: body={body_i}");

        let (st_r, body_r) = srv.post("remove", json!({ "path": target, "seen": fake_seen })).await;
        assert_eq!(st_r, 404, "remove {label}: body={body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_FOUND", "remove {label}: body={body_r}");
    }

    assert_snapshot_eq(&before_a, &snapshot_dir(&dir_a), "A during t14");
    assert_snapshot_eq(&before_sub, &snapshot_dir(&child_sub), "A/sub during t14");
    assert_snapshot_eq(&before_a2, &snapshot_dir(&sibling_a2), "A2 during t14");
}

#[tokio::test(flavor = "multi_thread")]
async fn t15_concurrent_double_remove_allows_exactly_one_and_refuses_other() {
    let srv = start("t15").await;
    let repo = init_repo("t15").await;
    let dir = make_member_worktree(&srv, &repo, "s15", "t15").await;
    let bystander = test_dir("wt-leftovers-act-t15-bystander");
    fs::write(bystander.join("untouched.txt"), "stay intact\n").unwrap();
    let before_bystander = snapshot_dir(&bystander);

    write_list(&srv.data, json!([member_entry(&dir, &repo, "s15", "t15")]));

    let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st_i, 200, "body={inspect_body}");
    let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

    let ((st1, body1), (st2, body2)) =
        tokio::join!(srv.post("remove", json!({ "path": dir, "seen": seen })), srv.post("remove", json!({ "path": dir, "seen": seen })),);

    assert_ne!(st1, 500, "first remove 500: body={body1}");
    assert_ne!(st2, 500, "second remove 500: body={body2}");
    let mut results = vec![(st1, body1), (st2, body2)];
    results.sort_by_key(|(st, _)| *st);
    assert_eq!(results[0].0, 200, "expected one 200: results={results:?}");
    assert_eq!(results[0].1["ok"], true, "200 body={}", results[0].1);
    assert_eq!(results[1].0, 409, "expected one 409: results={results:?}");
    assert_eq!(results[1].1["code"], "WORKTREE_LEFTOVER_NOT_REMOVED", "409 body={}", results[1].1);

    assert!(!dir.exists(), "worktree folder should be removed");
    let (st_l, list_body) = srv.get().await;
    assert_eq!(st_l, 200);
    assert_eq!(list_body["entries"][0]["state"], "removed");
    assert_eq!(list_body["entries"][0]["underWay"], false);
    assert_snapshot_eq(&before_bystander, &snapshot_dir(&bystander), "bystander during t15");
}

#[tokio::test(flavor = "multi_thread")]
async fn t16_remove_refuses_five_post_inspect_mutations_and_keeps_disk_intact() {
    // Subcase 1: delete a file after inspect.
    {
        let srv = start("t16-del").await;
        let repo = init_repo("t16-del").await;
        let dir = make_member_worktree(&srv, &repo, "s16-1", "t16-1").await;
        fs::write(dir.join("victim.txt"), "will be removed\n").unwrap();
        write_list(&srv.data, json!([member_entry(&dir, &repo, "s16-1", "t16-1")]));

        let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
        assert_eq!(st_i, 200, "body={inspect_body}");
        let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

        fs::remove_file(dir.join("victim.txt")).unwrap();
        let expected = snapshot_dir(&dir);

        let (st_r, body_r) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
        assert_eq!(st_r, 409, "subcase 1 body={body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
        assert_ne!(body_r["entry"]["state"], "removed");
        assert_snapshot_eq(&expected, &snapshot_dir(&dir), "t16 subcase 1 (delete file)");
    }

    // Subcase 2: change only a file's mtime without changing its bytes.
    {
        let srv = start("t16-mtime").await;
        let repo = init_repo("t16-mtime").await;
        let dir = make_member_worktree(&srv, &repo, "s16-2", "t16-2").await;
        write_list(&srv.data, json!([member_entry(&dir, &repo, "s16-2", "t16-2")]));

        let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
        assert_eq!(st_i, 200, "body={inspect_body}");
        let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

        let target = dir.join("a.txt");
        let orig_bytes = fs::read(&target).unwrap();
        let orig_mtime = fs::metadata(&target).unwrap().modified().unwrap();
        let shifted = orig_mtime - std::time::Duration::from_secs(60);
        OpenOptions::new().write(true).open(&target).unwrap().set_modified(shifted).unwrap();
        assert_eq!(fs::read(&target).unwrap(), orig_bytes);
        assert_ne!(fs::metadata(&target).unwrap().modified().unwrap(), orig_mtime);
        let expected = snapshot_dir(&dir);

        let (st_r, body_r) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
        assert_eq!(st_r, 409, "subcase 2 body={body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
        assert_ne!(body_r["entry"]["state"], "removed");
        assert_snapshot_eq(&expected, &snapshot_dir(&dir), "t16 subcase 2 (mtime only)");
    }

    // Subcase 3: replace a file with a directory of the same name.
    {
        let srv = start("t16-file2dir").await;
        let repo = init_repo("t16-file2dir").await;
        let dir = make_member_worktree(&srv, &repo, "s16-3", "t16-3").await;
        fs::write(dir.join("swap"), "plain file\n").unwrap();
        write_list(&srv.data, json!([member_entry(&dir, &repo, "s16-3", "t16-3")]));

        let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
        assert_eq!(st_i, 200, "body={inspect_body}");
        let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

        fs::remove_file(dir.join("swap")).unwrap();
        fs::create_dir(dir.join("swap")).unwrap();
        fs::write(dir.join("swap/nested.txt"), "inside swapped dir\n").unwrap();
        let expected = snapshot_dir(&dir);

        let (st_r, body_r) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
        assert_eq!(st_r, 409, "subcase 3 body={body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
        assert_ne!(body_r["entry"]["state"], "removed");
        assert_snapshot_eq(&expected, &snapshot_dir(&dir), "t16 subcase 3 (file -> dir)");
    }

    // Subcase 4: replace the entire folder with a different folder of the same name.
    {
        let srv = start("t16-swapdir").await;
        let repo = init_repo("t16-swapdir").await;
        let dir = make_member_worktree(&srv, &repo, "s16-4", "t16-4").await;
        write_list(&srv.data, json!([member_entry(&dir, &repo, "s16-4", "t16-4")]));

        let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
        assert_eq!(st_i, 200, "body={inspect_body}");
        let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

        fs::remove_dir_all(&dir).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("replacement.txt"), "different folder content\n").unwrap();
        let expected = snapshot_dir(&dir);

        let (st_r, body_r) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
        assert_eq!(st_r, 409, "subcase 4 body={body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
        assert_ne!(body_r["entry"]["state"], "removed");
        assert_snapshot_eq(&expected, &snapshot_dir(&dir), "t16 subcase 4 (whole folder replaced)");
    }

    // Subcase 5: replace the entire folder with a junction (Windows) or symlink (Unix) to an outside directory.
    {
        let srv = start("t16-link").await;
        let repo = init_repo("t16-link").await;
        let dir = make_member_worktree(&srv, &repo, "s16-5", "t16-5").await;
        let outside = test_dir("wt-leftovers-act-t16-5-outside");
        fs::write(outside.join("precious.txt"), "outside must stay intact\n").unwrap();
        let before_outside = snapshot_dir(&outside);

        write_list(&srv.data, json!([member_entry(&dir, &repo, "s16-5", "t16-5")]));

        let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
        assert_eq!(st_i, 200, "body={inspect_body}");
        let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

        fs::remove_dir_all(&dir).unwrap();
        dir_link(&dir, &outside);
        let parent = dir.parent().unwrap();
        let expected_parent = snapshot_dir(parent);

        let (st_r, body_r) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
        assert_eq!(st_r, 409, "subcase 5 body={body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
        assert_ne!(body_r["entry"]["state"], "removed");
        assert!(fs::symlink_metadata(&dir).unwrap().is_symlink(), "link at worktree path must remain");
        assert_snapshot_eq(&expected_parent, &snapshot_dir(parent), "t16 subcase 5 (parent containing link)");
        assert_snapshot_eq(&before_outside, &snapshot_dir(&outside), "t16 subcase 5 (outside target)");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn t17_remove_entry_a_with_entry_b_seen_returns_409_and_keeps_both_intact() {
    let srv = start("t17").await;
    let repo = init_repo("t17").await;
    let dir_a = make_member_worktree(&srv, &repo, "s17", "t17-a").await;
    let dir_b = make_member_worktree(&srv, &repo, "s17", "t17-b").await;
    fs::write(dir_a.join("only-a.txt"), "entry a bytes\n").unwrap();
    fs::write(dir_b.join("only-b.txt"), "entry b bytes\n").unwrap();

    write_list(&srv.data, json!([member_entry(&dir_a, &repo, "s17", "t17-a"), member_entry(&dir_b, &repo, "s17", "t17-b")]));

    let before_a = snapshot_dir(&dir_a);
    let before_b = snapshot_dir(&dir_b);

    let (st_i, inspect_b) = srv.post("inspect", json!({ "path": dir_b })).await;
    assert_eq!(st_i, 200, "body={inspect_b}");
    let seen_b = inspect_b["report"]["seen"].as_str().unwrap().to_string();

    let (st_r, body_r) = srv.post("remove", json!({ "path": dir_a, "seen": seen_b })).await;
    assert_eq!(st_r, 409, "body={body_r}");
    assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
    assert_ne!(body_r["entry"]["state"], "removed");

    assert_snapshot_eq(&before_a, &snapshot_dir(&dir_a), "entry A during t17");
    assert_snapshot_eq(&before_b, &snapshot_dir(&dir_b), "entry B during t17");
}

#[tokio::test(flavor = "multi_thread")]
async fn t18_unreadable_subdir_keeps_seen_but_returns_null_files_and_bytes() {
    let srv = start("t18").await;
    let repo = init_repo("t18").await;
    let dir = make_member_worktree(&srv, &repo, "s18", "t18").await;
    fs::write(dir.join("visible-1.txt"), "hello visible\n").unwrap();
    fs::write(dir.join("visible-2.bin"), [7u8; 23]).unwrap();
    let sealed = dir.join("sealed-sub");
    fs::create_dir(&sealed).unwrap();
    fs::write(sealed.join("hidden.txt"), "inside unreadable subdir\n").unwrap();

    write_list(&srv.data, json!([member_entry(&dir, &repo, "s18", "t18")]));
    let before = snapshot_dir(&dir);

    let guard = util::NoEntry::new(&sealed);
    let (status, body) = srv.post("inspect", json!({ "path": dir })).await;
    drop(guard);

    assert_eq!(status, 200, "body={body}");
    let unclear = body["report"]["unclear"].as_array().expect("unclear should be an array");
    assert!(unclear.iter().any(|v| v.as_str().is_some_and(|s| s.contains("sealed-sub"))), "unclear should mention sealed-sub: body={body}");
    let seen = body["report"]["seen"].as_str().expect("seen should still be present");
    assert_eq!(seen.len(), 64, "seen={seen}");
    assert!(seen.bytes().all(|b| b.is_ascii_hexdigit()), "seen={seen}");
    assert!(body["report"]["files"].is_null(), "files must be null when subdir is unreadable: body={body}");
    assert!(body["report"]["bytes"].is_null(), "bytes must be null when subdir is unreadable: body={body}");

    assert_snapshot_eq(&before, &snapshot_dir(&dir), "worktree folder during t18");
}

#[tokio::test(flavor = "multi_thread")]
async fn t19_remove_broadcasts_updated_after_disk() {
    let srv = start("t19").await;
    let repo = init_repo("t19").await;
    let dir = make_member_worktree(&srv, &repo, "s19", "t19").await;
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s19", "t19")]));

    let (st_i, inspect) = srv.post("inspect", json!({ "path": dir })).await;
    assert_eq!(st_i, 200, "body={inspect}");
    let seen = inspect["report"]["seen"].as_str().unwrap().to_string();

    let mut rx = srv.state.hub.tap_for_test();
    let (st_r, body_r) = srv.post("remove", json!({ "path": dir, "seen": seen })).await;
    assert_eq!(st_r, 200, "body={body_r}");

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if ev["type"] == "WORKTREE_LEFTOVERS_UPDATED" {
            assert_eq!(ev, json!({ "type": "WORKTREE_LEFTOVERS_UPDATED" }));
            events.push(ev);
        }
    }
    assert!(!events.is_empty(), "expected WORKTREE_LEFTOVERS_UPDATED after remove");
    let entries = crate::worktree::list::List::of(&srv.data).entries().unwrap();
    assert_eq!(entries[0].state, crate::worktree::list::State::Removed);
}

#[tokio::test(flavor = "multi_thread")]
async fn t20_delete_session_keeping_leftover_broadcasts_updated() {
    let srv = start("t20").await;
    let repo = init_repo("t20").await;
    let ws = repo.to_string_lossy().into_owned();
    let s1 = srv.state.db.call(move |conn| crate::repo::ensure_default_session(conn, &ws, "claude")).await.unwrap();
    let sid = s1["id"].as_str().unwrap().to_string();
    let ws2 = repo.to_string_lossy().into_owned();
    srv.state
        .db
        .call(move |conn| {
            crate::repo::create_session(
                conn,
                crate::repo::NewSession {
                    title: Some("second".into()),
                    workspace_path: None,
                    supervisor_agent_id: None,
                    require_plan_approval: None,
                },
                &ws2,
                "claude",
            )
        })
        .await
        .unwrap();

    // Create a member worktree and quarantine it so delete_session keeps it and writes it to the leftovers list.
    let dir = make_member_worktree(&srv, &repo, &sid, "t20").await;
    let worktrees = Worktrees::new(&srv.data);
    crate::worktree_quarantine::bind_database(&srv.state);
    let target = crate::worktree_quarantine::Target {
        path: dir.clone(),
        workspace_path: repo.to_path_buf(),
        branch_name: Some("agentoffice/t20".into()),
        thread_id: Some("t20".into()),
    };
    assert!(worktrees.quarantine(&target, crate::worktree_quarantine::Kind::Shutdown, "测试隔离", &[]).await);

    let resp1 = srv.client.delete(format!("{}/api/sessions/{sid}", srv.base)).bearer_auth(srv.state.access.token()).send().await.unwrap();
    let status1 = resp1.status().as_u16();
    let body1: Value = serde_json::from_str(&resp1.text().await.unwrap()).unwrap_or(Value::Null);
    assert_eq!(status1, 409, "body1={body1}");
    let seen = body1["seen"].as_str().expect("seen digest from SESSION_HAS_WORK");

    let mut rx = srv.state.hub.tap_for_test();
    let resp = srv
        .client
        .delete(format!("{}/api/sessions/{sid}?discard={seen}", srv.base))
        .bearer_auth(srv.state.access.token())
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap_or(Value::Null);
    assert_eq!(status, 200, "body={body}");

    let mut count = 0usize;
    while let Ok(ev) = rx.try_recv() {
        if ev["type"] == "WORKTREE_LEFTOVERS_UPDATED" {
            assert_eq!(ev, json!({ "type": "WORKTREE_LEFTOVERS_UPDATED" }));
            count += 1;
        }
    }
    assert!(count >= 1, "expected WORKTREE_LEFTOVERS_UPDATED when delete_session writes kept folder to leftovers list");
    let entries = crate::worktree::list::List::of(&srv.data).entries().unwrap();
    assert!(entries.iter().any(|e| e.session.as_deref() == Some(sid.as_str())), "entries={entries:?}");
}
