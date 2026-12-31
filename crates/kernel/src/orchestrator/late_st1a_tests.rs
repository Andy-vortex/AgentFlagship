//! Start-up recovery of sessions whose status says someone is working (`EXECUTING` / `PLANNING`)
//! after `late::at_start` (`runs::recover_where`) and `scheduled_turn::settle_cut_off` have run,
//! before any connection or scheduled-task tick can start new work (ST1-a / ST1-a2).

use std::time::Duration;

use super::*;
use crate::db::Db;
use crate::orchestrator::scheduled_turn;
use crate::orchestrator::store::MessagePatch;

fn open_db(label: &str) -> (util::TestDir, Db) {
    let dir = util::test_dir(label);
    let opened = crate::db::open_database(&dir).unwrap();
    (dir, Db::start(opened.conn))
}

fn new_session(conn: &Connection, title: &str) -> String {
    let s = repo::create_session(
        conn,
        repo::NewSession {
            title: Some(title.into()),
            workspace_path: Some("/w".into()),
            supervisor_agent_id: Some("claude".into()),
            require_plan_approval: Some(true),
        },
        "/w",
        "claude",
    )
    .unwrap();
    s["id"].as_str().unwrap().to_string()
}

fn add_plan_card(conn: &Connection, sid: &str, plan_id: &str, status: &str, held_turn: bool, origin: Option<&str>) {
    let card = tables::add_message(conn, sid, ("claude", "主控"), "PLAN_APPROVAL_CARD", "## 方案").unwrap();
    let mut plan = json!({
        "planId": plan_id,
        "status": status,
        "planMarkdown": "## 方案",
        "proposedTasks": [],
        "revisionCount": 0,
        "feedbackHistory": [],
    });
    if let Some(origin) = origin {
        plan["originMessageId"] = json!(origin);
        plan["originalGoal"] = json!("到点的话");
    }
    if held_turn {
        plan["heldTurn"] = json!({ "reason": "supervisor_not_read_only", "trigger": "scheduled", "supervisorId": "codex" });
    }
    let patch = MessagePatch { plan_payload: Some(plan), ..Default::default() };
    tables::update_message(conn, card["id"].as_str().unwrap(), patch).unwrap();
}

/// Runs the exact start-up recovery sequence from `main.rs`:
/// 1. `late::at_start` (`replay`, `local::settle::recover_all`, `runs::recover_where`)
/// 2. `scheduled_turn::settle_cut_off` (includes `unattended::tell_cut_off`)
/// 3. `runs::put_back_working_sessions` (skipping `runs_left`)
async fn start_recovery(dir: &Path, db: &Db) -> ApiResult<Waiting> {
    let waiting = at_start(dir, db).await?;
    db.call(scheduled_turn::settle_cut_off).await?;
    let runs_left = waiting.runs_left().to_vec();
    db.call(move |conn| runs::put_back_working_sessions(conn, |id| !runs_left.iter().any(|r| r == id))).await?;
    Ok(waiting)
}

#[tokio::test]
async fn at_start_puts_back_executing_session_without_run_and_is_idempotent() {
    let (dir, db) = open_db("st1a-executing");
    let (sid_empty, sid_done) = db
        .call(|conn| {
            let sid_empty = new_session(conn, "empty-exec");
            tables::set_status(conn, &sid_empty, "EXECUTING", Some(10.0))?;

            let sid_done = new_session(conn, "done-exec");
            runs::save_run(conn, "run_prev", &json!({ "sessionId": sid_done, "phase": "PUBLISHED", "threadIds": [] }))?;
            tables::set_status(conn, &sid_done, "EXECUTING", Some(10.0))?;
            Ok((sid_empty, sid_done))
        })
        .await
        .unwrap();

    start_recovery(&dir, &db).await.unwrap();

    let (s_empty, m_empty, s_done, m_done) = db
        .call({
            let (a, b) = (sid_empty.clone(), sid_done.clone());
            move |conn| {
                Ok((
                    repo::get_session(conn, &a)?.unwrap(),
                    repo::list_messages(conn, &a)?,
                    repo::get_session(conn, &b)?.unwrap(),
                    repo::list_messages(conn, &b)?,
                ))
            }
        })
        .await
        .unwrap();

    assert_eq!(s_empty["planStatus"], "IDLE");
    assert_eq!(s_empty["progress"], 0);
    assert_eq!(m_empty.len(), 1);
    assert_eq!(m_empty[0]["type"], "SYSTEM_EVENT");
    assert_eq!(m_empty[0]["senderId"], "system");
    assert_eq!(m_empty[0]["senderName"], "恢复检查");
    let note = m_empty[0]["content"].as_str().unwrap();
    assert_eq!(note, "上次软件关掉时，这个对话还显示“执行中”，但现在没有成员在做，状态已放回。刚才发的要求要是没有结果，请重新发一次。");
    assert!(!note.contains("还没有开始") && !note.contains("没有做完") && !note.contains("已中断的运行"), "{note}");

    assert_eq!(s_done["planStatus"], "COMPLETED");
    assert_eq!(s_done["progress"], 100);
    assert_eq!(m_done.len(), 1);

    // Second start changes nothing and adds no duplicate message.
    start_recovery(&dir, &db).await.unwrap();
    let (s_empty2, m_empty2, s_done2, m_done2) = db
        .call(move |conn| {
            Ok((
                repo::get_session(conn, &sid_empty)?.unwrap(),
                repo::list_messages(conn, &sid_empty)?,
                repo::get_session(conn, &sid_done)?.unwrap(),
                repo::list_messages(conn, &sid_done)?,
            ))
        })
        .await
        .unwrap();
    assert_eq!(s_empty2, s_empty);
    assert_eq!(m_empty2, m_empty);
    assert_eq!(s_done2, s_done);
    assert_eq!(m_done2, m_done);
}

