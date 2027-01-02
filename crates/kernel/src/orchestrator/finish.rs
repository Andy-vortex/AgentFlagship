//! The end of a run (`finishManagedRun`, `requeueReviewedTasks`, `recomputeSessionCompletion`):
//! the candidate is checked with the authorized scripts, reviewed, merged when the review passes,
//! and the run's result posted as one `EXECUTION_FEEDBACK` message.
//!
//! The finish holds the run's lock from start to end, so no worker result lands in between; a
//! stop reaches it through the run's abort channel.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::batch_review::{Outcome, review_candidate};
use super::carry_on;
use super::claude_quota::QuotaStop;
use super::delivery::{self, Reason};
use super::git_run::{Found, RunIntegration};
use super::managed::{Run, RunCtl, RunRef, emit, get_thread, persist_logged, update_thread};
use super::position_limits::{self, HELD};
use super::stopping;
use super::take_back::CARD_BEFORE;
use super::text::js_head;
use crate::error::ApiResult;
use crate::server::Shared;
use crate::{logging, repo, util};

const CANCELLED: &str = "本轮已取消，未合入任何候选结果。";

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// `addMessage` with a linked thread.
pub fn add_linked(
    conn: &Connection,
    session_id: &str,
    sender: (&str, &str),
    kind: &'static str,
    content: &str,
    thread: Option<&str>,
) -> ApiResult<Value> {
    let message = super::store::add_message(conn, session_id, sender, kind, content)?;
    let Some(thread) = thread else { return Ok(message) };
    let id = message["id"].as_str().unwrap_or_default().to_string();
    conn.execute("UPDATE messages SET linked_thread_id = ? WHERE id = ?", [thread, id.as_str()])?;
    Ok(repo::get_message(conn, &id)?.unwrap_or(message))
}

/// `recomputeSessionCompletion`: the session's progress follows its newest run.
pub async fn recompute_completion(state: &Shared, session_id: &str) {
    recompute(state, session_id, None).await
}

/// The newest run of the session that is at work. Asked in the job of the database that stores what follows from it:
/// there it takes turns with the ends of runs, and is not out of date when one has ended meanwhile. A run whose end
/// is stored is over, though it is given back a moment later.
pub(super) fn working(state: &Shared, conn: &Connection, session_id: &str) -> ApiResult<Option<Arc<RunCtl>>> {
    for (_, ctl) in state.orchestrator.registry().runs_of_session(session_id).into_iter().rev() {
        let ended = ctl.feedback.load(Ordering::SeqCst)
            || ctl.is_finalizing() && super::runs::get_run(conn, &ctl.run_id)?.is_some_and(|run| !super::late::at_work(&run));
        if !ended {
            return Ok(Some(ctl));
        }
    }
    Ok(None)
}

pub(crate) async fn recompute(state: &Shared, session_id: &str, completed: Option<(&str, bool)>) {
    let (sid, completed, st) = (session_id.to_string(), completed.map(|(id, success)| (id.to_string(), success)), state.clone());
    let updated = state
        .db
        .call(move |conn| {
            let runs = st.orchestrator.registry().runs_of_session(&sid);
            let Some(session) = repo::get_session(conn, &sid)? else { return Ok(None) };
            if let Some(active) = working(&st, conn, &sid)? {
                let progress = progress_of(conn, &active.thread_ids())?;
                return super::store::set_status(conn, &sid, "EXECUTING", Some(progress));
            }
            let Some((id, success)) = completed else { return Ok(None) };
            let Some(at) = runs.iter().position(|(_, c)| c.run_id == id) else { return Ok(None) };
            // With a newer run, which has told its own end, this one says only that nobody works any more.
            let newest = at + 1 == runs.len();
            // The session is at rest since the end was stored, and may have been asked for something new since.
            let went_on = ["PLANNING", super::store::AWAITING_PLAN, super::store::AWAITING_START]
                .contains(&session["planStatus"].as_str().unwrap_or_default());
            if went_on || !newest && session["planStatus"] != "EXECUTING" {
                return Ok((!newest).then_some(session));
            }
            let (progress, status) = at_rest(conn, &runs[at].1.thread_ids(), success)?;
            // Stored with the end already: only told. Written again it would count as the last thing the user's
            // projects saw, and move this one before what was touched while the candidate was put away.
            if session["planStatus"] == status && session["progress"].as_f64() == Some(progress) {
                return Ok(Some(session));
            }
            super::store::set_status(conn, &sid, status, Some(progress))
        })
        .await;
    if let Ok(Some(session)) = updated {
        emit(state, "SESSION_UPDATED", "session", session);
    }
}

/// What the review says of task `id`, for the member that does it again.
fn feedback_for(id: &str, reasons: &[Reason], criteria: &[(String, String, String)], sha: &str) -> String {
    let feedback: Vec<String> = reasons
        .iter()
        .filter(|r| r.tasks.iter().any(|t| t == id))
        .map(|r| {
            let mut parts = vec![js_head(&r.message, 500).to_string(), format!("候选 SHA {sha}")];
            for (cid, description, owner) in criteria {
                if owner == id && r.criteria.contains(cid) {
                    parts.push(format!("仅修正 {cid}：{}", js_head(description, 300)));
                }
            }
            parts.push(format!("证据 {}", r.evidence.join("、")));
            parts.push(format!("验收项 {}", r.criteria.join("、")));
            parts.join(" · ")
        })
        .collect();
    feedback.join("；")
}

