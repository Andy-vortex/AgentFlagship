//! Route-level tests for `POST /api/worktree-leftovers/strike-out`, three-state `quarantined`,
//! and `notRemovableHere` parity with `remove`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::{Value, json};

use crate::server::{AppState, Hub, Shared};
use crate::util::{self, TestDir, test_dir};
use crate::worktree::list::FILE;
use crate::worktree::{Worktrees, git};
use crate::worktree_quarantine::{Kind, Target};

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
    let data = test_dir(&format!("wt-leftovers-so-{label}"));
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
    let dir = test_dir(&format!("wt-leftovers-so-repo-{label}"));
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

fn member_entry(path: &Path, repo: &Path, session: &str, thread: &str, state: &str) -> Value {
    json!({
        "path": path,
        "session": session,
        "thread": thread,
        "repository": repo,
        "why": "数据库里没有它的对话",
        "foundAt": 1700000000000_i64,
        "state": state
    })
}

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

#[tokio::test]
async fn s01_lookup_key_variants_neighbors_and_bad_requests() {
    let srv = start("s01").await;
    let repo = init_repo("s01").await;

    // 401 without token
    let (st_unauth, _) = srv.post_without_token("strike-out", json!({ "path": "/any" })).await;
    assert_eq!(st_unauth, 401);

    // Build a real member folder, then delete it and prune so strike-out succeeds when hit.
    let dir = make_member_worktree(&srv, &repo, "s01", "t01").await;
    let parent = dir.parent().unwrap().to_path_buf();
    let leaf = dir.file_name().unwrap().to_string_lossy().into_owned();
    let worktrees_root = parent.parent().unwrap().to_path_buf();
    let session = parent.file_name().unwrap().to_string_lossy().into_owned();
    fs::remove_dir_all(&dir).unwrap();
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;

    // Neighbor folders on disk to prove 404 never touches them.
    let sibling = parent.join("t012");
    fs::create_dir_all(&sibling).unwrap();
    fs::write(sibling.join("keep.txt"), "sibling\n").unwrap();
    let before_sibling = snapshot_dir(&sibling);

    let dir_str = dir.to_string_lossy().into_owned();
    let flipped = flip_ascii_case(&dir_str);
    let trailing_slash = format!("{dir_str}/");
    let trailing_backslash = format!("{dir_str}\\");
    let with_dot_mid = format!("{}/./{leaf}", parent.display());
    let with_dot_end = format!("{dir_str}/.");
    let with_dotdot_mid = format!("{}/{leaf}/../{leaf}", parent.display());
    let mixed_sep = format!("{}/{session}\\{leaf}", worktrees_root.display());

    type Cases = Vec<(&'static str, String)>;
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut expect_hit: Cases =
        vec![("trailing /", trailing_slash), ("mid .", with_dot_mid), ("end .", with_dot_end), ("mid ..", with_dotdot_mid)];
    #[cfg_attr(windows, allow(unused_mut))]
    let mut expect_miss: Cases = vec![
        ("parent", parent.to_string_lossy().into_owned()),
        ("child", dir.join("sub").to_string_lossy().into_owned()),
        ("same-prefix sibling", sibling.to_string_lossy().into_owned()),
        ("relative path", format!("worktrees/{session}/{leaf}")),
    ];

    #[cfg(windows)]
    {
        let verbatim = if dir_str.starts_with(r"\\?\") { dir_str.clone() } else { format!(r"\\?\{dir_str}") };
        expect_hit.extend([
            ("case flipped (windows)", flipped),
            ("trailing \\ (windows)", trailing_backslash),
            ("mixed / and \\ (windows)", mixed_sep),
            ("\\\\?\\ prefix (windows)", verbatim),
        ]);
    }
    #[cfg(unix)]
    {
        expect_miss.extend([
            ("case flipped (unix)", flipped),
            ("trailing \\ (unix)", trailing_backslash),
            ("mixed / and \\ (unix)", mixed_sep),
        ]);
    }

    // Check misses and bad payloads leave list and disk untouched.
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s01", "t01", "gone")]));
    let before_list = fs::read(srv.data.join(FILE)).unwrap();

    for (label, candidate) in &expect_miss {
        let (st, body) = srv.post("strike-out", json!({ "path": candidate })).await;
        assert_eq!(st, 404, "{label}: body={body}");
        assert_eq!(body["code"], "WORKTREE_LEFTOVER_NOT_FOUND", "{label}: body={body}");
    }

    for (label, payload) in [
        ("missing path", json!({})),
        ("null path", json!({ "path": Value::Null })),
        ("empty string", json!({ "path": "" })),
        ("whitespace only", json!({ "path": "   \t\n " })),
        ("number", json!({ "path": 42 })),
        ("array", json!({ "path": ["/tmp/x"] })),
        ("object", json!({ "path": { "p": "/tmp/x" } })),
        ("extra field", json!({ "path": dir_str, "extra": 1 })),
        ("extra seen field", json!({ "path": dir_str, "seen": "a".repeat(64) })),
    ] {
        let (st, body) = srv.post("strike-out", payload).await;
        assert_eq!(st, 400, "{label}: body={body}");
        assert_eq!(body["code"], "WORKTREE_LEFTOVER_INVALID", "{label}: body={body}");
    }

    assert_eq!(fs::read(srv.data.join(FILE)).unwrap(), before_list, "list must not change on 404/400");
    assert_eq!(snapshot_dir(&sibling), before_sibling, "sibling must not change on 404/400");

    // Every valid spelling hits the list entry and passes the entry's own `path` (not the request spelling) to strike_out.
    for (label, candidate) in expect_hit {
        write_list(&srv.data, json!([member_entry(&dir, &repo, "s01", "t01", "gone")]));
        crate::logging::taken_for_test();
        let (st, body) = srv.post("strike-out", json!({ "path": candidate })).await;
        assert_eq!(st, 200, "{label}: body={body}");
        assert_eq!(body["ok"], true, "{label}: body={body}");
        assert!(body["rest"].is_null(), "{label}: body={body}");
        let lines = crate::logging::taken_for_test();
        let logged = lines
            .iter()
            .find(|line| line["message"].as_str().is_some_and(|m| m.contains("划掉了一条")))
            .unwrap_or_else(|| panic!("{label}: expected WORKTREE strike-out log in {lines:?}"));
        assert_eq!(
            logged["fields"]["path"].as_str(),
            Some(dir_str.as_str()),
            "{label}: strike_out must receive the list entry's own path, not the request string"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn s02_refuses_when_folder_present_renamed_or_under_way() {
    let srv = start("s02").await;
    let repo = init_repo("s02").await;
    let dir = make_member_worktree(&srv, &repo, "s02", "t02").await;
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s02", "t02", "left")]));
    let before_list = fs::read(srv.data.join(FILE)).unwrap();

    // 1. Folder still present -> 409, message contains "文件夹还在", list unchanged, entry re-read.
    let (st1, body1) = srv.post("strike-out", json!({ "path": dir })).await;
    assert_eq!(st1, 409, "body={body1}");
    assert_eq!(body1["code"], "WORKTREE_LEFTOVER_NOT_STRUCK");
    assert!(body1["error"].as_str().unwrap().contains("文件夹还在"), "body={body1}");
    assert_eq!(fs::read(srv.data.join(FILE)).unwrap(), before_list);
    let (_, list_body) = srv.get().await;
    assert_eq!(body1["entry"], list_body["entries"][0]);

    // 2. Folder renamed to `.deleting` -> 409, list unchanged.
    let going = dir.with_file_name("t02.deleting");
    fs::rename(&dir, &going).unwrap();
    let (st2, body2) = srv.post("strike-out", json!({ "path": dir })).await;
    assert_eq!(st2, 409, "body={body2}");
    assert_eq!(body2["code"], "WORKTREE_LEFTOVER_NOT_STRUCK");
    assert!(body2["error"].as_str().unwrap().contains("文件夹还在"), "body={body2}");
    assert_eq!(fs::read(srv.data.join(FILE)).unwrap(), before_list);
    fs::rename(&going, &dir).unwrap();

    // 3. Entry under way -> 409, entry.underWay == true, list unchanged.
    let run_id = "sobusy1234567890ab";
    let lock_path = srv.data.join(format!("worktree-leftovers.{run_id}.lock"));
    let lock_file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock_path).unwrap();
    lock_file.try_lock().unwrap();
    write_list(
        &srv.data,
        json!([{
            "path": dir,
            "session": "s02",
            "thread": "t02",
            "repository": repo.as_path(),
            "why": "数据库里没有它的对话",
            "foundAt": 1700000000000_i64,
            "state": "removing",
            "run": run_id
        }]),
    );
    let before_busy_list = fs::read(srv.data.join(FILE)).unwrap();

    let (st3, body3) = srv.post("strike-out", json!({ "path": dir })).await;
    assert_eq!(st3, 409, "body={body3}");
    assert_eq!(body3["code"], "WORKTREE_LEFTOVER_NOT_STRUCK");
    assert!(body3["error"].as_str().unwrap().contains("正在删它"), "body={body3}");
    assert_eq!(body3["entry"]["underWay"], true);
    assert_eq!(fs::read(srv.data.join(FILE)).unwrap(), before_busy_list);
    drop(lock_file);
}

#[tokio::test(flavor = "multi_thread")]
async fn s03_strike_out_success_variants_and_quarantine_behavior() {
    let srv = start("s03").await;
    let repo = init_repo("s03").await;
    let worktrees = Worktrees::new(&srv.data);

    // (a) Folder gone, registration gone -> 200, rest null, entry gone from list.
    let dir_a = make_member_worktree(&srv, &repo, "s03", "ta").await;
    fs::remove_dir_all(&dir_a).unwrap();
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
    write_list(&srv.data, json!([member_entry(&dir_a, &repo, "s03", "ta", "gone")]));
    let (st_a, body_a) = srv.post("strike-out", json!({ "path": dir_a })).await;
    assert_eq!(st_a, 200, "body={body_a}");
    assert_eq!(body_a, json!({ "ok": true, "rest": Value::Null }));
    let (_, list_a) = srv.get().await;
    assert!(list_a["entries"].as_array().unwrap().is_empty());

    // (b) Folder gone, registration still there, not quarantined -> 200, rest has original message.
    let dir_b = make_member_worktree(&srv, &repo, "s03", "tb").await;
    fs::remove_dir_all(&dir_b).unwrap();
    write_list(&srv.data, json!([member_entry(&dir_b, &repo, "s03", "tb", "gone")]));
    let (st_b, body_b) = srv.post("strike-out", json!({ "path": dir_b })).await;
    assert_eq!(st_b, 200, "body={body_b}");
    assert_eq!(body_b["ok"], true);
    let rest_b = body_b["rest"].as_str().unwrap();
    assert!(rest_b.contains("登记还留着") && rest_b.contains("不再提醒"), "rest={rest_b}");

    // (c) Folder gone, quarantined AND registration still there -> 200, rest mentions quarantine, quarantine kept.
    let dir_c = make_member_worktree(&srv, &repo, "s03", "tc").await;
    let target_c = Target {
        path: dir_c.clone(),
        workspace_path: repo.to_path_buf(),
        branch_name: Some("agentoffice/tc".into()),
        thread_id: Some("tc".into()),
    };
    assert!(worktrees.quarantine(&target_c, Kind::Outsider, "test", &[]).await);
    fs::remove_dir_all(&dir_c).unwrap();
    write_list(&srv.data, json!([member_entry(&dir_c, &repo, "s03", "tc", "gone")]));
    let (st_c, body_c) = srv.post("strike-out", json!({ "path": dir_c })).await;
    assert_eq!(st_c, 200, "body={body_c}");
    assert_eq!(body_c["ok"], true);
    let rest_c = body_c["rest"].as_str().unwrap();
    assert!(rest_c.contains("还在隔离清单里"), "rest={rest_c}");
    assert!(worktrees.is_quarantined(&dir_c).await, "quarantine entry must stay while registration remains");

    // (d) Folder gone, quarantined AND registration gone -> 200, rest null, removed from quarantine list.
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
    write_list(&srv.data, json!([member_entry(&dir_c, &repo, "s03", "tc", "gone")]));
    let (st_d, body_d) = srv.post("strike-out", json!({ "path": dir_c })).await;
    assert_eq!(st_d, 200, "body={body_d}");
    assert_eq!(body_d, json!({ "ok": true, "rest": Value::Null }));
    assert!(!worktrees.is_quarantined(&dir_c).await, "quarantine entry must be removed when both folder and registration are gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn s04_unreadable_quarantine_list_reports_truth_and_null_quarantined() {
    let srv = start("s04").await;
    let repo = init_repo("s04").await;
    let dir = make_member_worktree(&srv, &repo, "s04", "t04").await;
    fs::remove_dir_all(&dir).unwrap();
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s04", "t04", "gone")]));

    // Corrupt the quarantine list for this data_dir.
    Worktrees::new(&srv.data).quarantine_list().broken_for_test();

    let (st_get, body_get) = srv.get().await;
    assert_eq!(st_get, 200, "body={body_get}");
    assert!(
        body_get["entries"][0]["quarantined"].is_null(),
        "GET must report quarantined: null when quarantine list is unreadable, got {}",
        body_get["entries"][0]["quarantined"]
    );

    let (st_so, body_so) = srv.post("strike-out", json!({ "path": dir })).await;
    assert_eq!(st_so, 200, "body={body_so}");
    assert_eq!(body_so["ok"], true);
    let rest = body_so["rest"].as_str().expect("rest must not be null when quarantine list is unreadable");
    assert!(rest.contains("读不了"), "rest={rest}");

    let (_, list_after) = srv.get().await;
    assert!(list_after["entries"].as_array().unwrap().is_empty(), "entry should still be struck off the list");
}

#[tokio::test(flavor = "multi_thread")]
async fn s05_strike_out_leaves_other_worktrees_and_project_repo_byte_identical() {
    let srv = start("s05").await;
    let repo = init_repo("s05").await;
    let other_dir = make_member_worktree(&srv, &repo, "s05", "keep").await;
    fs::write(other_dir.join("work.txt"), "precious\n").unwrap();
    let gone_dir = make_member_worktree(&srv, &repo, "s05", "gone").await;
    fs::remove_dir_all(&gone_dir).unwrap();

    write_list(&srv.data, json!([member_entry(&gone_dir, &repo, "s05", "gone", "gone")]));

    let before_worktrees = snapshot_dir(&srv.data.join("worktrees"));
    let before_repo = snapshot_dir(&repo);

    let (st, body) = srv.post("strike-out", json!({ "path": gone_dir })).await;
    assert_eq!(st, 200, "body={body}");
    assert_eq!(body["ok"], true);

    assert_eq!(snapshot_dir(&srv.data.join("worktrees")), before_worktrees, "worktrees directory must stay byte-identical");
    assert_eq!(snapshot_dir(&repo), before_repo, "project repository (working tree, .git/worktrees, refs) must stay byte-identical");
}

#[tokio::test(flavor = "multi_thread")]
async fn s06_concurrent_strike_out_and_remove_and_double_strike_out() {
    // Part A: concurrent strike-out + remove on the same live folder.
    {
        let srv = start("s06-race").await;
        let repo = init_repo("s06-race").await;
        let dir = make_member_worktree(&srv, &repo, "s06", "race").await;
        fs::write(dir.join("file.txt"), "content\n").unwrap();
        let before_dir = snapshot_dir(&dir);
        write_list(&srv.data, json!([member_entry(&dir, &repo, "s06", "race", "left")]));

        let (st_i, inspect_body) = srv.post("inspect", json!({ "path": dir })).await;
        assert_eq!(st_i, 200, "body={inspect_body}");
        let seen = inspect_body["report"]["seen"].as_str().unwrap().to_string();

        let ((st_so, body_so), (st_rm, body_rm)) =
            tokio::join!(srv.post("strike-out", json!({ "path": dir })), srv.post("remove", json!({ "path": dir, "seen": seen })),);

        assert_ne!(st_so, 500, "strike-out 500: body={body_so}");
        assert_ne!(st_rm, 500, "remove 500: body={body_rm}");
        if dir.exists() {
            assert_eq!(snapshot_dir(&dir), before_dir, "if folder remains, it must be untouched");
        }
        let (st_l, list_body) = srv.get().await;
        assert_eq!(st_l, 200, "body={list_body}");
        if st_rm == 200 {
            assert!(!dir.exists(), "successful remove must have deleted the folder");
        }
        if st_so == 200 {
            assert!(list_body["entries"].as_array().unwrap().is_empty(), "successful strike-out must have removed the entry");
        }
    }

    // Part B: concurrent double strike-out on the same gone entry -> exactly one 200 and one 404.
    {
        let srv = start("s06-double").await;
        let repo = init_repo("s06-double").await;
        let dir = make_member_worktree(&srv, &repo, "s06", "dbl").await;
        fs::remove_dir_all(&dir).unwrap();
        run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
        write_list(&srv.data, json!([member_entry(&dir, &repo, "s06", "dbl", "gone")]));

        let ((st1, body1), (st2, body2)) =
            tokio::join!(srv.post("strike-out", json!({ "path": dir })), srv.post("strike-out", json!({ "path": dir })),);

        assert_ne!(st1, 500, "first strike-out 500: body={body1}");
        assert_ne!(st2, 500, "second strike-out 500: body={body2}");
        let mut results = vec![(st1, body1), (st2, body2)];
        results.sort_by_key(|(st, _)| *st);
        assert_eq!(results[0].0, 200, "expected one 200: {results:?}");
        assert_eq!(results[1].0, 404, "expected one 404: {results:?}");
        assert_eq!(results[1].1["code"], "WORKTREE_LEFTOVER_NOT_FOUND");
        let (_, list_after) = srv.get().await;
        assert!(list_after["entries"].as_array().unwrap().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn s07_not_removable_here_matches_remove_refusal_verbatim() {
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let srv = start("s07").await;
    let repo = init_repo("s07").await;

    // 1. Member directory -> null
    let member_dir = make_member_worktree(&srv, &repo, "s07", "t07").await;

    // 2. Candidate `checkout` -> null
    let scratch1 = std::env::temp_dir().join(format!("agentoffice-run-wp1ui3a-c1-{}", util::uuid_prefix(10)));
    let _c1 = Cleanup(scratch1.clone());
    fs::create_dir_all(&scratch1).unwrap();
    let cand1 = scratch1.join("checkout");
    fs::create_dir_all(&cand1).unwrap();

    // 3. Candidate `checkout.deleting` -> null
    let scratch2 = std::env::temp_dir().join(format!("agentoffice-run-wp1ui3a-c2-{}", util::uuid_prefix(10)));
    let _c2 = Cleanup(scratch2.clone());
    fs::create_dir_all(&scratch2).unwrap();
    let cand2 = scratch2.join("checkout");
    let cand2_going = scratch2.join(format!("checkout{}", crate::worktree::leftovers::GOING));
    fs::create_dir_all(&cand2_going).unwrap();

    // 4. Stray path outside data_dir -> refusal message matching remove verbatim
    let stray = test_dir("wt-leftovers-so-s07-stray");
    fs::write(stray.join("x.txt"), "stray\n").unwrap();

    // 5. Whole conversation directory -> refusal message matching remove verbatim
    let session_dir = member_dir.parent().unwrap().to_path_buf();

    write_list(
        &srv.data,
        json!([
            member_entry(&member_dir, &repo, "s07", "t07", "left"),
            {
                "path": cand1,
                "why": "候选目录",
                "foundAt": 1700000000000_i64,
                "state": "left"
            },
            {
                "path": cand2,
                "nowAt": cand2_going,
                "why": "删到一半的候选目录",
                "foundAt": 1700000000000_i64,
                "state": "half",
                "touched": true
            },
            {
                "path": stray.as_path(),
                "why": "零散路径",
                "foundAt": 1700000000000_i64,
                "state": "left"
            },
            {
                "path": session_dir,
                "session": "s07",
                "why": "整个对话目录",
                "foundAt": 1700000000000_i64,
                "state": "left"
            }
        ]),
    );

    let (st_get, body_get) = srv.get().await;
    assert_eq!(st_get, 200, "body={body_get}");
    let entries = body_get["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 5);

    // Member, candidate checkout, candidate checkout.deleting -> null
    assert!(entries[0]["notRemovableHere"].is_null(), "member: {}", entries[0]);
    assert!(entries[1]["notRemovableHere"].is_null(), "candidate checkout: {}", entries[1]);
    assert!(entries[2]["notRemovableHere"].is_null(), "candidate checkout.deleting: {}", entries[2]);

    // Stray and whole session dir -> non-null and verbatim equal to direct `remove` refusal.
    for (label, idx, path) in [("stray", 3usize, stray.as_path()), ("session dir", 4usize, session_dir.as_path())] {
        let declared = entries[idx]["notRemovableHere"]
            .as_str()
            .unwrap_or_else(|| panic!("{label}: expected non-null notRemovableHere, got {}", entries[idx]));

        let (st_i, body_i) = srv.post("inspect", json!({ "path": path })).await;
        assert_eq!(st_i, 200, "{label} inspect: {body_i}");
        assert_eq!(body_i["entry"]["notRemovableHere"].as_str(), Some(declared), "{label}: inspect entry mismatch");
        let seen = body_i["report"]["seen"].as_str().unwrap().to_string();

        let (st_r, body_r) = srv.post("remove", json!({ "path": path, "seen": seen })).await;
        assert_eq!(st_r, 409, "{label} remove: {body_r}");
        assert_eq!(body_r["code"], "WORKTREE_LEFTOVER_NOT_REMOVED");
        assert_eq!(body_r["error"].as_str(), Some(declared), "{label}: notRemovableHere must equal remove's verbatim refusal");
        assert_eq!(body_r["entry"]["notRemovableHere"].as_str(), Some(declared), "{label}: remove error entry mismatch");
    }
}

async fn write_raw_quarantine(srv: &TestServer, raw: &str) {
    let raw = raw.to_string();
    srv.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
                rusqlite::params![crate::worktree_quarantine::SETTINGS_KEY, raw, util::now_ms()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn read_raw_quarantine(srv: &TestServer) -> Option<String> {
    use rusqlite::OptionalExtension;
    srv.state
        .db
        .call(|conn| {
            let value = conn
                .query_row("SELECT value_json FROM app_settings WHERE key = ?", [crate::worktree_quarantine::SETTINGS_KEY], |row| {
                    row.get(0)
                })
                .optional()?;
            Ok(value)
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn s08_partial_corrupt_quarantine_list_distinguishes_unknown_from_absent() {
    let srv = start("s08").await;
    crate::worktree_quarantine::bind_database(&srv.state);
    let repo = init_repo("s08").await;
    let worktrees = Worktrees::new(&srv.data);

    let other_dir = make_member_worktree(&srv, &repo, "s08", "other").await;
    let other_entry = json!({
        "path": other_dir,
        "workspacePath": repo.as_path(),
        "branchName": "agentoffice/other",
        "reason": "other",
        "pids": [],
        "at": 1700000000000_i64
    });
    let invalid_entry = json!({ "path": "", "workspacePath": repo.as_path(), "reason": "broken", "pids": [], "at": 1700000000000_i64 });

    // Case 1: invalid entry + another valid entry, target not among valid entries.
    // GET -> quarantined: null; strike-out -> 200, rest contains "读不了" and reason, quarantine list bytes unchanged;
    // old reader `is_quarantined` still returns false.
    let dir_a = make_member_worktree(&srv, &repo, "s08", "ta").await;
    fs::remove_dir_all(&dir_a).unwrap();
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
    let raw_case1 = json!([invalid_entry, other_entry]).to_string();
    write_raw_quarantine(&srv, &raw_case1).await;
    write_list(&srv.data, json!([member_entry(&dir_a, &repo, "s08", "ta", "gone")]));

    assert!(!worktrees.is_quarantined(&dir_a).await, "old is_quarantined must still return false when target is not in valid entries");

    let (st_get1, body_get1) = srv.get().await;
    assert_eq!(st_get1, 200, "body={body_get1}");
    assert!(
        body_get1["entries"][0]["quarantined"].is_null(),
        "GET must report quarantined: null when invalid entries were dropped and target was not found, got {}",
        body_get1["entries"][0]["quarantined"]
    );

    let (st_so1, body_so1) = srv.post("strike-out", json!({ "path": dir_a })).await;
    assert_eq!(st_so1, 200, "body={body_so1}");
    assert_eq!(body_so1["ok"], true);
    let rest1 = body_so1["rest"].as_str().expect("rest must explain why quarantine status is unknown");
    assert!(rest1.contains("读不了") && rest1.contains("隔离清单里有 1 条读不出来"), "rest={rest1}");
    assert_eq!(read_raw_quarantine(&srv).await.as_deref(), Some(raw_case1.as_str()), "quarantine list raw bytes must remain unchanged");

    // Case 2: invalid entry + valid entry for THIS target -> quarantined: true;
    // strike-out matches both quarantined variants in s03 (registration still there vs registration gone).
    let dir_b = make_member_worktree(&srv, &repo, "s08", "tb").await;
    let target_entry = json!({
        "path": dir_b,
        "workspacePath": repo.as_path(),
        "branchName": "agentoffice/tb",
        "reason": "target",
        "pids": [],
        "at": 1700000000001_i64
    });
    let raw_case2 = json!([invalid_entry, target_entry]).to_string();
    write_raw_quarantine(&srv, &raw_case2).await;
    fs::remove_dir_all(&dir_b).unwrap();
    write_list(&srv.data, json!([member_entry(&dir_b, &repo, "s08", "tb", "gone")]));

    let (st_get2, body_get2) = srv.get().await;
    assert_eq!(st_get2, 200, "body={body_get2}");
    assert_eq!(body_get2["entries"][0]["quarantined"], json!(true), "body={body_get2}");

    // 2a: registration still present -> kept on quarantine list, rest mentions quarantine.
    let (st_so2a, body_so2a) = srv.post("strike-out", json!({ "path": dir_b })).await;
    assert_eq!(st_so2a, 200, "body={body_so2a}");
    assert_eq!(body_so2a["ok"], true);
    let rest2a = body_so2a["rest"].as_str().unwrap();
    assert!(rest2a.contains("还在隔离清单里"), "rest={rest2a}");
    assert!(worktrees.is_quarantined(&dir_b).await, "quarantine entry must stay while registration remains");

    // 2b: registration pruned -> removed from quarantine list, rest is null.
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
    write_list(&srv.data, json!([member_entry(&dir_b, &repo, "s08", "tb", "gone")]));
    let (st_so2b, body_so2b) = srv.post("strike-out", json!({ "path": dir_b })).await;
    assert_eq!(st_so2b, 200, "body={body_so2b}");
    assert_eq!(body_so2b, json!({ "ok": true, "rest": Value::Null }));
    assert!(!worktrees.is_quarantined(&dir_b).await, "quarantine entry must be removed once registration is gone");

    // Case 3: all entries valid, target not in list -> quarantined: false.
    let dir_c = make_member_worktree(&srv, &repo, "s08", "tc").await;
    fs::remove_dir_all(&dir_c).unwrap();
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
    write_raw_quarantine(&srv, &json!([other_entry]).to_string()).await;
    write_list(&srv.data, json!([member_entry(&dir_c, &repo, "s08", "tc", "gone")]));

    let (st_get3, body_get3) = srv.get().await;
    assert_eq!(st_get3, 200, "body={body_get3}");
    assert_eq!(body_get3["entries"][0]["quarantined"], json!(false), "body={body_get3}");
}

#[tokio::test(flavor = "multi_thread")]
async fn s09_strike_out_broadcasts_updated_after_disk() {
    let srv = start("s09").await;
    let repo = init_repo("s09").await;
    let dir = make_member_worktree(&srv, &repo, "s09", "t09").await;
    write_list(&srv.data, json!([member_entry(&dir, &repo, "s09", "t09", "left")]));

    // Rejected 409 (folder still on disk): list is not written.
    let mut rx = srv.state.hub.tap_for_test();
    let (st_rej, body_rej) = srv.post("strike-out", json!({ "path": dir })).await;
    assert_eq!(st_rej, 409, "body={body_rej}");
    let mut rejected_signals = 0usize;
    while let Ok(ev) = rx.try_recv() {
        if ev["type"] == "WORKTREE_LEFTOVERS_UPDATED" {
            rejected_signals += 1;
        }
    }
    assert_eq!(rejected_signals, 0, "rejected strike-out did not write list");

    // Folder gone: strike-out succeeds -> list written -> signal emitted after disk write.
    fs::remove_dir_all(&dir).unwrap();
    run_git(&repo, &["worktree", "prune", "--expire", "now"]).await;
    let (st_ok, body_ok) = srv.post("strike-out", json!({ "path": dir })).await;
    assert_eq!(st_ok, 200, "body={body_ok}");

    let mut ok_signals = 0usize;
    while let Ok(ev) = rx.try_recv() {
        if ev["type"] == "WORKTREE_LEFTOVERS_UPDATED" {
            assert_eq!(ev, json!({ "type": "WORKTREE_LEFTOVERS_UPDATED" }));
            ok_signals += 1;
        }
    }
    assert!(ok_signals >= 1, "expected WORKTREE_LEFTOVERS_UPDATED after strike-out");
    let entries = crate::worktree::list::List::of(&srv.data).entries().unwrap();
    assert!(entries.is_empty(), "entry must already be gone from disk when signal arrives: {entries:?}");
}