#[tokio::test]
async fn at_start_puts_back_planning_sessions_without_run() {
    let (dir, db) = open_db("st1a-planning");
    let (sid_plain, sid_plan_card, sid_held_card, sid_cut_off_held) = db
        .call(|conn| {
            let sid_plain = new_session(conn, "plain-plan");
            tables::set_status(conn, &sid_plain, "PLANNING", Some(25.0))?;

            let sid_plan_card = new_session(conn, "plan-card");
            add_plan_card(conn, &sid_plan_card, "p_wait", "PENDING", false, None);
            tables::set_status(conn, &sid_plan_card, "PLANNING", Some(10.0))?;

            let sid_held_card = new_session(conn, "held-card");
            add_plan_card(conn, &sid_held_card, "p_held", "PENDING", true, None);
            tables::set_status(conn, &sid_held_card, "PLANNING", Some(10.0))?;

            // Cut-off heldTurn: `scheduled_turn::settle_cut_off` -> `unattended::tell_cut_off` settles this first.
            let sid_cut_off_held = new_session(conn, "cut-off-held");
            let origin = tables::add_message(conn, &sid_cut_off_held, ("user", "定时任务·早会"), "USER_TEXT", "到点的话")?;
            let origin_id = origin["id"].as_str().unwrap().to_string();
            conn.execute("UPDATE messages SET source_json = '{}', planning_open = 1 WHERE id = ?", [&origin_id])?;
            add_plan_card(conn, &sid_cut_off_held, "p_cut", "APPROVED", true, Some(&origin_id));
            tables::set_status(conn, &sid_cut_off_held, "PLANNING", Some(25.0))?;

            Ok((sid_plain, sid_plan_card, sid_held_card, sid_cut_off_held))
        })
        .await
        .unwrap();

    start_recovery(&dir, &db).await.unwrap();

    let (s_plain, m_plain, s_plan_card, m_plan_card, s_held_card, m_held_card, s_cut, m_cut) = db
        .call({
            let (a, b, c, d) = (sid_plain.clone(), sid_plan_card.clone(), sid_held_card.clone(), sid_cut_off_held.clone());
            move |conn| {
                Ok((
                    repo::get_session(conn, &a)?.unwrap(),
                    repo::list_messages(conn, &a)?,
                    repo::get_session(conn, &b)?.unwrap(),
                    repo::list_messages(conn, &b)?,
                    repo::get_session(conn, &c)?.unwrap(),
                    repo::list_messages(conn, &c)?,
                    repo::get_session(conn, &d)?.unwrap(),
                    repo::list_messages(conn, &d)?,
                ))
            }
        })
        .await
        .unwrap();

    assert_eq!(s_plain["planStatus"], "IDLE");
    assert_eq!(s_plain["progress"], 0);
    assert_eq!(m_plain.len(), 1);
    let note = m_plain[0]["content"].as_str().unwrap();
    assert_eq!(
        note,
        "上次软件关掉时，这个对话还显示在规划或回答，但现在没有在进行的规划，状态已放回。刚才发的话要是没有得到回答，请重新发一次。"
    );
    assert!(!note.contains("还没有开始") && !note.contains("没有做完") && !note.contains("已中断的运行"), "{note}");

    assert_eq!(s_plan_card["planStatus"], "AWAITING_PLAN_APPROVAL");
    assert_eq!(m_plan_card.iter().filter(|m| m["type"] == "SYSTEM_EVENT").count(), 1);

    assert_eq!(s_held_card["planStatus"], "AWAITING_TURN_START");
    assert_eq!(m_held_card.iter().filter(|m| m["type"] == "SYSTEM_EVENT").count(), 1);

    // Cut-off heldTurn: only `unattended::tell_cut_off` leaves its single message, and its status is kept.
    assert_eq!((s_cut["planStatus"].as_str(), s_cut["progress"].as_i64()), (Some("IDLE"), Some(0)));
    let cut_events: Vec<_> = m_cut.iter().filter(|m| m["type"] == "SYSTEM_EVENT").collect();
    assert_eq!(cut_events.len(), 1, "expected only tell_cut_off message: {cut_events:?}");
    assert!(cut_events[0]["content"].as_str().unwrap().contains("你点了“现在开始”"), "{cut_events:?}");

    // Second start is a no-op for all sessions including the cut-off heldTurn session.
    start_recovery(&dir, &db).await.unwrap();
    let (m_plain2, m_cut2) =
        db.call(move |conn| Ok((repo::list_messages(conn, &sid_plain)?, repo::list_messages(conn, &sid_cut_off_held)?))).await.unwrap();
    assert_eq!(m_plain2, m_plain);
    assert_eq!(m_cut2, m_cut);
}