/// The progress of a run that is not completed.
pub(super) fn progress_of(conn: &Connection, threads: &[String]) -> ApiResult<f64> {
    let (mut sum, mut n) = (0.0, 0.0);
    for id in threads {
        if let Some(t) = super::runs::get_thread(conn, id)? {
            sum += t["progress"].as_f64().unwrap_or(0.0);
            n += 1.0;
        }
    }
    Ok((sum / f64::max(n, 1.0)).round().min(99.0))
}

/// The progress and status of a session whose last run at work, with these threads, has ended.
pub(super) fn at_rest(conn: &Connection, threads: &[String], success: bool) -> ApiResult<(f64, &'static str)> {
    Ok(if success { (100.0, "COMPLETED") } else { (progress_of(conn, threads)?, "IDLE") })
}

/// `requeueReviewedTasks`.
pub(super) async fn requeue(state: &Shared, run: &mut Run, reasons: &[Reason], sha: &str) -> bool {
    let targeted: Vec<String> = reasons.iter().flat_map(|r| r.tasks.clone()).collect();
    if targeted.is_empty() || reasons.iter().any(|r| r.tasks.is_empty() || r.criteria.is_empty()) {
        return false;
    }
    // One click on "go on" is one start: what the review says of it is told, and the user decides.
    if carry_on::going_on(run) {
        return false;
    }
    let criteria = delivery::criteria_for(&run.tasks);
    // The account of a member ran out: starting again would be paid for by the user and most likely stop at the
    // same place. What the review asks for is kept for the user's own "go on".
    if delivery::unfinished(&run.tasks, &run.attempts()).is_some() {
        let sent: serde_json::Map<String, Value> =
            targeted.iter().map(|id| (id.clone(), json!(feedback_for(id, reasons, &criteria, sha)))).collect();
        run.evidence.insert(carry_on::SENT_BACK.into(), json!({"sha": sha, "tasks": sent}));
        return false;
    }
    let affected = delivery::affected_tasks(&run.tasks, &targeted);
    let mut threads = Vec::new();
    for id in &affected {
        let thread = get_thread(state, run.thread_of(id).unwrap_or_default()).await;
        let kept = match &thread {
            Some(t) => position_limits::before_rework(state, &run.run_id, id, t).await,
            None => None,
        };
        match kept.map(|k| k.thread) {
            Some(t) if t["attempt"].as_i64().unwrap_or(1) < t["maxAttempts"].as_i64().unwrap_or(3) => threads.push((id.clone(), t)),
            _ => return false,
        }
    }
    for (id, thread) in threads {
        let feedback = feedback_for(&id, reasons, &criteria, sha);
        update_thread(
            state,
            s(&thread, "id"),
            json!({"status": "PENDING", "progress": 0, "attempt": thread["attempt"].as_i64().unwrap_or(1) + 1, "logSnapshot": "",
                   "reworkReason": if feedback.is_empty() { "前置任务重新交付，原验证结果作废".to_string() } else { feedback }, "latestLine": "等待本项返工或前置交付"}),
        )
        .await;
        run.states.insert(id.clone(), super::managed::TaskState::Pending);
        run.commits.remove(&id);
        let direct = targeted.contains(&id);
        for a in run.attempts_mut().iter_mut().filter(|a| a["taskId"] == id.as_str() && a["invalidated"] != true) {
            if a.get("after").is_some_and(|x| !x.is_null()) {
                a["rework"] = json!(if direct { "direct" } else { "downstream" });
            }
            a["invalidated"] = json!(true);
        }
    }
    run.finalizing = false;
    set_finalizing(state, &run.run_id, false);
    persist_logged(state, run, "RUNNING").await;
    super::dispatch::schedule(state);
    true
}

fn set_finalizing(state: &Shared, run_id: &str, value: bool) {
    if let Some((_, ctl)) = state.orchestrator.registry().run(run_id) {
        ctl.set_finalizing(value);
    }
}

fn release(state: &Shared, run_id: &str) {
    if let Some((_, ctl)) = state.orchestrator.registry().run(run_id) {
        ctl.reported();
    }
}

