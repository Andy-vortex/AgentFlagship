use super::*;

/// What the TS kernel stores (`JSON.stringify` of its entries): one with a branch, one without.
pub const TS_SAMPLE: &str = r#"[{"path":"/home/u/.agenthub/worktrees/sess_a/t1","workspacePath":"/home/u/repo","branchName":"agentoffice/t1","reason":"清理前发现进程仍停留在工作树内","pids":[4242],"at":1766000000000},{"path":"/tmp/agentoffice-run-abc123/checkout","workspacePath":"/home/u/repo","reason":"移除候选工作树前发现进程仍停留在工作树内","pids":[],"at":1766000000001}]"#;

#[test]
fn the_ts_format_is_read_and_bad_lists_are_empty() {
    let (entries, problem) = parse_list(Some(TS_SAMPLE));
    assert_eq!(problem, None);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path(), "/home/u/.agenthub/worktrees/sess_a/t1");
    assert_eq!(entries[0].branch_name(), Some("agentoffice/t1"));
    assert_eq!(entries[0].pids(), [4242]);
    assert_eq!(entries[1].branch_name(), None);

    for (junk, problem) in [("{not json", "读取失败"), ("{}", "不是数组（object）"), ("null", "不是数组（null）")] {
        let (entries, found) = parse_list(Some(junk));
        assert!(entries.is_empty(), "{junk}");
        assert!(found.unwrap().contains(problem), "{junk}");
    }
    assert_eq!(parse_list(None), (Vec::new(), None));
}

#[test]
fn invalid_entries_are_dropped_and_extra_fields_kept() {
    let text = json!([
        {"path": "/a", "workspacePath": "/w", "reason": "r", "pids": [1, 2.0], "at": 1, "kind": "outsider", "kernel": "rust", "threadId": "t"},
        {"path": "", "workspacePath": "/w", "reason": "r", "pids": [], "at": 1},
        {"path": "/b", "workspacePath": "/w", "branchName": null, "reason": "r", "pids": [], "at": 1},
        {"path": "/c", "workspacePath": "/w", "branchName": "", "reason": "r", "pids": [], "at": 1},
        {"path": "/d", "workspacePath": "/w", "reason": "r", "pids": [1.5], "at": 1},
        {"path": "/e", "workspacePath": "/w", "reason": 3, "pids": [], "at": 1},
        {"path": "/f", "workspacePath": "/w", "reason": "r", "pids": [], "at": "now"},
        {"path": "/g", "reason": "r", "pids": [], "at": 1},
        "not an object"
    ])
    .to_string();
    let (entries, problem) = parse_list(Some(&text));
    assert_eq!(entries.len(), 1);
    assert_eq!(problem.as_deref(), Some("丢弃 8 条无效条目，保留 1 条"));
    assert_eq!(entries[0].kind(), Some("outsider"));
    let again: Value = serde_json::from_str(&serialize(&entries)).unwrap();
    assert_eq!(again[0]["kernel"], "rust");
    assert_eq!(again[0]["threadId"], "t");
}

#[tokio::test]
async fn a_memory_list_adds_replaces_and_removes_by_folder() {
    let list = Quarantine::memory_with(Some(TS_SAMPLE));
    assert_eq!(list.list().await.len(), 2);
    let dir = crate::util::test_dir("wq-mem");
    let mut fields = Map::new();
    for (k, v) in
        [("path", json!(text(&dir))), ("workspacePath", json!("/w")), ("reason", json!("a")), ("pids", json!([])), ("at", json!(1))]
    {
        fields.insert(k.into(), v);
    }
    list.insert(fields.clone()).await.unwrap();
    fields.insert("reason".into(), json!("b"));
    list.insert(fields).await.unwrap();
    let entries = list.list().await;
    assert_eq!(entries.len(), 3, "the same folder is listed once");
    assert_eq!(entries[2].reason(), "b");
    assert!(list.contains(&dir).await);
    list.remove(&dir).await.unwrap();
    assert!(!list.contains(&dir).await);
    // The TS entries are kept as they were.
    assert_eq!(list.list().await, parse_list(Some(TS_SAMPLE)).0);
}