#[tokio::test]
async fn at_start_preserves_interrupted_run_and_waiting_user_sessions() {
    let dir = util::test_dir("st1a-preserve");
    let state = crate::orchestrator::exit_confirm::test_state_in(&dir, crate::pty::PtyManager::new);
    let db = &state.db;
    let (
        sid_orphan,
        sid_active_run,
        sid_interrupted_run,
        sid_wait_plan,
        sid_wait_turn,
        before_wait_plan,
        before_wait_turn,
        before_interrupted,
    ) = db
        .call(|conn| {
            let sid_orphan = new_session(conn, "orphan");
            tables::set_status(conn, &sid_orphan, "EXECUTING", Some(10.0))?;

            let sid_active_run = new_session(conn, "active-run");
            runs::save_run(conn, "run_active", &json!({ "sessionId": sid_active_run, "phase": "RUNNING", "threadIds": [] }))?;
            tables::set_status(conn, &sid_active_run, "EXECUTING", Some(40.0))?;

            let sid_interrupted_run = new_session(conn, "already-interrupted");
            let interrupted_payload =
                json!({ "sessionId": sid_interrupted_run, "phase": "INTERRUPTED", "threadIds": [], "cancelled": false });
            runs::save_run(conn, "run_interrupted", &interrupted_payload)?;
            tables::set_status(conn, &sid_interrupted_run, "EXECUTING", Some(45.0))?;
            let before_interrupted = runs::get_run(conn, "run_interrupted")?.unwrap();

            let sid_wait_plan = new_session(conn, "wait-plan");
            add_plan_card(conn, &sid_wait_plan, "p_1", "PENDING", false, None);
            tables::set_status(conn, &sid_wait_plan, "AWAITING_PLAN_APPROVAL", Some(10.0))?;
            let before_wait_plan = (repo::get_session(conn, &sid_wait_plan)?.unwrap(), repo::list_messages(conn, &sid_wait_plan)?);

            let sid_wait_turn = new_session(conn, "wait-turn");
            add_plan_card(conn, &sid_wait_turn, "p_2", "PENDING", true, None);
            tables::set_status(conn, &sid_wait_turn, "AWAITING_TURN_START", Some(0.0))?;
            let before_wait_turn = (repo::get_session(conn, &sid_wait_turn)?.unwrap(), repo::list_messages(conn, &sid_wait_turn)?);

            Ok((
                sid_orphan,
                sid_active_run,
                sid_interrupted_run,
                sid_wait_plan,
                sid_wait_turn,
                before_wait_plan,
                before_wait_turn,
                before_interrupted,
            ))
        })
        .await
        .unwrap();

    start_recovery(&dir, db).await.unwrap();

    let (s_orphan, s_active, m_active, run_active, s_interrupted, m_interrupted, run_interrupted, after_wait_plan, after_wait_turn) = db
        .call(move |conn| {
            Ok((
                repo::get_session(conn, &sid_orphan)?.unwrap(),
                repo::get_session(conn, &sid_active_run)?.unwrap(),
                repo::list_messages(conn, &sid_active_run)?,
                runs::get_run(conn, "run_active")?.unwrap(),
                repo::get_session(conn, &sid_interrupted_run)?.unwrap(),
                repo::list_messages(conn, &sid_interrupted_run)?,
                runs::get_run(conn, "run_interrupted")?.unwrap(),
                (repo::get_session(conn, &sid_wait_plan)?.unwrap(), repo::list_messages(conn, &sid_wait_plan)?),
                (repo::get_session(conn, &sid_wait_turn)?.unwrap(), repo::list_messages(conn, &sid_wait_turn)?),
            ))
        })
        .await
        .unwrap();

    // Orphan is put back.
    assert_eq!((s_orphan["planStatus"].as_str(), s_orphan["progress"].as_i64()), (Some("IDLE"), Some(0)));

    // Active run is handled by `recover_where` identically to before: IDLE, progress 40 preserved, exact message.
    assert_eq!(run_active["phase"], "INTERRUPTED");
    assert_eq!(s_active["planStatus"], "IDLE");
    assert_eq!(s_active["progress"], 40);
    assert_eq!(m_active.len(), 1);
    assert_eq!(m_active[0]["content"], "本轮执行因重启而中断，未自动重跑。");

    // Session with a prior INTERRUPTED run and EXECUTING status is put back; the run record itself
    // is unchanged field-by-field and remains visible in recovery.
    assert_eq!((s_interrupted["planStatus"].as_str(), s_interrupted["progress"].as_i64()), (Some("IDLE"), Some(0)));
    assert_eq!(run_interrupted, before_interrupted);
    assert!(crate::orchestrator::recovery::visible(&state, &run_interrupted));
    assert_eq!(m_interrupted.len(), 1);
    assert!(m_interrupted[0]["content"].as_str().unwrap().contains("还显示“执行中”"));

    // Waiting-for-user sessions are untouched field-by-field.
    assert_eq!(after_wait_plan, before_wait_plan);
    assert_eq!(after_wait_turn, before_wait_turn);
}