/// `finishManagedRun`.
pub async fn finish(state: &Shared, run_ref: RunRef) {
    // A run that goes back to its card needs the turn for that, and whoever has the turn may wait for the run's lock.
    let mut turn = None;
    let mut run = loop {
        let run = run_ref.lock().await;
        if turn.is_some() || !run.may_go_back() {
            break run;
        }
        let run_id = run.run_id.clone();
        drop(run);
        turn = Some(super::take_back::alone(state, &run_id).await);
    };
    if run.finalizing || run.feedback_emitted || state.orchestrator.shutting_down() {
        return;
    }
    run.finalizing = true;
    set_finalizing(state, &run.run_id, true);
    if let Some(turn) = turn.filter(|_| run.may_go_back()) {
        return never_began(state, &mut run, &turn).await;
    }
    if run.evidence.contains_key(CARD_BEFORE) {
        run.evidence.insert(CARD_BEFORE.into(), Value::Null);
    }
    let candidate = run.integration.clone();
    let mut sha = match &candidate {
        Some(c) => c.source_ref().await,
        None => String::new(),
    };
    run.candidate_sha = sha.clone();
    run.evidence.insert("blockReason".into(), json!("INSUFFICIENT_EVIDENCE"));
    let threads: Vec<Value> = {
        let mut out = Vec::new();
        for id in run.thread_ids.clone() {
            if let Some(t) = get_thread(state, &id).await {
                out.push(t);
            }
        }
        out
    };
    let changed = candidate.as_ref().is_some_and(|c| sha != c.original_head);
    let attempts = run.attempts();
    let failed: Vec<String> = run
        .tasks
        .iter()
        .map(|t| s(t, "id").to_string())
        .filter(|id| run.states.get(id) == Some(&super::managed::TaskState::Failed))
        .collect();
    let exits: Vec<String> = failed
        .iter()
        .filter(|id| {
            attempts.iter().rev().find(|a| a["taskId"] == id.as_str()).is_some_and(|last| {
                last["checkpoint"].is_object()
                    && last["threadId"].as_str() == run.thread_of(id)
                    && last["receipt"] == "FAILED"
                    && last.get("after").is_none_or(Value::is_null)
            })
        })
        .cloned()
        .collect();
    let line_of = |id: &str| threads.iter().find(|t| Some(s(t, "id")) == run.thread_of(id)).map_or("", |t| s(t, "latestLine"));
    // Not started, as it could not be read who may work: nothing of theirs is lost, and nothing of the yes is used up.
    let unread: Vec<String> = failed
        .iter()
        .filter(|id| line_of(id) == super::dispatch::UNREAD)
        .filter(|id| !attempts.iter().any(|a| a["threadId"].as_str() == run.thread_of(id)))
        .cloned()
        .collect();
    // The same for one that positions keep everybody from. Why, by task.
    let barred: Vec<(String, String)> =
        failed.iter().filter_map(|id| Some((id.clone(), line_of(id).strip_prefix(super::dispatch::BARRED)?.to_string()))).collect();
    let held: Vec<String> = barred
        .iter()
        .map(|(id, _)| id.clone())
        .filter(|id| !attempts.iter().any(|a| a["threadId"].as_str() == run.thread_of(id)))
        .collect();
    let barred_for: String = {
        let title = |id: &str| run.tasks.iter().find(|t| t["id"] == id).map_or(id, |t| s(t, "title")).to_string();
        barred.iter().map(|(id, why)| format!("“{}”：{why}", title(id))).collect()
    };
    // Deliveries refused by position at stage time: worktrees stay intact, and a recovery card is left.
    let run_view = run.snapshot("REVIEWING", None);
    let refused: Vec<String> = position_limits::refused_tasks(&run_view).into_iter().filter(|id| failed.contains(id)).collect();
    let refused_lines: Vec<String> = refused
        .iter()
        .map(|id| {
            let line = line_of(id);
            let why = line.strip_prefix(HELD).unwrap_or(line);
            format!("{id}：{why}")
        })
        .collect();
    let has_refused = !refused.is_empty();
    let refused_relaxable = refused.iter().any(|id| {
        attempts.iter().rev().find(|a| a["taskId"] == id.as_str()).is_some_and(|last| last[position_limits::REFUSED]["relaxable"] == true)
    });
    let refused_has_files = refused.iter().any(|id| {
        attempts
            .iter()
            .rev()
            .find(|a| a["taskId"] == id.as_str())
            .is_some_and(|last| last[position_limits::REFUSED]["files"].as_array().is_some_and(|f| !f.is_empty()))
    });
    let open = [exits.clone(), unread.clone(), held.clone(), refused.clone()].concat();
    let downstream = delivery::affected_tasks(&run.tasks, &open);
    let ended = run.stops.ended_tasks();
    let other_blocked = failed
        .iter()
        .any(|t| !open.contains(t) && !(downstream.contains(t) && !attempts.iter().any(|a| a["threadId"].as_str() == run.thread_of(t))));
    let relay = ended.is_empty() && !open.is_empty() && !other_blocked;
    persist_logged(state, &run, "REVIEWING").await;
    let outcome: Result<Outcome, String> = if has_refused && candidate.is_some() && !sha.is_empty() {
        // Invariant: any run with an unhandled position-refused delivery always leaves a recovery card
        // with the candidate and member worktree intact, regardless of other failures, carry_on, or stop.
        run.evidence.insert("blockReason".into(), json!(if ended.is_empty() { "WORK_INCOMPLETE" } else { stopping::TASK_ENDED }));
        let rid = run.run_id.clone();
        let planned = state
            .db
            .call(move |conn| Ok(super::runs::get_run(conn, &rid)?.is_some_and(|r| super::runs::truthy(&r["planId"]))))
            .await
            .unwrap_or(false);
        let stopped = run.cancelled || run.aborted() || !ended.is_empty();
        let reassign = if planned { position_limits::Reassign::Allowed(None) } else { position_limits::Reassign::Disallowed };
        let can_relax = planned && !stopped && !other_blocked && refused_relaxable;
        let can_recollect = can_relax && refused_has_files;
        let way = position_limits::way_out_text(reassign, can_relax, can_recollect, refused_has_files && !stopped && !other_blocked, true);
        let lead = if run.cancelled || run.aborted() {
            format!("你中止了这一轮，但有 {} 项交付被职位限制拦下，未合入。", refused.len())
        } else {
            format!("有 {} 项交付被职位限制拦下，未合入。", refused.len())
        };
        let refused_lines: Vec<String> =
            if planned { refused_lines } else { refused_lines.into_iter().map(|line| position_limits::planless_why(&line)).collect() };
        let result = format!("{lead}{}成果目录已保留，{way}", refused_lines.join("；"));
        Ok(Outcome::Done { phase: "INTERRUPTED", result, reviewed: false, keep: true })
    } else if run.cancelled || run.aborted() {
        Ok(Outcome::Done { phase: "INTERRUPTED", result: CANCELLED.into(), reviewed: false, keep: changed })
    } else if carry_on::going_on(&run) && ended.is_empty() && (candidate.is_none() || !failed.is_empty()) {
        // Before `not_begun`: members have worked for this run, and what it goes back to is its delivery, not its card.
        let result = if carry_on::unbegun(&run) {
            let why = run.why_unstarted().unwrap_or_else(|| "没有成员能启动".into());
            format!("{why}。没有启动任何成员，次数没有少。")
        } else if carry_on::any_refused(&run) {
            "有任务做完了，但做出来的没能收进候选（原因和位置在上面），没有再复核。".into()
        } else {
            "有任务没有交回可以用的结果，没有再复核。".into()
        };
        Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true })
    } else if let Some(why) = run.not_begun.clone().filter(|_| attempts.is_empty()) {
        run.evidence.remove("blockReason");
        let result = format!("{why}。这一轮还没有开始，项目的文件没有任何改动。请在恢复区点“继续剩余任务”，会重新核对后再开始。");
        Ok(Outcome::Done { phase: "INTERRUPTED", result, reviewed: false, keep: false })
    } else if candidate.is_some() && !sha.is_empty() && relay {
        run.evidence.insert("blockReason".into(), json!("WORK_INCOMPLETE"));
        let mut exhausted = false;
        for id in &exits {
            let saved = get_thread(state, run.thread_of(id).unwrap_or_default()).await.and_then(|t| t["maxAttempts"].as_i64());
            let task_attempts: Vec<Value> = attempts.iter().filter(|a| a["taskId"] == id.as_str()).cloned().collect();
            exhausted |= relay_exhausted(&task_attempts, saved);
        }
        let not_begun =
            format!("读不到成员和路由设置，有 {} 项没有派工，未合入。可以在恢复区点“继续剩余任务”接着做，或结束这一轮。", unread.len());
        let exited = format!(
            "{} 项 CLI 异常退出，已保留候选和未交付的工作树，未自动重试或合入。{}",
            exits.len(),
            if exhausted { "有任务已用尽尝试预算，请人工核对。" } else { "请在断点接力中核对后再续做。" }
        );
        let kept_from = format!(
            "按组织架构不能派工，有 {} 项没有开始，未合入。{barred_for}能派工以后，可以在恢复区点“继续剩余任务”接着做，或结束这一轮。",
            held.len()
        );
        let told = [(!exits.is_empty(), exited), (!unread.is_empty(), not_begun), (!held.is_empty(), kept_from)];
        let result: String = told.into_iter().filter(|(is_so, _)| *is_so).map(|(_, text)| text).collect();
        Ok(Outcome::Done { phase: "INTERRUPTED", result, reviewed: false, keep: changed })
    } else if candidate.is_none() || sha.is_empty() || !failed.is_empty() {
        run.evidence.insert("blockReason".into(), json!(if ended.is_empty() { "WORK_INCOMPLETE" } else { stopping::TASK_ENDED }));
        let mut limits = Vec::new();
        if !barred_for.is_empty() {
            limits.push(format!("按组织架构不能派工：{barred_for}"));
        }
        if !ended.is_empty() {
            let titles = run.tasks.iter().filter(|t| ended.iter().any(|e| t["id"] == e.as_str())).map(|t| format!("“{}”", s(t, "title")));
            limits.push(format!("你中止了{}，所以这一轮不会合入。", titles.collect::<Vec<_>>().join("、")));
        }
        let mut stage_refused = false;
        for id in failed.iter().filter(|id| !ended.contains(id)) {
            if let Some(last) = attempts.iter().rev().find(|a| a["taskId"] == id.as_str() && a["invalidated"] != true)
                && let Some(note) = carry_on::stage_refused_note(last)
            {
                // With a task that the user ended the recovery list does not show the run: the note says where it is.
                let list = if ended.is_empty() { "，也可以在恢复区查看并结束这一轮" } else { "" };
                limits.push(format!("{id}：{note}{list}。"));
                stage_refused = true;
                continue;
            }
            if let Some(t) = get_thread(state, run.thread_of(id).unwrap_or_default()).await
                && (position_limits::told(&t).is_some() || t["attempt"].as_i64() >= t["maxAttempts"].as_i64())
            {
                if let Some(why) = position_limits::told(&t) {
                    limits.push(format!("{id} {HELD}{why}"));
                    continue;
                }
                let summary = t["receipt"]["summary"].as_str().unwrap_or("未交付");
                limits.push(format!("{id} 已用尽 {}/{} 次尝试：{}", t["attempt"], t["maxAttempts"], js_head(summary, 180)));
            }
        }
        Ok(Outcome::Done {
            phase: "BLOCKED",
            result: format!("本轮存在未完成或未交付任务，未合入。{}", limits.join("；")),
            reviewed: false,
            keep: changed || stage_refused,
        })
    } else if !changed {
        let files: Vec<String> = run
            .tasks
            .iter()
            .flat_map(|t| t["targetFiles"].as_array().cloned().unwrap_or_default())
            .filter_map(|f| f.as_str().map(str::to_string))
            .collect();
        let requires = run.tasks.iter().any(|t| t["role"] == "implement" || t["role"] == "docs")
            || super::intent::should_split_verification(&run.user_goal, 0, files.len());
        Ok(Outcome::Done {
            phase: if requires { "BLOCKED" } else { "NO_CHANGES" },
            result: if requires { "本轮未生成可验收的 Git 变更。" } else { "本轮结果已回传，无代码变更。" }.into(),
            reviewed: false,
            keep: false,
        })
    } else {
        review_candidate(state, &mut run, &sha).await
    };
    let (mut phase, mut result, mut reviewed, mut keep) = match outcome {
        Ok(Outcome::Requeued) => return,
        Ok(Outcome::Done { phase, result, reviewed, keep }) => (phase, result, reviewed, keep),
        Err(e) => {
            logging::error("REVIEW", "批次收尾失败", json!({"error": e}));
            let permission = run.evidence.get("blockReason") == Some(&json!("CHECK_PERMISSION"));
            (
                "BLOCKED",
                if permission {
                    "验证授权已变更，未继续复核或合入。"
                } else {
                    "候选验收流程中断，未确认合入。"
                }
                .to_string(),
                false,
                changed,
            )
        }
    };
    // From here on the end is fixed: a stop came before this, or it finds the run over.
    if !run.stops.close() {
        run.cancelled = true;
        if phase != "INTERRUPTED" {
            (phase, result, reviewed, keep) = ("INTERRUPTED", CANCELLED.into(), false, changed || has_refused);
        } else if has_refused {
            keep = true;
        }
    }
    // A "go on" is over. A new delivery that passed its review takes the place of the one before, whose commits it holds.
    // The user's stop ends the run, and leaves both. After anything else the run is what it was before the click.
    // If a delivery was refused by position, keep the forked candidate and worktree open as INTERRUPTED for recovery.
    let (mut beside, mut back, mut placed) = (None, false, false);
    if carry_on::going_on(&run) {
        if has_refused && candidate.is_some() && !sha.is_empty() {
            beside = candidate.as_ref().and_then(|c| c.origin()).map(|origin| (origin, true));
            run.evidence.insert(carry_on::CONTINUED.into(), Value::Null);
        } else if run.cancelled || run.aborted() || !ended.is_empty() {
            if let Some(stopped) = carry_on::stopped(&mut run).await {
                result = format!("{result}\n\n{}", stopped.told);
                (keep, placed, sha, beside) = (true, true, stopped.sha, stopped.beside);
            }
        } else if !(reviewed && phase == "REVIEWED") {
            if let Some(before) = carry_on::put_back(&mut run).await {
                let now = run.snapshot(before.phase, None);
                result = format!("续做没有做成，{}\n\n这一次：{result}", carry_on::back_again(&now, &before.stands));
                placed = before.stands != Found::There;
                (phase, reviewed, keep, back) = (before.phase, false, true, true);
                (sha, beside) = (before.sha, before.fork);
            }
        } else {
            beside = candidate.as_ref().and_then(|c| c.origin()).map(|origin| (origin, false));
            run.evidence.insert(carry_on::CONTINUED.into(), Value::Null);
        }
    }
    report(state, &mut run, &threads, &sha, relay && !back, Ended { phase, result, reviewed, keep, back, placed, beside }).await;
}