#[test]
fn the_database_row_round_trips_and_a_corrupt_row_reads_as_empty() {
    let dir = crate::util::test_dir("wq-db");
    let conn = crate::db::open_database(&dir).unwrap().conn;
    assert_eq!(read_row(&conn).unwrap(), None);
    write_row(&conn, TS_SAMPLE).unwrap();
    assert_eq!(parse_list(read_row(&conn).unwrap().as_deref()).0.len(), 2);
    write_row(&conn, "[{]").unwrap();
    let (entries, problem) = parse_list(read_row(&conn).unwrap().as_deref());
    assert!(entries.is_empty() && problem.is_some());
    drop(conn);
}

#[tokio::test]
async fn the_database_list_is_shared_with_the_ts_kernel_and_survives_a_restart() {
    use crate::{code_index, db, install, orchestrator, pty, quota, relays, secret, server};
    let data = crate::util::test_dir("wq-state");
    let hub = Arc::new(server::Hub::default());
    let state: Shared = Arc::new(server::AppState {
        access: crate::access::Access::new(0, false),
        db: db::Db::start(db::open_database(&data).unwrap().conn),
        secrets: Arc::new(secret::SecretBox::new(data.join("secret.key"))),
        pty: pty::PtyManager::new(server::pty_events(hub.clone())),
        hub,
        installs: install::Installs::default(),
        home: data.to_path_buf(),
        data_dir: data.to_path_buf(),
        workspace: data.to_string_lossy().into_owned(),
        ui: None,
        cli_store: std::sync::RwLock::new(Vec::new()),
        first_installed_cli: "claude".into(),
        orchestrator: orchestrator::Orchestrator::default(),
        quotas: quota::Tracker::load(&data),
        skills: crate::skills::Library::open(&data),
        relays: relays::Cache::default(),
        code_index: code_index::Indexer::default(),
    });
    // What the TS kernel left behind is kept as it is.
    state.db.call(|conn| write_row(conn, TS_SAMPLE)).await.unwrap();
    let list = Quarantine::memory();
    list.use_database(&state);
    let worktrees = Worktrees::with_quarantine(&data, list.clone());
    let folder = worktrees.base().join("sess_b").join("t2");
    let target = Target {
        path: folder.clone(),
        workspace_path: data.to_path_buf(),
        branch_name: Some("agentoffice/t2".into()),
        thread_id: Some("t2".into()),
    };
    assert!(worktrees.quarantine(&target, Kind::Shutdown, "关机时退出仍未确认", &[7, 8]).await);
    let stored = state.db.call(|conn| read_row(conn)).await.unwrap().unwrap();
    let (entries, problem) = parse_list(Some(&stored));
    assert_eq!(problem, None);
    assert_eq!(entries.len(), 3);
    assert_eq!(&entries[..2], &parse_list(Some(TS_SAMPLE)).0[..]);
    let mine = &entries[2];
    assert_eq!(mine.kind(), Some("shutdown"));
    assert_eq!(mine.pids(), [7, 8]);
    assert_eq!(mine.fields_for_test()["threadId"], "t2");
    assert_eq!(mine.fields_for_test()["kernel"], "rust");
    // A second handle on the same database (a restart) sees it.
    let again = Quarantine::memory();
    again.use_database(&state);
    assert!(again.contains(&folder).await);
    // A folder the kernel does not make is never listed.
    let outside = Target { path: data.join("elsewhere"), workspace_path: data.to_path_buf(), ..Target::default() };
    assert!(!worktrees.quarantine(&outside, Kind::Outsider, "x", &[]).await);
    assert_eq!(again.list().await.len(), 3);
    // Once the database is closed nothing is written; reads are empty.
    state.db.close();
    assert!(!worktrees.quarantine(&target, Kind::Outsider, "x", &[]).await);
    assert!(again.list().await.is_empty());
}