#[tokio::test]
async fn at_start_puts_back_planning_session_with_newly_interrupted_run() {
    let (dir, db) = open_db("st1a-plan-and-run");
    let sid = db
        .call(|conn| {
            let sid = new_session(conn, "plan-with-active-run");
            runs::save_run(conn, "run_live", &json!({ "sessionId": sid, "phase": "RUNNING", "threadIds": [] }))?;
            tables::set_status(conn, &sid, "PLANNING", Some(25.0))?;
            Ok(sid)
        })
        .await
        .unwrap();

    start_recovery(&dir, &db).await.unwrap();

    let (session, msgs, run) = db
        .call({
            let sid = sid.clone();
            move |conn| {
                Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_messages(conn, &sid)?, runs::get_run(conn, "run_live")?.unwrap()))
            }
        })
        .await
        .unwrap();

    assert_eq!(run["phase"], "INTERRUPTED");
    assert_eq!((session["planStatus"].as_str(), session["progress"].as_i64()), (Some("IDLE"), Some(0)));
    assert_eq!(msgs.len(), 2, "expected one interrupted-run note and one planning-reset note: {msgs:?}");
    assert_eq!(msgs[0]["content"], "本轮执行因重启而中断，未自动重跑。");
    assert!(msgs[1]["content"].as_str().unwrap().contains("还显示在规划或回答"));

    // Second start changes nothing and adds no duplicate message.
    start_recovery(&dir, &db).await.unwrap();
    let msgs2 = db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    assert_eq!(msgs2, msgs);
}