/// The end of a run that was approved on a card and of which no member was started: the card waits again.
async fn never_began(state: &Shared, run: &mut Run, turn: &super::take_back::Turn) {
    run.stops.close();
    run.feedback_emitted = true;
    let why = run.why_unstarted().unwrap_or_else(|| "没有成员能启动".into());
    if let Some(candidate) = run.integration.take()
        && let Err(e) = candidate.close(false).await
    {
        logging::warn("RUN", "没有用上的候选工作树未清理", json!({"runId": run.run_id, "error": e.to_string()}));
    }
    // Out of the way first: once the card waits, the next click on it registers a run of the same id.
    let registry = state.orchestrator.registry();
    let ctl = registry.run(&run.run_id).map(|(_, ctl)| ctl);
    registry.remove(&run.run_id);
    #[cfg(test)]
    super::take_back::reach(state, super::wrap_up::At::Ending).await;
    let told = super::take_back::take_back(state, turn, &run.workspace_key, &why).await;
    let Some(ctl) = ctl else { return };
    let first = ctl.answer(Err(told.clone()));
    ctl.reported();
    // The click was answered long ago.
    if !first {
        state.hub.broadcast(&json!({"type": "ERROR", "message": told, "sessionId": run.session_id}));
    }
}

/// What the review of a run came to. `keep`: its candidate branch stays.
pub(super) struct Ended {
    pub phase: &'static str,
    pub result: String,
    pub reviewed: bool,
    pub keep: bool,
    /// The run is what it was before a "go on".
    pub back: bool,
    /// The result says already where everything is and what can be done.
    pub placed: bool,
    /// Another candidate of the run that nobody needs any more, and whether its branch stays.
    pub beside: Option<(Arc<RunIntegration>, bool)>,
}

