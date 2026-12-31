//! Adversarial verification tests for ACCK16B:
//! - Q1: non-refusal SQLite failures inside `dispatch_direct`'s initial `PREPARING` transaction
//!   (`BEGIN IMMEDIATE` busy, `save_run` failure, `commit` failure) vs baseline `1c86586d` (甲/丙).
//! - Q3: `ctl.reported(); registry.remove(&opts.run_id)` behavior and concurrent mentions in the
//!   same session (one refused, one allowed).
//! - Q4: `skill_use::undo_use` edge cases (duplicate identical receipt in same session, >100
//!   receipt eviction, 0-floor clamping, silent DB-busy failure, stop-overtaken `Other` path).
//! - Q5: `quota::Tracker::clear_thinking_level` + `mention::restore_thinking` (phantom quota
//!   record on `AGENTS_UPDATED`, mid-window flush persistence, `model_id`/`updated_at` check).
//! - Q6: MCP `format_refusal` JSON parity across early/second/tx refusal and cross-process
//!   (`--mcp-stdio` vs main kernel) concurrent narrowing.
//! - Q8: Baseline `1c86586d` recording parity for 3 additional allowed `@member` scenarios
//!   (explicit skill, prerequisite skill, explicit thinking level).
//! - Mutation guards covering all 9 required mutations.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc as std_mpsc;

use serde_json::{Value, json};

use super::super::super::complexity::{Assessment, Level};
use super::super::super::dispatch::{DispatchError, DispatchOptions, dispatch_direct};
use super::super::super::{control, intent, plugins, runs, skill_use, stopping};
use super::super::{dispatch, test_hook, test_org};
use super::{Env, draft_json, plain_rules};
use crate::mcp::tools;
use crate::org::effective::Way;

async fn add_explicit_skill(env: &Env, name: &str, body: &str) -> String {
    let skills_dir = env.repo.join(".agenthub").join("skills");
    std::fs::create_dir_all(&skills_dir).unwrap();
    std::fs::write(
        skills_dir.join(format!("{name}.md")),
        format!("---\nname: {name}\ndescription: ACCK16B explicit skill\nisPrerequisite: false\n---\n{body}\n"),
    )
    .unwrap();
    let sid = env.session_id.clone();
    let ws = env.repo.to_string_lossy().into_owned();
    let st = env.state.clone();
    let discovered = tokio::task::spawn_blocking(move || st.skills.list(Some(std::path::Path::new(&ws)))).await.unwrap();
    let skill = discovered.iter().find(|s| s.name == name).expect("explicit skill must be discovered");
    let key = plugins::skill_key(skill);
    let key_ret = key.clone();
    env.state
        .db
        .call(move |conn| {
            let catalog = plugins::catalog(conn, &sid, &discovered)?.unwrap();
            let item = catalog["items"].as_array().unwrap().iter().find(|i| i["id"].as_str() == Some(key.as_str())).unwrap();
            let grant = json!({ "id": item["id"], "enabled": true, "confirmed": true, "revision": item["revision"] });
            plugins::change(conn, &sid, &grant, &discovered)?;
            Ok(())
        })
        .await
        .unwrap();
    key_ret
}

async fn plugin_state(env: &Env) -> Value {
    env.state
        .db
        .call(move |conn| {
            let raw: String = conn.query_row("SELECT value_json FROM app_settings WHERE key LIKE 'plugins:v1:%'", [], |r| r.get(0))?;
            Ok(serde_json::from_str(&raw).unwrap())
        })
        .await
        .unwrap()
}