#[tokio::test]
async fn second_start_finishes_session_put_back_after_crash_between_steps() {
    let (dir, db) = open_db("st1a-second-start");
    let (sid_plan, sid_exec) = db
        .call(|conn| {
            let sid_plan = new_session(conn, "crash-mid-start-plan");
            runs::save_run(conn, "run_mid", &json!({ "sessionId": sid_plan, "phase": "RUNNING", "threadIds": [] }))?;
            tables::set_status(conn, &sid_plan, "PLANNING", Some(25.0))?;

            let sid_exec = new_session(conn, "crash-mid-start-exec");
            tables::set_status(conn, &sid_exec, "EXECUTING", Some(10.0))?;
            Ok((sid_plan, sid_exec))
        })
        .await
        .unwrap();

    // First start completes `at_start` (`recover_where`), then crashes before `settle_cut_off` / `put_back_working_sessions`.
    at_start(&dir, &db).await.unwrap();
    let (s_plan_mid, s_exec_mid, run_mid) = db
        .call({
            let (a, b) = (sid_plan.clone(), sid_exec.clone());
            move |conn| {
                Ok((repo::get_session(conn, &a)?.unwrap(), repo::get_session(conn, &b)?.unwrap(), runs::get_run(conn, "run_mid")?.unwrap()))
            }
        })
        .await
        .unwrap();
    assert_eq!(run_mid["phase"], "INTERRUPTED");
    assert_eq!(s_plan_mid["planStatus"], "PLANNING");
    assert_eq!(s_exec_mid["planStatus"], "EXECUTING");

    // Second start runs the full sequence and finishes putting back both sessions.
    start_recovery(&dir, &db).await.unwrap();
    let (s_plan_after, m_plan_after, s_exec_after, m_exec_after) = db
        .call({
            let (a, b) = (sid_plan.clone(), sid_exec.clone());
            move |conn| {
                Ok((
                    repo::get_session(conn, &a)?.unwrap(),
                    repo::list_messages(conn, &a)?,
                    repo::get_session(conn, &b)?.unwrap(),
                    repo::list_messages(conn, &b)?,
                ))
            }
        })
        .await
        .unwrap();
    assert_eq!((s_plan_after["planStatus"].as_str(), s_plan_after["progress"].as_i64()), (Some("IDLE"), Some(0)));
    assert_eq!(m_plan_after.len(), 2);
    assert_eq!(m_plan_after[0]["content"], "本轮执行因重启而中断，未自动重跑。");
    assert!(m_plan_after[1]["content"].as_str().unwrap().contains("还显示在规划或回答"));

    assert_eq!((s_exec_after["planStatus"].as_str(), s_exec_after["progress"].as_i64()), (Some("IDLE"), Some(0)));
    assert_eq!(m_exec_after.len(), 1);
    assert!(m_exec_after[0]["content"].as_str().unwrap().contains("还显示“执行中”"));

    // Third start is a no-op.
    start_recovery(&dir, &db).await.unwrap();
    let (m_plan_3, m_exec_3) =
        db.call(move |conn| Ok((repo::list_messages(conn, &sid_plan)?, repo::list_messages(conn, &sid_exec)?))).await.unwrap();
    assert_eq!(m_plan_3, m_plan_after);
    assert_eq!(m_exec_3, m_exec_after);
}

#[tokio::test]
async fn at_start_leaves_session_with_runs_left_untouched() {
    let (dir, db) = open_db("st1a-runs-left");
    let (sid, before) = db
        .call(|conn| {
            conn.busy_timeout(Duration::ZERO)?;
            let sid = new_session(conn, "in-flight");
            runs::save_run(conn, "run_in_flight", &json!({ "sessionId": sid, "phase": "RUNNING", "threadIds": [] }))?;
            tables::set_status(conn, &sid, "EXECUTING", Some(30.0))?;
            let before = repo::get_session(conn, &sid)?.unwrap();
            Ok((sid, before))
        })
        .await
        .unwrap();

    // Put a pending late verdict for `run_in_flight` on disk and hold the DB write lock so `replay`
    // puts `run_in_flight` into `runs_left` and `waiting`.
    let record = Record::Run {
        run_id: "run_in_flight".into(),
        snapshot: json!({ "sessionId": sid, "phase": "PUBLISHED", "threadIds": [] }),
        message: None,
        threads: vec![],
    };
    keep_file(&dir, &record);

    let writer = crate::db::open_database(&dir).unwrap().conn;
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let waiting = start_recovery(&dir, &db).await.unwrap();
    assert_eq!(waiting.0.len(), 1);
    assert_eq!(waiting.runs_left(), &["run_in_flight".to_string()]);
    writer.execute_batch("COMMIT").unwrap();

    let (after, msgs, run) = db
        .call(move |conn| {
            Ok((repo::get_session(conn, &sid)?.unwrap(), repo::list_messages(conn, &sid)?, runs::get_run(conn, "run_in_flight")?.unwrap()))
        })
        .await
        .unwrap();
    assert_eq!(after, before);
    assert!(msgs.is_empty());
    assert_eq!(run["phase"], "RUNNING");
}

#[tokio::test]
async fn at_start_reports_database_busy_when_orphan_session_needs_write() {
    let (dir, db) = open_db("st1a-busy");
    db.call(|conn| {
        conn.busy_timeout(Duration::ZERO)?;
        let sid = new_session(conn, "orphan-busy");
        tables::set_status(conn, &sid, "EXECUTING", Some(10.0))?;
        Ok(())
    })
    .await
    .unwrap();

    let writer = crate::db::open_database(&dir).unwrap().conn;
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let err = match start_recovery(&dir, &db).await {
        Ok(_) => panic!("expected DATABASE_BUSY"),
        Err(err) => err,
    };
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(err.code, Some("DATABASE_BUSY"));
}