/// The task that `thread` is or was of.
fn task_of(run: &Run, attempts: &[Value], thread: &Value) -> Option<String> {
    let now = run.threads.iter().find(|(_, th)| thread["id"] == th.as_str()).map(|(id, _)| id.clone());
    now.or_else(|| attempts.iter().find(|a| a["threadId"] == thread["id"]).map(|a| s(a, "taskId").to_string()))
}

/// The last part of `finishManagedRun`: stores the end of the run with its message, and puts the candidate away.
pub(super) async fn report(state: &Shared, run: &mut Run, threads: &[Value], sha: &str, relay: bool, ended: Ended) {
    let Ended { phase, mut result, reviewed, keep, back, placed, beside } = ended;
    let candidate = run.integration.clone();
    let candidate_label = match &candidate {
        Some(c) if sha != c.original_head => format!("候选分支：`{}`（`{}`）。", c.candidate_branch, &sha[..12.min(sha.len())]),
        _ => String::new(),
    };
    // The branch lives in the internal copy, where the user has no business.
    let local = run.evidence.get("targetKind") == Some(&json!(crate::local::work::LOCAL_FOLDER));
    // Without a plan a result that passed says already where it is.
    let told = phase == "REVIEWED" && candidate.as_ref().is_some_and(|c| result.contains(&c.candidate_branch));
    if !candidate_label.is_empty() && keep && !local && !placed && !told {
        result.push_str(&format!("\n\n{candidate_label}"));
    }
    let attempts = run.attempts();
    let unfinished = delivery::unfinished(&run.tasks, &attempts);
    // Whether its user can go on with it in the recovery list; its candidate stays for that.
    let resumed = run.evidence.get("resumed") == Some(&json!(true));
    let waits = unfinished.is_some()
        && (resumed || run.allow_auto_publish || back)
        && !run.cancelled
        && matches!(phase, "REVIEWED" | "NEEDS_REWORK" | "BLOCKED")
        && run.stops.ended_tasks().is_empty();
    if let Some(told) = &unfinished {
        let again = carry_on::tasks(&json!({"tasks": run.tasks, "attempts": attempts}));
        // The new threads of a go have the limits of those before.
        let limit = |id: &str| threads.iter().find(|t| task_of(run, &attempts, t).as_deref() == Some(id))?["maxAttempts"].as_i64();
        let tries = carry_on::tries_left(&attempts, &again, limit);
        // The recovery list offers no going on then either.
        let refused = !super::recovery_state::refused_in(&attempts).is_empty();
        let told =
            if waits && (refused || tries == super::recovery::Tries::NONE) { QuotaStop::without_going_on(told) } else { told.clone() };
        result.push_str(&format!("\n\n{told}"));
        if waits && !placed && !refused {
            result.push_str(&format!("\n{}", carry_on::what_now(&run.snapshot(phase, None), tries)));
        }
    }
    let mut receipt_lines = Vec::new();
    for t in threads {
        let again = task_of(run, &attempts, t).is_some_and(|id| {
            attempts.iter().any(|a| a["taskId"] == id.as_str() && a["threadId"] != t["id"] && a["unfinished"].is_string())
        });
        let again =
            if again { "（之前因为账号的用量或付款问题停下过，你点了“续做”后又启动过它）" } else { "" };
        receipt_lines.push(format!("- {} · {}：{}{again}", s(t, "title"), s(t, "agentName"), get_line(state, t).await));
    }
    if !receipt_lines.is_empty() {
        result.push_str(&format!("\n\n{}", receipt_lines.join("\n")));
    }
    if phase == "NO_CHANGES" && threads.len() == 1 && threads[0]["receipt"]["outputExcerpt"].as_str().is_some_and(|e| !e.is_empty()) {
        result.push_str("\n\n子任务原文可在任务回执中查看。");
    }
    let success = phase == "PUBLISHED" || phase == "NO_CHANGES";
    // Only a merge has them deleted. A run with no change took nothing of them in.
    if phase != "PUBLISHED" {
        let looked = super::kept_refs::look(state, &run.run_id, &run.snapshot(phase, None)).await;
        if let Some(kept_note) = carry_on::kept_refs_note(&looked) {
            result.push_str(&format!("\n\n{kept_note}"));
        }
    }
    let supervisor_name = if reviewed {
        let agents = state.agents(Some(run.supervisor_id.clone())).await.unwrap_or_default();
        super::planner::find_agent(&agents, &run.supervisor_id).and_then(|a| a["displayName"].as_str()).unwrap_or("主控验收").to_string()
    } else {
        "本轮证据摘要".into()
    };
    if state.orchestrator.shutting_down() {
        return;
    }
    let sender = if reviewed { run.supervisor_id.clone() } else { "system".into() };
    let feedback_id = util::uuid_prefix(36);
    run.evidence.insert("feedbackId".into(), json!(feedback_id));
    if !success {
        run.evidence.insert("settled".into(), json!(true));
    }
    // From the next lines on the user may click on the undo: it waits until the run is given back.
    let turn = if local { Some(state.orchestrator.registry().wrap_ups.turn(&run.run_id).await) } else { None };
    // The EXECUTION_FEEDBACK and the terminal run phase go into one transaction before the candidate work
    // tree is closed, so no observer can see a terminal phase before its feedback message exists, and a
    // crash during work-tree cleanup still preserves the merged/terminal outcome. Non-success terminal
    // phases carry `settled: true` in this same transaction so no observer can see the terminal phase or
    // `MESSAGE_ADDED` while `settled` is false or before the final revision is persisted.
    // The verdict was paid for: it is in a file before the database is asked, and waits there for one
    // that is busy.
    let Some((mut message, planned)) = super::late::keep(state, run, phase, &result, (&sender, &supervisor_name)).await else {
        // Nothing works for this run any more, whatever could be stored: it must not count as working
        // until the next start.
        run.feedback_emitted = true;
        return release(state, &run.run_id);
    };
    run.feedback_emitted = true;
    #[cfg(test)]
    state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::Stored).await;
    release(state, &run.run_id);
    run.evidence.insert("feedbackId".into(), message["id"].clone());
    // Others change the stored run from now on (an undo, a click in the recovery list): what follows
    // changes its own fields of what is stored then, and never puts back what is in memory here.
    drop(turn);
    #[cfg(test)]
    state.orchestrator.registry().wrap_ups.reach(super::wrap_up::At::PutAway).await;
    let snap = run.snapshot(phase, None);
    let refused_open = position_limits::has_refused(&snap);
    let stage_refused_open = super::recovery::has_stage_refused(&snap);
    let passed = phase == "BLOCKED" && run.evidence.get("review").is_some_and(|review| review["passed"] == true);
    let kept_for_click = passed && {
        let rid = run.run_id.clone();
        // Not known: the only copy of a result that was paid for stays.
        let stored = state.db.call(move |conn| super::runs::get_run(conn, &rid)).await;
        stored.map_or(true, |stored| {
            stored.is_some_and(|stored| super::recovery::blocked_after_review(&stored) || super::recovery::reviewed_by_another(&stored))
        })
    };
    if let Some(c) = &candidate
        && !(relay && phase == "INTERRUPTED" && !run.cancelled)
        && !(phase == "INTERRUPTED" && refused_open)
        && !(phase == "INTERRUPTED" && !run.cancelled && run.evidence.get("blockReason") == Some(&json!(position_limits::SCOPE_REFUSED)))
        && !stage_refused_open
        && !retain_for_checks(phase, &run.evidence, planned)
        && !kept_for_click
        // The user's click goes on with it.
        && !(waits || (resumed || run.allow_auto_publish && local) && phase == "REVIEWED")
        && let Err(e) = c.close(keep).await
    {
        logging::warn("REVIEW", "候选工作树未清理", json!({"error": e.to_string()}));
        result.push_str(&format!("\n\n候选工作树仍保留：`{}`。", c.execution_path.to_string_lossy()));
        let mid = message["id"].as_str().map(str::to_string);
        let updated_content = result.clone();
        let rid = run.run_id.clone();
        let feedback = run.evidence["feedbackId"].clone();
        match state
            .db
            .call(move |conn| {
                let tx = conn.transaction()?;
                let updated = match mid {
                    Some(mid) => super::store::update_message(
                        &tx,
                        &mid,
                        super::store::MessagePatch { content: Some(updated_content.clone()), ..Default::default() },
                    )?,
                    None => None,
                };
                if !success {
                    super::runs::amend(&tx, &rid, phase, &feedback, |run| run["summary"] = json!(updated_content))?;
                }
                tx.commit()?;
                Ok(updated)
            })
            .await
        {
            Ok(Some(updated)) => message = updated,
            Ok(None) => {}
            Err(e) => logging::error("REVIEW", "状态写入失败", json!({"error": e.message})),
        }
    }
    if let Some((other, keep)) = beside
        && let Err(e) = other.close(keep).await
    {
        logging::warn("REVIEW", "续做的候选工作树未清理", json!({"error": e.to_string()}));
    }
    let (session, run_id) = (run.session_id.clone(), run.run_id.clone());
    // Before the end is told: Git takes its time, and until the run is settled it can be seen as one that waits.
    if phase == "PUBLISHED" {
        let ws = candidate.as_ref().map(|c| c.workspace.as_path()).unwrap_or_else(|| std::path::Path::new(&run.workspace));
        if !ws.as_os_str().is_empty() {
            super::kept_refs::merged(state, &session, &run_id, ws).await;
        }
    }
    emit(state, "MESSAGE_ADDED", "message", message);
    recompute(state, &session, Some((&run_id, success))).await;
    if success {
        if !run.aborted() {
            super::stages::offer_next(state, &session, &run_id, sha).await;
        }
        run.evidence.insert("settled".into(), json!(true));
        let (rid, feedback) = (run.run_id.clone(), run.evidence["feedbackId"].clone());
        let settled = state.db.call(move |conn| {
            let tx = conn.transaction()?;
            super::runs::amend(&tx, &rid, phase, &feedback, |run| {
                run["settled"] = json!(true);
                run["summary"] = json!(result);
            })?;
            Ok(tx.commit()?)
        });
        if let Err(e) = settled.await {
            logging::error("REVIEW", "状态写入失败", json!({"error": e.message}));
        }
    }
}