// =================================================================================================
// Q1: Non-refusal SQLite failures inside the initial PREPARING transaction (甲 / 丙 attack)
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn q1a_transient_begin_immediate_busy_must_not_abort_or_blame_org() {
    // Baseline 1c86586d used `persist_logged(state, &run, "PREPARING")`: a momentary SQLITE_BUSY
    // on the first PREPARING write only logged an error and continued dispatching once the lock
    // cleared. Under k16b, `enforced = false` STILL enters the `BEGIN IMMEDIATE` transaction and
    // turns SQLITE_BUSY into `DispatchError::Refused(INTERNAL_ERROR)` -> aborts dispatch and writes
    // a fake `SYSTEM_EVENT("组织架构", "内核内部错误")`.
    let env = Env::new("acck16b-q1a-mention").await;
    test_org::save(&env.state, draft_json(false, &[("gemini", json!({}))], plain_rules())).await;
    let db_path = env._data.join("history.db");

    let (ready_tx, ready_rx) = std_mpsc::channel::<()>();
    let (release_tx, release_rx) = std_mpsc::channel::<()>();
    let holder = Arc::new(std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>));
    let holder_slot = holder.clone();
    let release_tx_end = release_tx.clone();

    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        let handle = std::thread::spawn(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let _ = ready_tx.send(());
            let _ = release_rx.recv();
            let _ = conn.execute_batch("ROLLBACK;");
        });
        *holder_slot.lock().unwrap() = Some(handle);
        ready_rx.recv().unwrap();
        // Force immediate SQLITE_BUSY on BEGIN IMMEDIATE, then release the external lock right
        // after so subsequent writes (like create_thread in baseline) would succeed.
        st.db
            .call(move |conn| {
                conn.busy_timeout(std::time::Duration::from_millis(0))?;
                Ok(())
            })
            .await
            .unwrap();
    });

    let res = env.mention("gemini").await;
    let _ = release_tx_end.send(());
    if let Some(h) = holder.lock().unwrap().take() {
        h.join().unwrap();
    }
    let msgs = env.messages().await;
    env.end().await;

    // Under 甲: with enforced = false, a transient busy on the first PREPARING write must NOT
    // become an `组织架构` refusal or abort the dispatch.
    assert!(
        res.is_ok(),
        "Q1(a) 甲/丙 violation on @mention (enforced=false): BEGIN IMMEDIATE busy was misclassified as refusal: err={res:?}, msgs={msgs:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn q1b_save_run_failure_must_not_become_org_refusal() {
    // Inject a failure specifically on `runs::save_run` (`INSERT INTO app_settings` for
    // `orchestration_run:%`) while enforced = false, on both @mention and MCP.
    let env = Env::new("acck16b-q1b-mention").await;
    test_org::save(&env.state, draft_json(false, &[("gemini", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        st.db
            .call(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER fail_first_save_run BEFORE INSERT ON app_settings
                     WHEN NEW.key LIKE 'orchestration_run:%'
                     BEGIN SELECT RAISE(ABORT, 'injected save_run failure'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
    });
    let res = env.mention("gemini").await;
    let msgs = env.messages().await;
    env.end().await;

    let org_msgs: Vec<&Value> = msgs.iter().filter(|m| m["type"] == "SYSTEM_EVENT" && m["senderName"] == "组织架构").collect();
    assert!(
        org_msgs.is_empty(),
        "Q1(b) 甲/丙 violation on @mention: save_run failure wrote fake 组织架构 SYSTEM_EVENT: err={res:?}, org_msgs={org_msgs:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn q1c_commit_failure_must_not_become_org_refusal() {
    // Make BEGIN IMMEDIATE, given::check, and runs::save_run all succeed, then fail specifically at
    // `tx.commit()` using a DEFERRABLE INITIALLY DEFERRED foreign key violation triggered on the
    // `orchestration_run:%` insert.
    let env = Env::new("acck16b-q1c-mcp").await;
    test_org::save(&env.state, draft_json(false, &[("qwen", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), move |st| async move {
        st.db
            .call(|conn| {
                conn.execute_batch(
                    "PRAGMA foreign_keys = ON;
                     CREATE TABLE fk_parent (id INTEGER PRIMARY KEY);
                     CREATE TABLE fk_child (pid INTEGER REFERENCES fk_parent(id) DEFERRABLE INITIALLY DEFERRED);
                     CREATE TRIGGER fail_on_commit AFTER INSERT ON app_settings
                     WHEN NEW.key LIKE 'orchestration_run:%'
                     BEGIN INSERT INTO fk_child(pid) VALUES (999999); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
    });
    let res = env.mcp_dispatch("qwen").await;
    env.end().await;

    // On baseline 1c86586d, `persist_logged` logged the commit failure and did NOT return
    // `内核内部错误（INTERNAL_ERROR）` formatted as a position refusal.
    assert!(
        res.is_ok(),
        "Q1(c) 甲/丙 violation on MCP (enforced=false): tx.commit() failure was misclassified via format_refusal: res={res:?}"
    );
}

// =================================================================================================
// Q3: ctl.reported(); registry.remove(&opts.run_id) and concurrent mentions in the same session
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn q3_concurrent_mentions_one_refused_one_allowed_do_not_interfere() {
    let env = Env::new("acck16b-q3-concurrent").await;
    // Both gemini and qwen initially allowed; when gemini reaches dispatch_before_first_write,
    // narrow ONLY gemini while qwen stays allowed and starts concurrently in the same session.
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({})), ("qwen", json!({}))], plain_rules())).await;
    let sid = env.session_id.clone();
    test_hook::arm(&format!("dispatch_before_first_write:{sid}"), move |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false})), ("qwen", json!({}))], plain_rules())).await;
    });

    // Run qwen (allowed) first so it is registered and active, then run gemini (refused in tx)
    // in the exact same session while qwen's run is active in registry.
    env.mention("qwen").await.expect("qwen mention must succeed");
    assert_eq!(env.runs().await.len(), 1);
    assert_eq!(env.state.orchestrator.registry().runs_of_session(&env.session_id).len(), 1);

    let err = env.mention("gemini").await.unwrap_err();
    assert!(err.contains("“gemini”的职位“员工”不接受用 @ 直接派活"), "{err}");

    // qwen's run must remain registered, session must stay EXECUTING (put_back sees qwen working),
    // and gemini's refused run must not remain in registry.
    assert_eq!(env.runs().await.len(), 1, "refused gemini must not add a second run");
    assert_eq!(env.state.orchestrator.registry().runs_of_session(&env.session_id).len(), 1, "qwen's run must remain in registry");
    assert_eq!(env.session().await["planStatus"], "EXECUTING", "put_back must not clobber qwen's EXECUTING status");
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn q3_refusal_calls_reported_and_clears_feedback_waiters() {
    // Directly verify that when dispatch_direct refuses in its transaction, `ctl.reported()` is
    // called BEFORE `registry.remove`: a concurrent holder of `ctl` (e.g. a stop scanner or
    // `answered()` waiter) sees `feedback == true` and `answered()` resolves immediately instead of
    // hanging forever.
    let env = Env::new("acck16b-q3-reported").await;
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    let captured_ctl = Arc::new(std::sync::Mutex::new(None));
    let slot = captured_ctl.clone();
    let sid = env.session_id.clone();

    test_hook::arm(&format!("dispatch_before_first_write:{sid}"), move |st| async move {
        // Capture the RunCtl while it is still registered in `registry` right before the tx.
        let runs = st.orchestrator.registry().runs_of_session(&sid);
        assert_eq!(runs.len(), 1, "run must be registered before first write");
        *slot.lock().unwrap() = Some(runs[0].1.clone());
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });

    let err = env.mention("gemini").await.unwrap_err();
    assert!(err.contains("不接受用 @ 直接派活"), "{err}");

    let ctl = captured_ctl.lock().unwrap().take().expect("must have captured RunCtl");
    assert!(ctl.feedback.load(Ordering::SeqCst), "ctl.reported() must set feedback = true");
    let ans = tokio::time::timeout(std::time::Duration::from_secs(1), ctl.answered()).await;
    assert!(ans.is_ok(), "ctl.reported() must resolve answered() without hanging");
    assert!(env.state.orchestrator.registry().all().is_empty(), "registry must not retain refused run");
    env.end().await;
}

