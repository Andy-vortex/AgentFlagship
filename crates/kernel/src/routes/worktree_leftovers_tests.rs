use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde_json::{Value, json};

use crate::repo;
use crate::server::{AppState, Hub, Shared};
use crate::util;
use crate::worktree::Worktrees;
use crate::worktree::list::{FILE, Listed};
use crate::worktree::unused::list_on_start;

struct TestServer {
    state: Shared,
    base: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<io::Result<()>>,
    data: util::TestDir,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.server.abort();
        self.state.db.close();
    }
}

async fn start(label: &str) -> TestServer {
    let data = util::test_dir(&format!("wt-leftovers-route-{label}"));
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

    async fn get_without_token(&self) -> (u16, Value) {
        let response = self.client.get(format!("{}/api/worktree-leftovers", self.base)).send().await.unwrap();
        let status = response.status().as_u16();
        let body = serde_json::from_str(&response.text().await.unwrap()).unwrap_or(Value::Null);
        (status, body)
    }
}

fn write_list(data: &Path, entries: Value) {
    let payload = json!({ "version": 1, "entries": entries });
    fs::write(data.join(FILE), serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
}

fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn three_states_match_listed_and_nothing() {
    let srv = start("three-states").await;
    let worktrees = Worktrees::new(&srv.data);
    let list = worktrees.list_of_leftovers();

    // 1. NotYet (before startup scan finishes)
    assert!(matches!(list.read(), Listed::NotYet { .. }));
    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["checked"], "not-yet");
    assert!(body["checkedAt"].is_null());
    assert!(body["why"].is_null());
    assert_eq!(body["nothing"], list.read().nothing());
    assert_eq!(body["nothing"], false);

    // 2. NotUpdated (with reason)
    let fail_elsewhere = tokio::spawn(async { Err("候选目录所在盘读不了".to_string()) });
    list_on_start(&srv.state, worktrees.clone(), fail_elsewhere).await.unwrap();
    let listed = list.read();
    let Listed::NotUpdated { why: expected_why, .. } = &listed else {
        panic!("expected NotUpdated, got {listed:?}");
    };
    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["checked"], "not-updated");
    assert!(body["checkedAt"].is_null());
    assert_eq!(body["why"].as_str(), Some(expected_why.as_str()));
    assert!(body["why"].as_str().unwrap().contains("候选目录所在盘读不了"));
    assert_eq!(body["nothing"], listed.nothing());
    assert_eq!(body["nothing"], false);

    // 3. Done (clean)
    let ok_elsewhere = tokio::spawn(async { Ok(Vec::new()) });
    list_on_start(&srv.state, worktrees.clone(), ok_elsewhere).await.unwrap();
    let listed = list.read();
    let Listed::Done { at: expected_at, .. } = listed else {
        panic!("expected Done, got {listed:?}");
    };
    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["checked"], "done");
    assert_eq!(body["checkedAt"].as_i64(), Some(expected_at));
    assert!(body["why"].is_null());
    assert_eq!(body["nothing"], listed.nothing());
    assert_eq!(body["nothing"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn done_with_gone_still_registered_is_not_nothing() {
    let srv = start("still-registered").await;
    let worktrees = Worktrees::new(&srv.data);
    let ok_elsewhere = tokio::spawn(async { Ok(Vec::new()) });
    list_on_start(&srv.state, worktrees.clone(), ok_elsewhere).await.unwrap();

    let member = srv.data.join("worktrees").join("sess-a").join("thread-a");
    write_list(
        &srv.data,
        json!([{
            "path": member,
            "session": "sess-a",
            "thread": "thread-a",
            "why": "数据库里没有它的对话",
            "foundAt": 1700000000000_i64,
            "state": "gone",
            "stillRegistered": true,
            "note": "它在项目仓库里的登记可能还留着"
        }]),
    );

    let listed = worktrees.list_of_leftovers().read();
    assert!(matches!(listed, Listed::Done { .. }));
    assert!(!listed.nothing());

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["checked"], "done");
    assert_eq!(body["nothing"], false);
    assert_eq!(body["entries"][0]["state"], "gone");
    assert_eq!(body["entries"][0]["stillRegistered"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_list_file_is_listed_and_checked_is_not_done() {
    let srv = start("broken-list").await;
    fs::write(srv.data.join(FILE), "{ not valid json").unwrap();
    let worktrees = Worktrees::new(&srv.data);
    let ok_elsewhere = tokio::spawn(async { Ok(Vec::new()) });
    list_on_start(&srv.state, worktrees, ok_elsewhere).await.unwrap();

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_ne!(body["checked"], "done");
    assert_eq!(body["checked"], "not-updated");
    assert_eq!(body["nothing"], false);
    assert!(body["brokenError"].is_null());
    let broken = body["brokenFiles"].as_array().unwrap();
    assert_eq!(broken.len(), 1, "body={body}");
    assert!(broken[0].as_str().unwrap().contains("worktree-leftovers.broken-"), "broken={broken:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn entry_being_deleted_reports_under_way_true() {
    let srv = start("under-way").await;
    let run_id = "run1234567890abcde";
    let lock_path = srv.data.join(format!("worktree-leftovers.{run_id}.lock"));
    let lock_file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock_path).unwrap();
    lock_file.try_lock().unwrap();

    let member = srv.data.join("worktrees").join("sess-u").join("thread-u");
    write_list(
        &srv.data,
        json!([{
            "path": member,
            "session": "sess-u",
            "thread": "thread-u",
            "why": "数据库里没有它的对话",
            "foundAt": 1700000000000_i64,
            "state": "removing",
            "run": run_id
        }]),
    );

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["entries"][0]["underWay"], true);

    drop(lock_file);
}

#[tokio::test(flavor = "multi_thread")]
async fn kind_uses_structure_not_why_text() {
    let srv = start("kind-structure").await;
    let member = srv.data.join("worktrees").join("sess-1").join("thread-1");
    let candidate = std::env::temp_dir().join("agentoffice-run-wp1ui1-kind").join("checkout");
    let stray = srv.data.join("worktrees").join("stray-note.txt");
    let member_with_candidate_why = srv.data.join("worktrees").join("sess-2").join("thread-2");

    write_list(
        &srv.data,
        json!([
            {
                "path": member,
                "session": "sess-1",
                "thread": "thread-1",
                "why": "数据库里没有它的对话",
                "foundAt": 1,
                "state": "left"
            },
            {
                "path": candidate,
                "why": "它的项目现在够不着，候选目录留着",
                "foundAt": 2,
                "state": "left"
            },
            {
                "path": stray,
                "why": "不是程序放在这里的文件",
                "foundAt": 3,
                "state": "left"
            },
            {
                "path": member_with_candidate_why,
                "session": "sess-2",
                "thread": "thread-2",
                "why": "它的项目现在够不着，候选目录 agentoffice-run-fake/checkout 留着",
                "foundAt": 4,
                "state": "left"
            }
        ]),
    );

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0]["kind"], "member");
    assert_eq!(entries[1]["kind"], "candidate");
    assert_eq!(entries[2]["kind"], "stray");
    assert_eq!(entries[3]["kind"], "member", "member path must stay member regardless of why text");
}

#[tokio::test(flavor = "multi_thread")]
async fn unreadable_or_missing_session_title_is_null_and_still_200() {
    let srv = start("session-title").await;
    let live_id = srv
        .state
        .db
        .call(|conn| {
            let new = repo::NewSession {
                title: Some("联调对话".into()),
                workspace_path: None,
                supervisor_agent_id: None,
                require_plan_approval: None,
            };
            Ok(repo::create_session(conn, new, "/work", "claude")?["id"].as_str().unwrap().to_string())
        })
        .await
        .unwrap();

    let live_path = srv.data.join("worktrees").join(&live_id).join("thread-1");
    let gone_path = srv.data.join("worktrees").join("deleted-session").join("thread-2");
    write_list(
        &srv.data,
        json!([
            {
                "path": live_path,
                "session": live_id,
                "thread": "thread-1",
                "why": "上次清理停在半路",
                "foundAt": 1,
                "state": "half"
            },
            {
                "path": gone_path,
                "session": "deleted-session",
                "thread": "thread-2",
                "why": "数据库里没有它的对话",
                "foundAt": 2,
                "state": "left"
            }
        ]),
    );

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["entries"][0]["sessionTitle"], "联调对话");
    assert!(body["entries"][1]["sessionTitle"].is_null());

    // Now break the sessions table: endpoint must still return 200 with sessionTitle = null.
    srv.state
        .db
        .call(|conn| {
            conn.execute_batch("DROP TABLE sessions;")?;
            Ok(())
        })
        .await
        .unwrap();
    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert!(body["entries"][0]["sessionTitle"].is_null());
    assert!(body["entries"][1]["sessionTitle"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn without_token_is_401() {
    let srv = start("auth").await;
    let (status, _) = srv.get_without_token().await;
    assert_eq!(status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_leaves_list_and_data_dir_unchanged_when_no_stale_lock() {
    let srv = start("read-only").await;
    let member = srv.data.join("worktrees").join("sess-ro").join("thread-ro");
    write_list(
        &srv.data,
        json!([{
            "path": member,
            "session": "sess-ro",
            "thread": "thread-ro",
            "why": "数据库里没有它的对话",
            "foundAt": 123,
            "state": "left"
        }]),
    );

    let list_file: PathBuf = srv.data.join(FILE);
    let before_bytes = fs::read(&list_file).unwrap();
    let before_names = dir_names(&srv.data);

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["entries"].as_array().unwrap().len(), 1);

    let after_bytes = fs::read(&list_file).unwrap();
    let after_names = dir_names(&srv.data);
    assert_eq!(after_bytes, before_bytes, "list file bytes changed during GET");
    assert_eq!(after_names, before_names, "data dir file list changed during GET");
}

#[tokio::test(flavor = "multi_thread")]
async fn all_twelve_state_and_registration_combinations_match_still_over_and_nothing() {
    let srv = start("twelve-combos").await;
    let worktrees = Worktrees::new(&srv.data);
    let ok_elsewhere = tokio::spawn(async { Ok(Vec::new()) });
    list_on_start(&srv.state, worktrees.clone(), ok_elsewhere).await.unwrap();

    let states = ["left", "gone", "used", "removing", "half", "removed"];
    let mut raw_entries = Vec::new();
    let mut expected = Vec::new();
    let mut idx = 0_i64;
    for state in states {
        for still_registered in [false, true] {
            idx += 1;
            let path = srv.data.join("worktrees").join("sess-c").join(format!("t-{idx}"));
            raw_entries.push(json!({
                "path": path,
                "session": "sess-c",
                "thread": format!("t-{idx}"),
                "why": "数据库里没有它的对话",
                "foundAt": idx,
                "state": state,
                "stillRegistered": still_registered
            }));
            let old_rule = still_registered || !matches!(state, "gone" | "used" | "removed");
            expected.push((state, still_registered, old_rule));
        }
    }
    assert_eq!(raw_entries.len(), 12);
    write_list(&srv.data, Value::Array(raw_entries));

    let listed = worktrees.list_of_leftovers().read();
    assert!(matches!(listed, Listed::Done { .. }));

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["checked"], "done");
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 12);
    for (entry, (state, still_registered, old_rule)) in entries.iter().zip(expected.iter()) {
        assert_eq!(entry["stillOver"].as_bool(), Some(*old_rule), "state={state}, stillRegistered={still_registered}");
    }
    let any_over = entries.iter().any(|e| e["stillOver"].as_bool().unwrap());
    assert_eq!(body["nothing"].as_bool(), Some(!any_over));
    assert_eq!(listed.nothing(), !any_over);
    assert_eq!(body["nothing"], false);

    // Only entries with stillOver == false -> nothing must be true.
    let settled = json!([
        {
            "path": srv.data.join("worktrees").join("sess-s").join("t-gone"),
            "why": "x",
            "foundAt": 1,
            "state": "gone",
            "stillRegistered": false
        },
        {
            "path": srv.data.join("worktrees").join("sess-s").join("t-used"),
            "why": "x",
            "foundAt": 2,
            "state": "used",
            "stillRegistered": false
        },
        {
            "path": srv.data.join("worktrees").join("sess-s").join("t-removed"),
            "why": "x",
            "foundAt": 3,
            "state": "removed",
            "stillRegistered": false
        }
    ]);
    write_list(&srv.data, settled);
    let listed = worktrees.list_of_leftovers().read();
    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["checked"], "done");
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|e| e["stillOver"] == false));
    let any_over = entries.iter().any(|e| e["stillOver"].as_bool().unwrap());
    assert_eq!(body["nothing"].as_bool(), Some(!any_over));
    assert_eq!(listed.nothing(), !any_over);
    assert_eq!(body["nothing"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_unlocked_run_lock_reports_under_way_false_and_cleans_lock_file() {
    let srv = start("stale-lock").await;
    let run_id = "stale1234567890abc";
    let lock_path = srv.data.join(format!("worktree-leftovers.{run_id}.lock"));
    fs::write(&lock_path, "").unwrap();
    assert!(lock_path.exists());

    let member = srv.data.join("worktrees").join("sess-sl").join("thread-sl");
    write_list(
        &srv.data,
        json!([{
            "path": member,
            "session": "sess-sl",
            "thread": "thread-sl",
            "why": "数据库里没有它的对话",
            "foundAt": 1700000000000_i64,
            "state": "removing",
            "run": run_id
        }]),
    );

    let list_file: PathBuf = srv.data.join(FILE);
    let before_bytes = fs::read(&list_file).unwrap();

    let (status, body) = srv.get().await;
    assert_eq!(status, 200);
    assert_eq!(body["entries"][0]["underWay"], false);
    assert_eq!(body["entries"][0]["state"], "removing");
    assert_eq!(fs::read(&list_file).unwrap(), before_bytes, "list file bytes must not change");
    assert!(!lock_path.exists(), "List::under_way removes an unlocked stale <run>.lock file");
}