/// `retainForChecks`: a planned run blocked only by a missing dependency that an offline
/// preparation could supply, or by workspace commands awaiting user consent, keeps its candidate
/// work tree so recovery can re-verify it without re-running workers.
fn retain_for_checks(phase: &str, evidence: &serde_json::Map<String, Value>, planned: bool) -> bool {
    if phase != "BLOCKED" || !planned {
        return false;
    }
    let missing_dependency = evidence.get("blockReason") == Some(&json!("MISSING_DEPENDENCY"))
        && evidence.get("preflight").is_some_and(|p| p["eligible"] == true);
    let command_consent = evidence.get("blockReason") == Some(&json!("CHECK_PERMISSION"))
        && evidence.get("commandConsent").is_some_and(|c| {
            c.is_object()
                && c["requestId"].as_str().is_some_and(|s| !s.is_empty())
                && c["contentHash"].as_str().is_some_and(|s| !s.is_empty())
        });
    missing_dependency || command_consent
}

async fn get_line(state: &Shared, thread: &Value) -> String {
    let current = get_thread(state, s(thread, "id")).await.unwrap_or_else(|| thread.clone());
    if current["status"] == "DONE" {
        if current["receipt"]["unfinished"].is_string() { "已回传，可能没做完" } else { "已回传" }.into()
    } else {
        current["latestLine"].as_str().filter(|l| !l.is_empty()).unwrap_or("未通过").to_string()
    }
}