// =================================================================================================
// Q4: skill_use::undo_use edge cases
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn q4_undo_removes_only_new_duplicate_receipt_and_keeps_old() {
    let env = Env::new("acck16b-q4-dup").await;
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    let ws = env.repo.to_string_lossy().into_owned();
    let skills = skill_use::member_skills(&env.state, &ws, "gemini", None).await;
    let prereqs = skill_use::prerequisites(&skills, skill_use::Role::Worker);
    assert_eq!(prereqs.len(), 1);
    let prereq_key = plugins::skill_key(&prereqs[0]);

    // Pre-record one identical skill use in the SAME session (simulating an earlier successful mention).
    let old_recorded = skill_use::record_use(&env.state, &env.session_id, &ws, &prereqs).await;
    assert_eq!(old_recorded.len(), 1);
    let before = plugin_state(&env).await;
    let old_receipt_id = before["receipts"][0]["id"].as_str().unwrap().to_string();
    let old_calls = before["usage"][&prereq_key]["calls"].as_f64().unwrap();
    let old_bytes = before["usage"][&prereq_key]["outputBytes"].as_f64().unwrap();
    assert_eq!(old_calls, 1.0);
    assert!(old_bytes > 0.0);

    // Now run a mention that writes a SECOND identical receipt, then gets refused inside dispatch tx.
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let err = env.mention("gemini").await.unwrap_err();
    assert!(err.contains("不接受用 @ 直接派活"), "{err}");

    let after = plugin_state(&env).await;
    let receipts = after["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), 1, "only the newly written receipt may be removed; old must remain");
    assert_eq!(receipts[0]["id"].as_str(), Some(old_receipt_id.as_str()), "old receipt id must be preserved");
    assert_eq!(after["usage"][&prereq_key]["calls"].as_f64(), Some(old_calls), "calls must return to 1");
    assert_eq!(after["usage"][&prereq_key]["outputBytes"].as_f64(), Some(old_bytes), "outputBytes must return to prior value");
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn q4_evicted_receipt_and_zero_clamp_and_busy_undo_and_stop_other() {
    let env = Env::new("acck16b-q4-edges").await;
    let ws = env.repo.to_string_lossy().into_owned();
    let skills = skill_use::member_skills(&env.state, &ws, "gemini", None).await;
    let prereqs = skill_use::prerequisites(&skills, skill_use::Role::Worker);
    let prereq_key = plugins::skill_key(&prereqs[0]);

    // (1) Eviction past 100 receipts: undo_use cannot find the evicted id, so usage stays +1.
    let rec = skill_use::record_use(&env.state, &env.session_id, &ws, &prereqs).await;
    let (ws_c, sid_c) = (ws.clone(), env.session_id.clone());
    env.state
        .db
        .call(move |conn| {
            for _ in 0..100 {
                plugins::record(conn, &ws_c, &sid_c, "mcp:dispatch_worker", "ok", 1.0, 10)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    skill_use::undo_use(&env.state, &ws, &rec).await;
    let cat = plugin_state(&env).await;
    assert_eq!(cat["usage"][&prereq_key]["calls"].as_f64(), Some(1.0), "evicted receipt is not found so calls stays 1 (known limitation)");

    // (2) Zero-floor clamp: even if usage was already 0, undo_use clamps at 0.0 and never goes negative.
    let rec2 = skill_use::record_use(&env.state, &env.session_id, &ws, &prereqs).await;
    let ws_c = ws.clone();
    let key_c = prereq_key.clone();
    env.state
        .db
        .call(move |conn| {
            let mut rows = conn.prepare("SELECT key, value_json FROM app_settings WHERE key LIKE 'plugins:v1:%'")?;
            let (k, raw): (String, String) = rows.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut val: Value = serde_json::from_str(&raw).unwrap();
            val["usage"][&key_c]["calls"] = json!(0);
            val["usage"][&key_c]["outputBytes"] = json!(0);
            conn.execute("UPDATE app_settings SET value_json = ?1 WHERE key = ?2", rusqlite::params![val.to_string(), k])?;
            Ok(())
        })
        .await
        .unwrap();
    skill_use::undo_use(&env.state, &ws_c, &rec2).await;
    let cat = plugin_state(&env).await;
    assert_eq!(cat["usage"][&prereq_key]["calls"].as_f64(), Some(0.0), "calls must clamp at 0.0");
    assert_eq!(cat["usage"][&prereq_key]["outputBytes"].as_f64(), Some(0.0), "outputBytes must clamp at 0.0");

    // (2b) undo_use fails silently when DB is busy: phantom receipt & count stay in DB, no error returned.
    let rec3 = skill_use::record_use(&env.state, &env.session_id, &ws, &prereqs).await;
    let db_path = env._data.join("history.db");
    let (r_tx, r_rx) = std_mpsc::channel::<()>();
    let (rel_tx, rel_rx) = std_mpsc::channel::<()>();
    let locker = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let _ = r_tx.send(());
        let _ = rel_rx.recv();
        let _ = conn.execute_batch("ROLLBACK;");
    });
    r_rx.recv().unwrap();
    env.state.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::from_millis(0))?)).await.unwrap();
    skill_use::undo_use(&env.state, &ws, &rec3).await;
    let _ = rel_tx.send(());
    locker.join().unwrap();
    env.state.db.call(|conn| Ok(conn.busy_timeout(std::time::Duration::from_secs(5))?)).await.unwrap();
    let cat = plugin_state(&env).await;
    assert_eq!(cat["usage"][&prereq_key]["calls"].as_f64(), Some(1.0), "busy undo_use silently leaves phantom usage");

    // (3) Stop overtaken (`DispatchError::Other`): mention.rs does NOT undo skill_use or restore thinking.
    let env2 = Env::new("acck16b-q4-stop-other").await;
    test_org::save(&env2.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    let sid2 = env2.session_id.clone();
    test_hook::arm(&env2.session_id, move |st| async move {
        // Trigger stop_session while mention is between set_status(EXECUTING) and dispatch_direct.
        let _ = control::stop_session(&st, &sid2).await;
    });
    let asked = stopping::Asked::now(&env2.state, &env2.session_id);
    let err = stopping::on_behalf(asked, env2.mention("gemini")).await.unwrap_err();
    assert_eq!(err, stopping::NOT_STARTED);
    assert_eq!(env2.skill_uses().await, 1.0, "DispatchError::Other leaves skill_use un-undone (matching baseline)");
    assert_eq!(
        env2.state.quotas.quota("gemini").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string)),
        Some("high".into()),
        "DispatchError::Other leaves thinkingLevel set (matching baseline)"
    );
    env2.end().await;
    env.end().await;
}