#[test]
fn windows_paths_compare_without_case_and_without_the_long_path_prefix() {
    let dir = crate::util::test_dir("wq-case");
    let inner = dir.join("Thread-A");
    std::fs::create_dir_all(&inner).unwrap();
    let shown = text(&inner);
    if cfg!(windows) {
        assert_eq!(path_key(Path::new(&shown.to_uppercase())), path_key(&inner));
        assert_eq!(path_key(Path::new(&shown.to_lowercase())), path_key(&inner));
        assert_eq!(path_key(Path::new(&format!(r"\\?\{shown}"))), path_key(&inner));
        assert_eq!(path_key(Path::new(&shown.replace('\\', "/"))), path_key(&inner));
        // A folder that does not exist yet compares the same way.
        let missing = dir.join("Missing");
        assert_eq!(path_key(Path::new(&format!(r"\\?\{}", text(&missing).to_uppercase()))), path_key(&missing));
        assert!(!resolve(Path::new(&format!(r"\\?\{shown}"))).to_string_lossy().starts_with(r"\\?\"));
    } else if cfg!(target_os = "linux") {
        // Case matters on Linux. (macOS folders are usually not case sensitive: an existing
        // folder resolves to its real case there, so no assertion either way.)
        assert_ne!(path_key(Path::new(&shown.to_uppercase())), path_key(&inner));
    }
    assert_eq!(path_key(&inner.join("x").join("..")), path_key(&inner));
    assert_eq!(path_key(&inner.join(".")), path_key(&inner));
}

#[test]
fn only_folders_the_kernel_makes_are_managed() {
    let data = crate::util::test_dir("wq-managed");
    let base = data.join("worktrees");
    std::fs::create_dir_all(&base).unwrap();
    assert_eq!(managed(&base.join("s1").join("t1"), Some(&base)), Some(Managed::Worktree));
    assert_eq!(managed(&base.join("s1").join("t1-r2"), Some(&base)), Some(Managed::Worktree));
    for not_ours in [
        base.clone(),
        base.join("s1"),
        base.join("s1").join("t1").join("deeper"),
        base.join("s1").join("t 1"),
        base.join("s1").join("..").join("..").join("elsewhere").join("x"),
        data.join("other").join("s1").join("t1"),
    ] {
        assert_eq!(managed(&not_ours, Some(&base)), None, "{}", not_ours.display());
    }
    let temp = std::env::temp_dir();
    assert_eq!(managed(&temp.join("agentoffice-run-ab12cd").join("checkout"), None), Some(Managed::Candidate));
    assert_eq!(managed(&temp.join("agentoffice-run-").join("checkout"), None), None);
    assert_eq!(managed(&temp.join("agentoffice-run-ab12cd").join("other"), None), None);
    assert_eq!(managed(&temp.join("x").join("agentoffice-run-ab12cd").join("checkout"), None), None);
    if cfg!(windows) {
        let upper = PathBuf::from(text(&base.join("S1").join("T1")).to_uppercase());
        assert_eq!(managed(&upper, Some(&base)), Some(Managed::Worktree));
        let long = PathBuf::from(format!(r"\\?\{}", text(&base.join("s1").join("t1"))));
        assert_eq!(managed(&long, Some(&base)), Some(Managed::Worktree));
    }
}

#[tokio::test]
async fn separate_data_dirs_have_isolated_quarantine_lists_in_tests() {
    let dir_a = crate::util::test_dir("wq-iso-a");
    let dir_b = crate::util::test_dir("wq-iso-b");
    let wt_a = dir_a.join("worktrees").join("s1").join("t1");
    let wt_b = dir_b.join("worktrees").join("s1").join("t1");
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_b).unwrap();

    let target_a = Target {
        path: wt_a.clone(),
        workspace_path: dir_a.to_path_buf(),
        branch_name: Some("agentoffice/t1".into()),
        thread_id: Some("t1".into()),
    };
    let target_b = Target {
        path: wt_b.clone(),
        workspace_path: dir_b.to_path_buf(),
        branch_name: Some("agentoffice/t1".into()),
        thread_id: Some("t1".into()),
    };

    let trees_a = Worktrees::new(&dir_a);
    let trees_b = Worktrees::new(&dir_b);
    assert!(trees_a.quarantine(&target_a, Kind::Shutdown, "a", &[1]).await);

    // Same data_dir shares the same list; another data_dir and Quarantine::global() do not.
    let trees_a_again = Worktrees::new(&dir_a);
    let entries_a = trees_a_again.quarantine_list().list().await;
    assert_eq!(entries_a.len(), 1);
    assert_eq!(entries_a[0].kind(), Some("shutdown"));
    assert!(trees_a_again.is_quarantined(&wt_a).await);
    assert!(!trees_b.is_quarantined(&wt_a).await);
    assert!(trees_b.quarantine_list().list().await.is_empty());
    assert!(!Quarantine::global().contains(&wt_a).await);

    // Writing to B does not leak into A.
    assert!(trees_b.quarantine(&target_b, Kind::Unconfirmed, "b", &[2]).await);
    assert_eq!(trees_a.quarantine_list().list().await.len(), 1);
    assert_eq!(trees_b.quarantine_list().list().await.len(), 1);
    assert!(!trees_a.is_quarantined(&wt_b).await);
}

pub(crate) fn test_state(data: &Path) -> Shared {
    use crate::{code_index, db, install, orchestrator, pty, quota, relays, secret, server};
    let hub = Arc::new(server::Hub::default());
    Arc::new(server::AppState {
        access: crate::access::Access::new(0, false),
        db: db::Db::start(db::open_database(data).unwrap().conn),
        secrets: Arc::new(secret::SecretBox::new(data.join("secret.key"))),
        pty: pty::PtyManager::new(server::pty_events(hub.clone())),
        hub,
        installs: install::Installs::default(),
        home: data.to_path_buf(),
        data_dir: data.to_path_buf(),
        workspace: data.to_string_lossy().into_owned(),
        ui: None,
        cli_store: std::sync::RwLock::new(Vec::new()),
        first_installed_cli: "claude".into(),
        orchestrator: orchestrator::Orchestrator::default(),
        quotas: quota::Tracker::read_only(data),
        skills: crate::skills::Library::open(data),
        relays: relays::Cache::default(),
        code_index: code_index::Indexer::default(),
    })
}

#[tokio::test]
async fn bind_database_persists_entries_reopens_and_does_not_clean_up() {
    let data = crate::util::test_dir("wq-bind-db");
    let other = crate::util::test_dir("wq-bind-other");
    let existing_wt = data.join("worktrees").join("sess_old").join("t_old");
    let stale_wt = data.join("worktrees").join("stale_sess").join("t_stale");
    let new_wt = data.join("worktrees").join("sess_mcp").join("t_mcp");
    std::fs::create_dir_all(&existing_wt).unwrap();
    std::fs::create_dir_all(&stale_wt).unwrap();
    std::fs::create_dir_all(&new_wt).unwrap();

    let state = test_state(&data);
    let pre = json!([{
        "path": text(&resolve(&existing_wt)),
        "workspacePath": text(&resolve(&data)),
        "branchName": "agentoffice/t_old",
        "reason": "预先存在的空闲隔离目录",
        "pids": [],
        "at": 1766000000000i64,
        "kind": "shutdown",
        "kernel": "rust"
    }])
    .to_string();
    state.db.call(move |conn| write_row(conn, &pre)).await.unwrap();

    bind_database(&state);

    let target = Target {
        path: new_wt.clone(),
        workspace_path: data.to_path_buf(),
        branch_name: Some("agentoffice/t_mcp".into()),
        thread_id: Some("t_mcp".into()),
    };
    assert!(Worktrees::new(&data).quarantine(&target, Kind::Unconfirmed, "mcp 退出未确认", &[99]).await);

    // Persisted to DB immediately and isolated from Quarantine::global() and other data_dirs.
    let stored = state.db.call(|conn| read_row(conn)).await.unwrap().unwrap();
    let (entries, problem) = parse_list(Some(&stored));
    assert_eq!(problem, None);
    assert_eq!(entries.len(), 2);
    assert!(!Quarantine::global().contains(&new_wt).await);
    assert!(!Worktrees::new(&other).is_quarantined(&new_wt).await);

    // Idle quarantined folder and stale worktree folder are untouched (no reclaim/prune).
    assert!(existing_wt.is_dir(), "bind_database must not reclaim quarantined folders");
    assert!(stale_wt.is_dir(), "bind_database must not prune stale worktrees");

    // Close and reopen the database: both entries remain readable.
    state.db.close();
    let reopened = test_state(&data);
    bind_database(&reopened);
    let trees_after = Worktrees::new(&data);
    assert!(trees_after.is_quarantined(&existing_wt).await);
    assert!(trees_after.is_quarantined(&new_wt).await);
    assert_eq!(trees_after.quarantine_list().list().await.len(), 2);
    reopened.db.close();
}

#[tokio::test]
async fn concurrent_database_connections_do_not_lose_quarantine_updates() {
    let data = crate::util::test_dir("wq-concurrent-db");
    let state_a = test_state(&data);
    let state_b = test_state(&data);

    let list_a = Quarantine::memory();
    list_a.use_database(&state_a);
    let list_b = Quarantine::memory();
    list_b.use_database(&state_b);

    let trees_a = Worktrees::with_quarantine(&data, list_a.clone());
    let trees_b = Worktrees::with_quarantine(&data, list_b.clone());

    let count = 12usize;
    let write_a = async {
        for i in 0..count {
            let target = Target {
                path: data.join("worktrees").join("http_sess").join(format!("t_a_{i}")),
                workspace_path: data.to_path_buf(),
                branch_name: Some(format!("agentoffice/t_a_{i}")),
                thread_id: Some(format!("t_a_{i}")),
            };
            assert!(trees_a.quarantine(&target, Kind::Outsider, "http writer", &[]).await);
        }
    };
    let write_b = async {
        for i in 0..count {
            let target = Target {
                path: data.join("worktrees").join("mcp_sess").join(format!("t_b_{i}")),
                workspace_path: data.to_path_buf(),
                branch_name: Some(format!("agentoffice/t_b_{i}")),
                thread_id: Some(format!("t_b_{i}")),
            };
            assert!(trees_b.quarantine(&target, Kind::Unconfirmed, "mcp writer", &[]).await);
        }
    };
    tokio::join!(write_a, write_b);

    let entries = list_a.list().await;
    assert_eq!(entries.len(), count * 2, "concurrent writers on separate connections must not lose updates");
    for i in 0..count {
        assert!(list_a.contains(&data.join("worktrees").join("http_sess").join(format!("t_a_{i}"))).await);
        assert!(list_b.contains(&data.join("worktrees").join("mcp_sess").join(format!("t_b_{i}"))).await);
    }
    state_a.db.close();
    state_b.db.close();
}

#[tokio::test]
async fn a_start_stops_quietly_without_touching_db_or_logging_warn_when_shutting_down() {
    let data = crate::util::test_dir("wq-shutdown-guard");
    let folder = data.join("worktrees").join("sess_sd").join("t_sd");
    std::fs::create_dir_all(&folder).unwrap();

    let state = test_state(&data);
    let stored = json!([{
        "path": text(&resolve(&folder)),
        "workspacePath": text(&resolve(&data)),
        "branchName": "agentoffice/t_sd",
        "reason": "shutting down test",
        "pids": [],
        "at": 1766000000000i64,
        "kind": "outsider",
        "kernel": "rust"
    }])
    .to_string();
    state.db.call(move |conn| write_row(conn, &stored)).await.unwrap();

    let list = Quarantine::memory();
    list.use_database(&state);
    let worktrees = Worktrees::with_quarantine(&data, list.clone());

    state.orchestrator.shut_down();
    state.db.close();

    let elsewhere = tokio::spawn(async { Ok(Vec::new()) });
    crate::worktree::unused::list_on_start(&state, worktrees.clone(), elsewhere).await.unwrap();
    assert!(worktrees.list_of_leftovers().entries().unwrap().is_empty(), "a start must stop immediately when shutting down");
    assert_eq!(state.db.closed_call_count(), 0, "a start must not call Db::call after shutdown starts");
    assert_eq!(list.warn_count_for_test(), 0, "a start must exit quietly without WARN logs on shutdown");
    assert!(folder.is_dir(), "folder must not be removed once shutdown has started");

    // Reopen DB and verify the quarantine list entry is still intact.
    let reopened = test_state(&data);
    let persisted = reopened.db.call(|conn| read_row(conn)).await.unwrap().unwrap();
    let (entries, problem) = parse_list(Some(&persisted));
    assert_eq!(problem, None);
    assert_eq!(entries.len(), 1);
    assert_eq!(path_key(Path::new(entries[0].path())), path_key(&folder));
    reopened.db.close();
}

// TS: worktree-quarantine.test.ts — 隔离清单存储的 JSON 损坏：不抛错，按空清单处理，并写一条内核日志
#[tokio::test]
async fn corrupt_json_degrades_to_empty_logs_once_and_recovers_after_insert() {
    let data = crate::util::test_dir("wq-corrupt-json");
    let wt = data.join("worktrees").join("s1").join("t1");
    let list = Quarantine::memory_with(Some("{not json"));

    assert!(list.list().await.is_empty());
    assert_eq!(list.warn_count_for_test(), 1, "first corrupt read logs once");
    let corrupt_msg = lock(&list.0.last_problem).clone().expect("corrupt read must record warning text");
    assert!(
        corrupt_msg.starts_with("读取失败或内容损坏，按空清单处理：") && corrupt_msg.len() > "读取失败或内容损坏，按空清单处理：".len(),
        "unexpected corrupt warning text: {corrupt_msg}"
    );
    assert!(list.list().await.is_empty());
    assert_eq!(list.warn_count_for_test(), 1, "repeated identical corruption must not log again");

    let trees = Worktrees::with_quarantine(&data, list.clone());
    let target = Target {
        path: wt.clone(),
        workspace_path: data.to_path_buf(),
        branch_name: Some("agentoffice/t1".into()),
        thread_id: Some("t1".into()),
    };
    assert!(trees.quarantine(&target, Kind::Unconfirmed, "退出未确认", &[42]).await);

    let entries = list.list().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(path_key(Path::new(entries[0].path())), path_key(&wt));
    assert_eq!(list.warn_count_for_test(), 1, "valid list after insert must not add warnings");
    assert_eq!(*lock(&list.0.last_problem), None, "clean read after recovery clears last_problem");
}

// TS: worktree-quarantine.test.ts — 隔离清单读取异常、非数组、含无效条目：均降级处理并各记一条日志
#[tokio::test]
async fn non_array_and_read_failure_degrade_and_deduplicate_warnings() {
    let data = crate::util::test_dir("wq-non-array");
    let wt = data.join("worktrees").join("s1").join("t2");
    let non_array = Quarantine::memory_with(Some("{}"));

    assert!(non_array.list().await.is_empty());
    assert_eq!(non_array.warn_count_for_test(), 1, "non-array object logs once");
    assert_eq!(
        lock(&non_array.0.last_problem).as_deref(),
        Some("内容不是数组（object），按空清单处理"),
        "non-array warning must name the unexpected JSON kind"
    );
    assert!(non_array.list().await.is_empty());
    assert_eq!(non_array.warn_count_for_test(), 1, "repeated non-array must not log again");

    let trees = Worktrees::with_quarantine(&data, non_array.clone());
    let target = Target {
        path: wt.clone(),
        workspace_path: data.to_path_buf(),
        branch_name: Some("agentoffice/t2".into()),
        thread_id: Some("t2".into()),
    };
    assert!(trees.quarantine(&target, Kind::Outsider, "ok", &[]).await);
    assert_eq!(non_array.list().await.len(), 1);
    assert_eq!(non_array.warn_count_for_test(), 1, "normal read after valid write must not log");
    assert_eq!(*lock(&non_array.0.last_problem), None);

    // Closed database triggers the read-failure fallback branch and logs once with the underlying error reason.
    let state = test_state(&data);
    let db_list = Quarantine::memory();
    db_list.use_database(&state);
    state.db.close();
    assert!(db_list.list().await.is_empty());
    assert_eq!(db_list.warn_count_for_test(), 1, "read failure must log once");
    let read_err = lock(&db_list.0.last_problem).clone().expect("read failure must record warning text");
    assert!(
        read_err.starts_with("读取失败，按空清单处理：") && read_err.len() > "读取失败，按空清单处理：".len(),
        "read failure warning must include underlying reason: {read_err}"
    );
    assert!(db_list.list().await.is_empty());
    assert_eq!(db_list.warn_count_for_test(), 1, "repeated identical read failure is deduplicated");
}

#[tokio::test]
async fn status_reports_truthful_logs_deduplicates_with_list_and_flags_dropped_entries() {
    let data = crate::util::test_dir("wq-status-log");
    let wt_hit = data.join("worktrees").join("s1").join("hit");
    let wt_miss = data.join("worktrees").join("s1").join("miss");

    // 1. Corrupt JSON: status() logs without "按空清单处理", and alternating with list() does not double-log.
    let corrupt = Quarantine::memory_with(Some("{not json"));
    assert!(matches!(corrupt.status(&wt_miss).await, QuarantineStatus::Unreadable(_)));
    assert_eq!(corrupt.warn_count_for_test(), 1);
    let msg = corrupt.problem().expect("status must record problem");
    assert!(msg.starts_with("读取失败或内容损坏：") && !msg.contains("按空清单处理"), "unexpected status log: {msg}");
    assert!(corrupt.list().await.is_empty());
    assert_eq!(corrupt.warn_count_for_test(), 1, "list() after status() on same corrupt JSON must not log again");

    // 2. Non-array JSON: status() logs without "按空清单处理", and alternating with list() does not double-log.
    let non_array = Quarantine::memory_with(Some("{}"));
    assert_eq!(non_array.status(&wt_miss).await, QuarantineStatus::Unreadable("内容不是数组（object）".into()));
    assert_eq!(non_array.warn_count_for_test(), 1);
    assert_eq!(non_array.problem().as_deref(), Some("内容不是数组（object）"));
    assert!(non_array.list().await.is_empty());
    assert_eq!(non_array.warn_count_for_test(), 1, "list() after status() on same non-array must not log again");

    // 3. Closed DB: status() logs "读取失败：…" without "按空清单处理", and list() -> status() -> list() logs once.
    let state = test_state(&data);
    let db_list = Quarantine::memory();
    db_list.use_database(&state);
    state.db.close();
    assert!(matches!(db_list.status(&wt_miss).await, QuarantineStatus::Unreadable(_)));
    assert_eq!(db_list.warn_count_for_test(), 1);
    let db_msg = db_list.problem().expect("closed db status must record problem");
    assert!(db_msg.starts_with("读取失败：") && !db_msg.contains("按空清单处理"), "unexpected db status log: {db_msg}");
    assert!(db_list.list().await.is_empty());
    assert_eq!(db_list.warn_count_for_test(), 1, "list() after status() on closed DB must not log again");
    assert!(matches!(db_list.status(&wt_miss).await, QuarantineStatus::Unreadable(_)));
    assert_eq!(db_list.warn_count_for_test(), 1, "status() after list() on closed DB must not log again");

    // 4. Dropped invalid entry + valid entry: hit -> Quarantined, miss -> Unreadable, contains(miss) -> false.
    let partial = Quarantine::memory_with(Some(
        &json!([
            {"path": "", "workspacePath": "/w", "reason": "bad", "pids": [], "at": 1},
            {"path": text(&wt_hit), "workspacePath": "/w", "reason": "ok", "pids": [], "at": 1}
        ])
        .to_string(),
    ));
    assert_eq!(partial.status(&wt_hit).await, QuarantineStatus::Quarantined);
    assert_eq!(partial.status(&wt_miss).await, QuarantineStatus::Unreadable("隔离清单里有 1 条读不出来".into()));
    assert!(!partial.contains(&wt_miss).await);
}

/// Windows resolves a path to the name the folder has when it is asked for, which is after it was found. This is how a test
/// has somebody rename it in between.
pub(crate) mod by_then {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static RENAMED: RefCell<Option<(PathBuf, PathBuf)>> = const { RefCell::new(None) };
    }

    /// The next time that `path` is resolved on this thread, its name is that of `now`.
    pub(crate) fn renamed(path: &Path, now: &Path) {
        RENAMED.set(Some((path.to_path_buf(), now.to_path_buf())));
    }

    /// Nobody asked in that moment.
    pub(crate) fn over() {
        RENAMED.set(None);
    }

    pub(crate) fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
        let now = RENAMED.with_borrow_mut(|how| how.take_if(|(from, _)| from == path));
        std::fs::canonicalize(now.as_ref().map_or(path, |(_, now)| now))
    }
}