/// Whether a relay task has truly used up its attempt budget — single source of truth shared with `recovery::retries_left`.
pub(super) fn relay_exhausted(task_attempts: &[Value], saved_max: Option<i64>) -> bool {
    super::recovery::retries_left(task_attempts, saved_max) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_budget_is_not_exhausted_before_attempt_limit() {
        let limit = super::super::managed::attempt_limit(None);
        assert_eq!(limit, super::super::managed::MAX_ATTEMPTS);
        let mk = |cli_exits: usize, other: usize| -> Vec<Value> {
            let mut v = Vec::new();
            for _ in 0..other {
                v.push(json!({"taskId": "t1"}));
            }
            for _ in 0..cli_exits {
                v.push(json!({"taskId": "t1", "checkpoint": {"kind": "cli-exit", "model": "m"}}));
            }
            v
        };
        // 1 cli-exit after 2 prior attempts (3/6 total, 1/3 cli-exit) must NOT be called exhausted.
        assert!(!relay_exhausted(&mk(1, 2), None), "3/{limit} with 1 cli-exit must not be reported as exhausted");
        assert!(!relay_exhausted(&mk(1, 2), Some(limit)), "3/{limit} with saved maxAttempts must not be exhausted");
        assert!(!relay_exhausted(&mk(1, (limit - 2) as usize), Some(limit)), "one try remaining must not be exhausted");
        assert!(relay_exhausted(&mk(1, (limit - 1) as usize), Some(limit)), "reaching the total limit must be exhausted");
        assert!(relay_exhausted(&mk(3, 0), None), "reaching 3 cli-exit relay limit must be exhausted");
        assert!(relay_exhausted(&mk(1, 3), Some(4)), "reaching a lower saved maxAttempts must be exhausted");
        assert!(!relay_exhausted(&mk(1, 2), Some(4)), "below saved maxAttempts=4 and below 3 cli-exits must not be exhausted");
    }

    #[test]
    fn only_a_planned_eligible_run_missing_a_dependency_keeps_its_candidate() {
        let evidence = |reason: &str, eligible: bool| {
            json!({"blockReason": reason, "preflight": {"eligible": eligible}}).as_object().cloned().unwrap()
        };
        assert!(retain_for_checks("BLOCKED", &evidence("MISSING_DEPENDENCY", true), true));
        assert!(!retain_for_checks("BLOCKED", &evidence("MISSING_DEPENDENCY", true), false), "no plan id");
        assert!(!retain_for_checks("BLOCKED", &evidence("MISSING_DEPENDENCY", false), true), "not eligible");
        assert!(!retain_for_checks("BLOCKED", &evidence("CHECK_PERMISSION", true), true));
        assert!(!retain_for_checks("NEEDS_REWORK", &evidence("MISSING_DEPENDENCY", true), true));
        assert!(!retain_for_checks("BLOCKED", &serde_json::Map::new(), true));
    }
}