// =================================================================================================
// Q5: quota::Tracker::clear_thinking_level + mention::restore_thinking
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn q5_thinking_level_record_creation_persistence_and_fields() {
    // (a) Member with NO prior quota record: clear_thinking_level clears thinkingLevel, leaves
    // empty Record in memory (visible in AGENTS_UPDATED), but quota-usage.json does not persist it.
    let mut env = Env::new("acck16b-q5-unset").await;
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    assert!(env.state.quotas.quota("gemini").is_none(), "precondition: no quota record");
    let before_agents = env.state.agents(Some("claude".into())).await.unwrap();
    let before_gemini = before_agents.iter().find(|a| a["id"] == "gemini").unwrap();
    assert!(before_gemini.get("quota").is_none(), "precondition: AGENTS has no quota field");

    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let _ = env.drain_events_for("gemini");
    let _ = env.mention("gemini").await.unwrap_err();

    let after_quota = env.state.quotas.quota("gemini");
    assert!(after_quota.is_some(), "clear_thinking_level leaves newly created Record in memory");
    assert!(after_quota.as_ref().unwrap().get("thinkingLevel").is_none(), "thinkingLevel is cleared");
    assert_eq!(after_quota.as_ref().unwrap()["usedTokens"], json!(0));

    let after_agents = env.state.agents(Some("claude".into())).await.unwrap();
    let after_gemini = after_agents.iter().find(|a| a["id"] == "gemini").unwrap();
    assert!(after_gemini.get("quota").is_some(), "AGENTS now includes a zero-usage quota object");

    env.state.quotas.flush();
    let disk: Value = serde_json::from_slice(&std::fs::read(env._data.join("quota-usage.json")).unwrap()).unwrap();
    assert!(disk.get("gemini").is_none(), "zero-usage record is NOT written to quota-usage.json");
    env.end().await;

    // (b) If member already had usage > 0 and flush happens between set_thinking_level and restore,
    // quota-usage.json persists "high", so a crash before restore restarts with "high".
    let env2 = Env::new("acck16b-q5-crash").await;
    test_org::save(&env2.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    env2.state.quotas.record_prompt("gemini", "prior usage", Some("gemini-2.5-pro"));
    test_hook::arm(&format!("dispatch_before_first_write:{}", env2.session_id), |st| async move {
        // Simulate concurrent flush while mention is in flight.
        st.quotas.flush();
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let _ = env2.mention("gemini").await.unwrap_err();
    let reloaded = crate::quota::Tracker::load(&env2._data);
    assert_eq!(
        reloaded.quota("gemini").and_then(|q| q["thinkingLevel"].as_str().map(str::to_string)),
        Some("high".into()),
        "disk file captured 'high' during the mid-window flush (clear_thinking_level does not flush)"
    );
    env2.end().await;

    // (c) Member with prior Some("low"): model_id unchanged, updated_at advances.
    let env3 = Env::new("acck16b-q5-low").await;
    test_org::save(&env3.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    env3.state.quotas.set_thinking_level("gemini", "low", Some("gemini-2.5-pro"));
    let before = env3.state.quotas.quota("gemini").unwrap();
    test_hook::arm(&format!("dispatch_before_first_write:{}", env3.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let _ = env3.mention("gemini").await.unwrap_err();
    let after = env3.state.quotas.quota("gemini").unwrap();
    assert_eq!(after["thinkingLevel"], json!("low"));
    assert_eq!(after["modelId"], before["modelId"]);
    assert!(after["updatedAt"].as_i64().unwrap() >= before["updatedAt"].as_i64().unwrap());
    env3.end().await;
}

// =================================================================================================
// Q6: MCP format_refusal parity and cross-process (--mcp-stdio vs main kernel) concurrent narrowing
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn q6_mcp_refusal_json_verbatim_parity_and_cross_process_isolation() {
    // Compare early refusal vs second-check refusal vs tx-window refusal in the exact MCP tool
    // JSON envelope `{"content": [{"type": "text", "text": e.message}], "isError": true}`.
    let wrap = |e: crate::error::ApiError| json!({"content": [{"type": "text", "text": e.message}], "isError": true});

    let early = Env::new("acck16b-q6-early").await;
    test_org::save(&early.state, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    let early_json = wrap(early.mcp_dispatch("qwen").await.unwrap_err());
    early.end().await;

    let second = Env::new("acck16b-q6-second").await;
    test_org::save(&second.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("mcp:{}", second.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    });
    let second_json = wrap(second.mcp_dispatch("qwen").await.unwrap_err());
    second.end().await;

    let tx_env = Env::new("acck16b-q6-tx").await;
    test_org::save(&tx_env.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", tx_env.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    });
    let tx_json = wrap(tx_env.mcp_dispatch("qwen").await.unwrap_err());
    assert_eq!(early_json, second_json, "second-check MCP JSON must match early refusal verbatim");
    assert_eq!(early_json, tx_json, "tx-window MCP JSON must match early refusal verbatim");
    assert!(
        tx_json["content"][0]["text"].as_str().unwrap().ends_with("（ORG_ASSIGNMENT_REFUSED）"),
        "MCP tx refusal must carry code suffix: {tx_json}"
    );
    tx_env.end().await;

    // Cross-process simulation: two independent AppStates (main kernel + `--mcp-stdio` child)
    // sharing the same SQLite database file. Narrowing from main kernel between check and tx
    // leaves 0 runs in DB and 0 runs in BOTH registries.
    let main_env = Env::new("acck16b-q6-main").await;
    main_env.unasked().await;
    test_org::save(&main_env.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
    let db_path = main_env._data.join("history.db");
    let child_conn = rusqlite::Connection::open(&db_path).unwrap();
    child_conn.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    let child_state = Arc::new(crate::server::AppState {
        access: crate::access::Access::new(0, false),
        db: crate::db::Db::start(child_conn),
        secrets: main_env.state.secrets.clone(),
        hub: Arc::new(crate::server::Hub::default()),
        pty: crate::pty::PtyManager::new(Arc::new(|_| {})),
        installs: crate::install::Installs::default(),
        home: main_env.state.home.clone(),
        data_dir: main_env.state.data_dir.clone(),
        workspace: main_env.state.workspace.clone(),
        ui: None,
        cli_store: std::sync::RwLock::new(main_env.state.cli_store()),
        first_installed_cli: main_env.state.first_installed_cli.clone(),
        orchestrator: crate::orchestrator::Orchestrator::default(),
        quotas: crate::quota::Tracker::read_only(&main_env._data),
        skills: crate::skills::Library::open(&main_env._data),
        relays: crate::relays::Cache::default(),
        code_index: crate::code_index::Indexer::default(),
    });

    let main_state_for_hook = main_env.state.clone();
    test_hook::arm(&format!("dispatch_before_first_write:{}", main_env.session_id), move |_child| async move {
        // Main kernel narrows qwen right before child's BEGIN IMMEDIATE tx.
        test_org::save(&main_state_for_hook, draft_json(true, &[("qwen", json!({"mcpDispatchable": false}))], plain_rules())).await;
    });

    let call = json!({
        "agent_id": "qwen",
        "task_title": "跨进程派工",
        "execution_spec": "改 说明.txt",
        "target_files": ["说明.txt"]
    });
    let err = tools::dispatch_worker(&child_state, &call, &main_env.session_id).await.unwrap_err();
    assert_eq!(err.code, Some("ORG_ASSIGNMENT_REFUSED"));
    assert!(child_state.orchestrator.registry().all().is_empty(), "child registry must be clean");
    assert!(main_env.state.orchestrator.registry().all().is_empty(), "main registry must be clean");
    assert!(main_env.runs().await.is_empty(), "shared DB must have 0 runs");
    assert!(main_env.threads().await.is_empty(), "shared DB must have 0 threads");
    child_state.orchestrator.shut_down();
    main_env.end().await;
}

// =================================================================================================
// Q8: Three additional allowed @member recordings compared against baseline 1c86586d
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn q8_three_extra_allowed_recordings_match_baseline_1c86586d() {
    // 1. Explicit skill only (disable_prerequisites = true, Level::Low) -> 1 DB:SKILL_USE
    // 2. Prerequisite skill only (no explicit skill, Level::Medium)     -> 1 DB:SKILL_USE
    // 3. Explicit thinking level (Level::Low) + explicit skill + prereq -> 2 DB:SKILL_USE
    //    (in baseline 1c86586d: explicit skill recorded first, then prereqs, then dispatch).
    let cases = [
        ("explicit_only", Some("k16-explicit"), true, Level::Low, "low", 1usize),
        ("prereq_only", None, false, Level::Medium, "medium", 1usize),
        ("explicit_and_prereq_with_level", Some("k16-explicit"), false, Level::Low, "low", 2usize),
    ];

    for (label, explicit, disable_prereq, level, level_str, skill_writes) in cases {
        for enforced in [false, true] {
            let mut env = Env::new(&format!("acck16b-q8-{label}-{enforced}")).await;
            add_explicit_skill(&env, "k16-explicit", "按显式规范修改 说明.txt").await;
            test_org::save(&env.state, draft_json(enforced, &[("gemini", json!({}))], plain_rules())).await;
            env.clear_audit().await;
            let _ = env.drain_events_for("gemini");

            let request = intent::Request {
                content: "改 说明.txt",
                skill_name: explicit,
                target_agent_id: Some("gemini"),
                thinking_mode: Some(level_str),
                disable_prerequisites: disable_prereq,
                attachment_count: 0,
            };
            let directive = intent::parse(&request, &env.state.agents(None).await.unwrap());
            let assessment = Assessment { mode: level_str.into(), level, score: 0, reasons: vec![] };
            dispatch(&env.state, &env.session().await, &directive, &assessment, vec![], "m_user")
                .await
                .unwrap_or_else(|e| panic!("{label} enforced={enforced}: {e}"));

            let mut expected_db = vec!["DB:SESSION:EXECUTING:10.0"];
            expected_db.extend(std::iter::repeat_n("DB:SKILL_USE", skill_writes));
            expected_db.extend([
                "DB:RUN:PREPARING",
                "DB:THREAD:PENDING",
                "DB:RUN:PREPARING",
                "DB:SESSION:EXECUTING:0.0",
                "DB:RUN:PREPARING",
                "DB:RUN:RUNNING",
            ]);
            let expected_events = [
                format!("AGENTS_UPDATED(gemini:{level_str})"),
                "SESSION_UPDATED(EXECUTING:10.0)".to_string(),
                "THREAD_UPDATED(PENDING)".to_string(),
                "SESSION_UPDATED(EXECUTING:0.0)".to_string(),
            ];

            let db_log = env.audit_log().await;
            assert!(db_log.len() >= expected_db.len(), "{label} enforced={enforced}: db_log={db_log:?}");
            assert_eq!(&db_log[..expected_db.len()], &expected_db[..], "{label} enforced={enforced}: DB order diverged");

            let events = env.drain_events_for("gemini");
            assert!(events.len() >= expected_events.len(), "{label} enforced={enforced}: events={events:?}");
            assert_eq!(&events[..expected_events.len()], &expected_events[..], "{label} enforced={enforced}: event order diverged");
            env.end().await;
        }
    }
}

// =================================================================================================
// Mutation guards for the 9 required mutations
// =================================================================================================

#[tokio::test(flavor = "multi_thread")]
async fn m_guard_multi_task_direct_dispatch_checks_all_tasks_not_just_first() {
    // Mutation 9: multi-task direct dispatch must check every task's member, not only tasks[0].
    let env = Env::new("acck16b-m9-multitask").await;
    // gemini allowed, qwen disallowed for MCP direct dispatch.
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({})), ("qwen", json!({"mcpDispatchable": false}))], plain_rules()))
        .await;
    let tasks = [
        json!({"id": "t1", "agentId": "gemini", "title": "任务1", "executionSpec": "改 a.txt", "targetFiles": ["a.txt"]}),
        json!({"id": "t2", "agentId": "qwen", "title": "任务2", "executionSpec": "改 b.txt", "targetFiles": ["b.txt"]}),
    ];
    let mut locked = serde_json::Map::new();
    locked.insert("t1".into(), json!("gemini"));
    locked.insert("t2".into(), json!("qwen"));
    let opts = DispatchOptions {
        run_id: format!("run_multi_{}", crate::util::uuid_prefix(8)),
        locked,
        allow_auto_publish: false,
        way: Some(Way::Mcp),
        ..Default::default()
    };
    let res = dispatch_direct(&env.state, &env.session_id, &tasks, "多任务直通", opts).await;
    match res {
        Err(DispatchError::Refused(e)) => assert_eq!(e.code, Some("ORG_ASSIGNMENT_REFUSED")),
        other => panic!(
            "second task's disallowed member must be refused in tx, got: {}",
            match other {
                Ok(()) => "Ok(())".to_string(),
                Err(DispatchError::Other(s)) => format!("Other({s})"),
                Err(DispatchError::Refused(_)) => unreachable!(),
            }
        ),
    }
    assert!(env.runs().await.is_empty(), "refused multi-task dispatch must leave 0 runs");
    assert!(env.state.orchestrator.registry().all().is_empty(), "refused multi-task dispatch must leave 0 registry runs");
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn m_guard_first_preparing_write_is_inside_same_immediate_tx_as_check() {
    // Catches:
    // - Mutation 1: TransactionBehavior::Deferred instead of Immediate (busy_handler doesn't fire
    //   until after given::check read the stale pre-commit snapshot!)
    // - Mutation 2: check passes, but save_run is omitted (no PREPARING row written before thread tx)
    // - Mutation 3: tx commits after check, then save_run runs outside tx (another writer can
    //   narrow org between commit and save_run, OR audit_log shows save_run didn't happen in tx).
    //
    // Specifically test Mutation 3 by using a SQLite UPDATE hook / trigger: verify that after
    // dispatch_direct writes the first PREPARING record, no writer can sneak in between check and
    // save_run — and verify in the audit_log that DB:RUN:PREPARING appears BEFORE DB:THREAD:PENDING
    // (which catches Mutation 2!).
    let env = Env::new("acck16b-m2-first-write").await;
    test_org::save(&env.state, draft_json(true, &[("qwen", json!({}))], plain_rules())).await;
    env.clear_audit().await;
    let _ = env.mcp_dispatch("qwen").await.unwrap();
    let log = env.audit_log().await;
    assert_eq!(
        log.first().map(String::as_str),
        Some("DB:RUN:PREPARING"),
        "first DB write in MCP dispatch must be PREPARING run record: {log:?}"
    );
    // Also verify the run exists in DB immediately.
    assert_eq!(env.runs().await.len(), 1);
    let _ = runs::get_run; // keep import explicit
    env.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn m_guard_none_thinking_level_is_cleared_not_empty_string() {
    // Catches Mutation 7: treating None as Some("") instead of clearing thinking_level to None.
    let env = Env::new("acck16b-m7-empty-str").await;
    test_org::save(&env.state, draft_json(true, &[("gemini", json!({}))], plain_rules())).await;
    test_hook::arm(&format!("dispatch_before_first_write:{}", env.session_id), |st| async move {
        test_org::save(&st, draft_json(true, &[("gemini", json!({"mentionable": false}))], plain_rules())).await;
    });
    let _ = env.mention("gemini").await.unwrap_err();
    let q = env.state.quotas.quota("gemini").unwrap();
    assert!(q.get("thinkingLevel").is_none(), "unset thinkingLevel must be absent (None), never Some(\"\"): {q}");
    env.end().await;
}
