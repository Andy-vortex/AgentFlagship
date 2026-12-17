//! The end of a run (`finishManagedRun`, `requeueReviewedTasks`, `recomputeSessionCompletion`):
//! the candidate is checked with the authorized scripts, reviewed, merged when the review passes,
//! and the run's result posted as one `EXECUTION_FEEDBACK` message.
//!
//! The finish holds the run's lock from start to end, so no worker result lands in between; a
//! stop reaches it through the run's abort channel.

use std::sync::atomic::Ordering;
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};

use super::delivery::{self, Reason, Verdict};
use super::managed::{Run, RunRef, emit, get_thread, persist, persist_logged, update_thread};
use super::review::{self, ReviewInput};
use super::text::js_head;
use crate::error::ApiResult;
use crate::server::Shared;
use crate::{consent, logging, repo, util};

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

pub(crate) async fn recompute(state: &Shared, session_id: &str, completed: Option<(&str, bool)>) {
    let runs = state.orchestrator.registry().runs_of_session(session_id);
    let active = runs.iter().rev().find(|(_, c)| !c.feedback.load(Ordering::SeqCst)).map(|(_, c)| c.clone());
    let last = runs.last().map(|(_, c)| c.run_id.clone());
    let current = match (&active, completed) {
        (Some(a), _) => a.clone(),
        (None, Some((id, _))) if last.as_deref() == Some(id) => match runs.last() {
            Some((_, c)) => c.clone(),
            None => return,
        },
        _ => return,
    };
    let success = completed.is_some_and(|(_, s)| s);
    let threads = current.thread_ids();
    let (sid, is_active) = (session_id.to_string(), active.is_some());
    let updated = state
        .db
        .call(move |conn| {
            let Some(session) = repo::get_session(conn, &sid)? else { return Ok(None) };
            if !is_active && session["planStatus"] == "AWAITING_PLAN_APPROVAL" {
                return Ok(None);
            }
            let mut sum = 0.0;
            let mut n = 0.0;
            for id in &threads {
                if let Some(t) = super::runs::get_thread(conn, id)? {
                    sum += t["progress"].as_f64().unwrap_or(0.0);
                    n += 1.0;
                }
            }
            let avg = (sum / f64::max(n, 1.0)).round();
            let (progress, status) = if is_active {
                (avg.min(99.0), "EXECUTING")
            } else if success {
                (100.0, "COMPLETED")
            } else {
                (avg.min(99.0), "IDLE")
            };
            super::store::set_status(conn, &sid, status, Some(progress))
        })
        .await;
    if let Ok(Some(session)) = updated {
        emit(state, "SESSION_UPDATED", "session", session);
    }
}

fn review_event(state: &Shared, run: &Run, status: &str, reason: Option<String>) {
    let mut event = json!({"type": "BATCH_REVIEW_UPDATED", "runId": run.run_id, "sessionId": run.session_id, "status": status});
    if let Some(reason) = reason {
        event["reason"] = json!(reason);
    }
    event["timestamp"] = json!(util::now_ms());
    state.hub.broadcast(&event);
}

/// `describeBlockedCommands`.
pub fn describe_blocked(request: &Value) -> String {
    let one_line = |t: &str, max: usize| {
        let flat = regex::Regex::new(r"[\r\n]+").expect("valid").replace_all(t, " ").replace('`', "'");
        if super::text::js_len(&flat) > max { format!("{}…", js_head(&flat, max)) } else { flat }
    };
    let lines: Vec<String> = request["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| format!("- `{}`：`{}`", one_line(s(c, "name"), 40), one_line(s(c, "command"), 300)))
        .collect();
    let head = if request["status"] == "refused" {
        "候选已保留；你之前选择了不执行下面这些工作区命令，本轮没有执行，也没有合入。"
    } else {
        "候选已保留；下面这些工作区命令第一次出现或内容有变化，需要你确认后才会执行。本轮没有执行，也没有合入。"
    };
    format!(
        "{head}\n\n来自 {}：\n{}\n\n可在「调度策略」的“工作区命令”里查看、确认或撤销，确认后重新发起即可。",
        s(request, "origin"),
        lines.join("\n")
    )
}

fn checks_of(policy: &Value, key: &str) -> Vec<String> {
    policy["approvedVerificationChecksByWorkspace"][key]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// `cliReviewAllowed`.
async fn cli_review_allowed(state: &Shared, run: &Run) -> bool {
    let current = state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null);
    run.policy["cliReviewByWorkspace"][&run.workspace_key] == true && current["cliReviewByWorkspace"][&run.workspace_key] == true
}

async fn current_checks(state: &Shared, key: &str) -> Vec<String> {
    checks_of(&state.db.call(|c| super::store::read_policy(c)).await.unwrap_or(Value::Null), key)
}

enum Outcome {
    Done { phase: &'static str, result: String, reviewed: bool, keep: bool },
    Requeued,
}

/// The review part of `finishManagedRun`; `Err` is a thrown error.
async fn review_candidate(state: &Shared, run: &mut Run, sha: &str) -> Result<Outcome, String> {
    let integration = run.integration.clone().ok_or("候选工作树不存在")?;
    let base = integration.original_head.clone();
    let cwd = integration.execution_path.clone();
    let mut preflight =
        json!({"sha": sha, "manager": "未知", "scripts": [], "locks": [], "eligible": false, "note": "缺少可核对的可信清单，需人工准备"});
    run.evidence.insert("preflight".into(), preflight.clone());
    let describe = |id: &str| {
        let files: Vec<&str> = run
            .tasks
            .iter()
            .find(|t| t["id"] == id)
            .and_then(|t| t["targetFiles"].as_array())
            .map(|f| f.iter().take(4).filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if files.is_empty() { id.to_string() } else { format!("{id} ({})", files.join(", ")) }
    };
    let constraints: Vec<String> = run
        .tasks
        .iter()
        .flat_map(|t| {
            t["dependsOn"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|d| format!("{} → {}", describe(d.as_str().unwrap_or_default()), describe(s(t, "id"))))
        })
        .collect();
    let (coverage, diff, truncated) = review::collect_diff(&cwd, &base, sha, constraints).await;
    run.evidence.insert("coverage".into(), coverage);
    let approved = checks_of(&run.policy, &run.workspace_key);
    let key = run.workspace_key.clone();
    let commands = if approved.is_empty() { vec![] } else { review::trusted_commands(&cwd, &base, &approved).await };
    let set = (!commands.is_empty()).then(|| consent::CommandSet {
        workspace_key: key.clone(),
        source: consent::PACKAGE_SCRIPTS_SOURCE.into(),
        origin: consent::PACKAGE_SCRIPTS_ORIGIN.into(),
        commands: commands.clone(),
    });
    let request = match set.clone() {
        Some(set) => Some(state.db.call(move |conn| consent::check_commands(conn, &set)).await.map_err(|e| e.message)?),
        None => None,
    };
    let checks_approved = |current: &[String]| approved.iter().all(|n| current.contains(n));
    let attempts = run.attempts();
    let calls = run.evidence.get("calls").and_then(Value::as_array).cloned().unwrap_or_default();
    let round = 1 + calls.iter().filter(|c| c["role"] == "review").count() as i64;
    let agents = state.agents(Some(run.supervisor_id.clone())).await.unwrap_or_default();
    let supervisor = super::planner::find_agent(&agents, &run.supervisor_id).filter(|a| a["id"] == run.supervisor_id.as_str()).cloned();
    let mut meter = json!({"id": util::uuid_prefix(36), "role": "review", "attempt": round, "channel": "cli",
        "model": supervisor.as_ref().and_then(|a| a["modelId"].as_str()).unwrap_or("unknown"), "source": "estimated", "status": "pending"});
    let eligible = delivery::independent(&run.supervisor_id, &attempts);
    run.evidence.insert("quality".into(), delivery::quality_report(&run.tasks, &attempts, &run.supervisor_id, sha, &approved, round, None));
    let executable = supervisor
        .as_ref()
        .filter(|a| a["kind"] == "cli" && a["id"] == "claude" && a["installed"] == true)
        .and_then(|a| a["executablePath"].as_str())
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    let reviewer = match executable {
        Some(e) if cli_review_allowed(state, run).await => Some(e),
        _ => None,
    };
    let current = current_checks(state, &key).await;
    if !eligible {
        run.evidence.insert("blockReason".into(), json!("REVIEW_UNAVAILABLE"));
        return Ok(Outcome::Done {
            phase: "BLOCKED",
            result: "主控参与过本轮执行，不能复核自己的交付。已保留候选，请另选执行成员重新规划。".into(),
            reviewed: false,
            keep: true,
        });
    }
    if approved.is_empty() || !checks_approved(&current) || reviewer.is_none() {
        let permission = approved.is_empty() || !checks_approved(&current);
        run.evidence.insert("blockReason".into(), json!(if permission { "CHECK_PERMISSION" } else { "REVIEW_UNAVAILABLE" }));
        let result = if permission {
            "候选已保留；本工作区未授权自动验证，未合入。"
        } else {
            "候选已保留；请在路由设置中授权当前工作区的 Claude CLI 主控复核，或选择可用的 API 主控。当前未合入。"
        };
        return Ok(Outcome::Done { phase: "BLOCKED", result: result.into(), reviewed: false, keep: true });
    }
    if let Some(request) = request.as_ref().filter(|r| r["status"] != "approved") {
        run.evidence.insert("blockReason".into(), json!("CHECK_PERMISSION"));
        return Ok(Outcome::Done { phase: "BLOCKED", result: describe_blocked(request), reviewed: false, keep: true });
    }
    let approvals = if set.is_some() {
        let k = key.clone();
        let cmds = commands.clone();
        state.db.call(move |conn| consent::is_approved(conn, &k, consent::PACKAGE_SCRIPTS_SOURCE, &cmds)).await.unwrap_or(false)
    } else {
        false
    };
    let checks = if truncated {
        vec![]
    } else {
        review::run_trusted_checks(
            &cwd,
            sha,
            &base,
            &approved,
            &approved,
            |c| approvals && c == commands.as_slice(),
            Duration::from_secs(180),
        )
        .await
    };
    preflight["results"] = json!(checks
        .iter()
        .map(|c| json!({"name": c.name, "exitCode": c.observed_exit_code.or(c.exit_code), "status": if c.environment_missing { "missing" } else { match c.exit_code { None => "unknown", Some(0) => "passed", _ => "failed" } }}))
        .collect::<Vec<_>>());
    run.evidence.insert("preflight".into(), preflight);
    let still_approved = |state: &Shared| {
        let (state, key, set, approved) = (state.clone(), key.clone(), set.clone(), approved.clone());
        async move {
            let current = current_checks(&state, &key).await;
            let commands_ok = match set {
                Some(set) => state
                    .db
                    .call(move |conn| consent::is_approved(conn, &set.workspace_key, &set.source, &set.commands))
                    .await
                    .unwrap_or(false),
                None => true,
            };
            approved.iter().all(|n| current.contains(n)) && commands_ok
        }
    };
    if !still_approved(state).await {
        run.evidence.insert("blockReason".into(), json!("CHECK_PERMISSION"));
        return Err("验证授权已变更".into());
    }
    if truncated {
        run.evidence.insert("blockReason".into(), json!("INCOMPLETE_DIFF"));
    }
    if checks.iter().any(|c| c.environment_missing) && !checks.iter().any(|c| c.exit_code.is_some_and(|e| e != 0)) {
        run.evidence.insert("blockReason".into(), json!("MISSING_DEPENDENCY"));
    }
    review_event(state, run, "REVIEWING", None);
    let input = ReviewInput {
        objective: run.user_goal.clone(),
        criteria: delivery::criteria_for(&run.tasks).into_iter().map(|(id, d, owner)| (id, d, vec![owner])).collect(),
        task_ids: run.tasks.iter().map(|t| s(t, "id").to_string()).collect(),
        candidate: sha.into(),
        diff,
        diff_truncated: truncated,
        required: approved.clone(),
        checks: checks.clone(),
    };
    let started = util::now_ms();
    let mut abort = run.abort.clone();
    let executable = reviewer.unwrap_or_default();
    let model = supervisor.as_ref().and_then(|a| a["modelId"].as_str()).map(str::to_string);
    // The meter is recorded before the call, like the TypeScript kernel's `calls.push`.
    meter["input"] = json!(super::text::estimate_tokens(&format!("{}\n{}", review::REVIEW_SYSTEM, "")));
    let mut list = calls.clone();
    list.push(meter.clone());
    run.evidence.insert("calls".into(), json!(list));
    persist_logged(state, run, "REVIEWING").await;
    let call = |system: &'static str, prompt: String| async move {
        super::planner::review_call(&executable, model.as_deref(), system, &prompt, Duration::from_secs(120)).await
    };
    let mut verdict: Verdict = tokio::select! {
        v = review::review_run(&input, Some(call), Duration::from_secs(120)) => v,
        _ = abort.wait_for(|a| *a) => Verdict { verdict: "BLOCKED", reasons: vec![Reason { message: "审核已取消。".into(), evidence: vec![], tasks: vec![], criteria: vec![] }], partial: None },
    };
    let aborted = run.aborted();
    let status = if verdict.reasons.first().is_some_and(|r| r.message == "审核模型调用失败、超时或返回了无效 JSON。") || aborted
    {
        if aborted { "interrupted" } else { "failed" }
    } else {
        "completed"
    };
    if let Some(m) = run.evidence.get_mut("calls").and_then(Value::as_array_mut).and_then(|c| c.iter_mut().find(|c| c["id"] == meter["id"]))
    {
        m["status"] = json!(status);
        m["elapsedMs"] = json!(util::now_ms() - started);
    }
    if verdict.verdict == "NEEDS_REWORK" && checks.iter().any(|c| c.exit_code.is_some_and(|e| e != 0)) {
        // `repairReasons` (attributing a failed check to its task) is not ported; such reasons
        // stay unattributed and are handed to the user instead of being retried blindly.
    }
    run.evidence.insert(
        "quality".into(),
        delivery::quality_report(&run.tasks, &run.attempts(), &run.supervisor_id, sha, &approved, round, Some(&verdict)),
    );
    run.evidence.insert(
        "review".into(),
        json!({"sha": sha, "checks": checks.iter().filter(|c| c.exit_code == Some(0)).map(|c| c.name.clone()).collect::<Vec<_>>(),
               "passed": verdict.verdict == "PASS", "reasons": verdict.reasons.iter().take(12).map(|r| js_head(&r.message, 300).to_string()).collect::<Vec<_>>()}),
    );
    if verdict.verdict == "PASS" {
        let saved = persist(state, run, "REVIEWING", None).await.map_err(|e| e.message)?;
        if !delivery::has_review(&saved) {
            verdict.verdict = "BLOCKED";
            return Err("逐项验收证据未闭合".into());
        }
    }
    let reviewed = verdict.verdict == "PASS";
    let label = match verdict.verdict {
        "PASS" => "PASSED",
        "NEEDS_REWORK" => "NEEDS_REWORK",
        _ => "FAILED",
    };
    review_event(state, run, label, verdict.reasons.first().map(|r| js_head(&r.message, 200).to_string()));
    if verdict.verdict == "NEEDS_REWORK" {
        let impact: Vec<Value> = verdict
            .reasons
            .iter()
            .flat_map(|reason| {
                reason.criteria.iter().filter_map(|criterion| {
                    let owner_id = criterion.rsplit_once(':').map(|(o, _)| o).unwrap_or_default();
                    let direct: Vec<String> = reason.tasks.iter().filter(|t| *t == owner_id).cloned().collect();
                    if direct.is_empty() {
                        return None;
                    }
                    let affected = delivery::affected_tasks(&run.tasks, &direct);
                    let owner = run.tasks.iter().find(|t| t["id"] == direct[0].as_str());
                    let index = criterion.rsplit_once(':').and_then(|(_, i)| i.parse::<usize>().ok()).unwrap_or(1).saturating_sub(1);
                    let label = owner
                        .and_then(|o| o["acceptanceCriteria"][index].as_str().filter(|l| !l.is_empty()).or(o["title"].as_str()))
                        .map(|l| js_head(l, 160).to_string());
                    Some(json!({"sha": sha, "criterion": criterion, "label": label, "direct": direct,
                        "downstream": affected.iter().filter(|a| !direct.contains(a)).collect::<Vec<_>>(),
                        "threads": affected.iter().map(|a| run.thread_of(a).unwrap_or_default().to_string()).collect::<Vec<_>>()}))
                })
            })
            .collect();
        run.evidence.insert("impact".into(), json!(impact));
        if !run.aborted() && requeue(state, run, &verdict.reasons, sha).await {
            return Ok(Outcome::Requeued);
        }
    }
    let verified: Vec<String> = checks
        .iter()
        .map(|c| {
            format!(
                "`{}`：{}",
                c.name,
                match c.exit_code {
                    Some(0) => "通过".to_string(),
                    None => "未运行或中断".to_string(),
                    Some(e) => format!("失败（{e}）"),
                }
            )
        })
        .collect();
    let (mut phase, mut keep) = ("BLOCKED", true);
    let mut result: String;
    if run.aborted() {
        phase = "INTERRUPTED";
        result = "本轮已取消，未合入。".into();
    } else if reviewed && (!still_approved(state).await || (run.supervisor_id == "claude" && !cli_review_allowed(state, run).await)) {
        run.evidence.insert("blockReason".into(), json!("CHECK_PERMISSION"));
        result = "主控验收后验证授权已变更，未合入。".into();
    } else if reviewed && run.allow_auto_publish {
        run.evidence.insert("publishIntent".into(), json!(sha));
        persist_logged(state, run, "PUBLISHING").await;
        let (merged, note) = integration.publish(sha).await;
        phase = if merged { "PUBLISHED" } else { "REVIEWED" };
        keep = !merged;
        result = if merged {
            "主控验收通过，已合入目标工作区。".into()
        } else {
            format!("主控验收通过，尚未合入。{}", note.unwrap_or_default())
        };
    } else if reviewed {
        phase = "REVIEWED";
        result = if run.evidence.get("resumed") == Some(&json!(true)) {
            "主控验收通过，等待单独确认合入。"
        } else {
            "主控验收通过；本次派发未授权自动合入。"
        }
        .into();
    } else {
        phase = if verdict.verdict == "NEEDS_REWORK" { "NEEDS_REWORK" } else { "BLOCKED" };
        let mut exhausted = Vec::new();
        for t in &run.tasks {
            if let Some(th) = get_thread(state, run.thread_of(s(t, "id")).unwrap_or_default()).await
                && th["attempt"].as_i64() >= th["maxAttempts"].as_i64()
            {
                exhausted.push(format!("{} {}/{}", s(t, "id"), th["attempt"], th["maxAttempts"]));
            }
        }
        result = if verdict.verdict == "NEEDS_REWORK" {
            format!(
                "本轮需要返工，候选未合入。{}",
                if exhausted.is_empty() { String::new() } else { format!("已用尽尝试：{}", exhausted.join("、")) }
            )
        } else {
            "证据检查未完成或主控无法确认，候选未合入。".into()
        };
    }
    if run.evidence.get("blockReason") == Some(&json!("MISSING_DEPENDENCY")) {
        result = "候选环境缺少已声明的依赖。保留交付，请准备独立依赖后重新验收，未合入。".into();
    }
    if !verified.is_empty() {
        result.push_str(&format!("\n\n验证（同一候选提交）：{}。", verified.join("、")));
    }
    result.push_str(&format!("\n\n{} · `{}`", if reviewed { "主控逐项验收" } else { "本轮复核记录" }, &sha[..12.min(sha.len())]));
    let clean = regex::Regex::new(r"[<>`\[\]]").expect("valid");
    let breaks = regex::Regex::new(r"[\r\n]+").expect("valid");
    for reason in &verdict.reasons {
        let flat = breaks.replace_all(&reason.message, " ").to_string();
        let text = js_head(&clean.replace_all(&flat, ""), 500).to_string();
        result.push_str(&format!(
            "\n- {text}{}{}",
            if reason.tasks.is_empty() { String::new() } else { format!("（任务：{}）", reason.tasks.join("、")) },
            if reason.evidence.is_empty() { String::new() } else { format!(" [{}]", reason.evidence.join(" · ")) }
        ));
    }
    Ok(Outcome::Done { phase, result, reviewed, keep })
}

/// `requeueReviewedTasks`.
async fn requeue(state: &Shared, run: &mut Run, reasons: &[Reason], sha: &str) -> bool {
    let targeted: Vec<String> = reasons.iter().flat_map(|r| r.tasks.clone()).collect();
    if targeted.is_empty() || reasons.iter().any(|r| r.tasks.is_empty() || r.criteria.is_empty()) {
        return false;
    }
    let affected = delivery::affected_tasks(&run.tasks, &targeted);
    let mut threads = Vec::new();
    for id in &affected {
        let thread = get_thread(state, run.thread_of(id).unwrap_or_default()).await;
        match thread {
            Some(t) if t["attempt"].as_i64().unwrap_or(1) < t["maxAttempts"].as_i64().unwrap_or(3) => threads.push((id.clone(), t)),
            _ => return false,
        }
    }
    let criteria = delivery::criteria_for(&run.tasks);
    for (id, thread) in threads {
        let feedback: Vec<String> = reasons
            .iter()
            .filter(|r| r.tasks.contains(&id))
            .map(|r| {
                let mut parts = vec![js_head(&r.message, 500).to_string(), format!("候选 SHA {sha}")];
                for (cid, description, owner) in &criteria {
                    if *owner == id && r.criteria.contains(cid) {
                        parts.push(format!("仅修正 {cid}：{}", js_head(description, 300)));
                    }
                }
                parts.push(format!("证据 {}", r.evidence.join("、")));
                parts.push(format!("验收项 {}", r.criteria.join("、")));
                parts.join(" · ")
            })
            .collect();
        let feedback = feedback.join("；");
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
        ctl.finalizing.store(value, std::sync::atomic::Ordering::SeqCst);
    }
}

/// `finishManagedRun`.
pub async fn finish(state: &Shared, run_ref: RunRef) {
    let mut run = run_ref.lock().await;
    if run.finalizing || run.feedback_emitted || state.orchestrator.shutting_down() {
        return;
    }
    run.finalizing = true;
    set_finalizing(state, &run.run_id, true);
    let candidate = run.integration.clone();
    let sha = match &candidate {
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
    let downstream = delivery::affected_tasks(&run.tasks, &exits);
    let relay = !exits.is_empty()
        && failed
            .iter()
            .all(|t| exits.contains(t) || (downstream.contains(t) && !attempts.iter().any(|a| a["threadId"].as_str() == run.thread_of(t))));
    let candidate_label = match &candidate {
        Some(c) if changed => format!("候选分支：`{}`（`{}`）。", c.candidate_branch, &sha[..12.min(sha.len())]),
        _ => String::new(),
    };
    persist_logged(state, &run, "REVIEWING").await;
    let outcome: Result<Outcome, String> = if run.cancelled || run.aborted() {
        Ok(Outcome::Done {
            phase: "INTERRUPTED", result: "本轮已取消，未合入任何候选结果。".into(), reviewed: false, keep: changed
        })
    } else if candidate.is_some() && !sha.is_empty() && relay {
        run.evidence.insert("blockReason".into(), json!("WORK_INCOMPLETE"));
        let mut exhausted = false;
        for id in &exits {
            let saved = get_thread(state, run.thread_of(id).unwrap_or_default()).await.and_then(|t| t["maxAttempts"].as_i64());
            let tries = attempts.iter().filter(|a| a["taskId"] == id.as_str()).count() as i64;
            exhausted |= tries >= super::managed::attempt_limit(saved).min(3);
        }
        let result = format!(
            "{} 项 CLI 异常退出，已保留候选和未交付的工作树，未自动重试或合入。{}",
            exits.len(),
            if exhausted { "有任务已用尽尝试预算，请人工核对。" } else { "请在断点接力中核对后再续做。" }
        );
        Ok(Outcome::Done { phase: "INTERRUPTED", result, reviewed: false, keep: changed })
    } else if candidate.is_none() || sha.is_empty() || !failed.is_empty() {
        run.evidence.insert("blockReason".into(), json!("WORK_INCOMPLETE"));
        let mut limits = Vec::new();
        for id in &failed {
            if let Some(t) = get_thread(state, run.thread_of(id).unwrap_or_default()).await
                && t["attempt"].as_i64() >= t["maxAttempts"].as_i64()
            {
                let summary = t["receipt"]["summary"].as_str().unwrap_or("未交付");
                limits.push(format!("{id} 已用尽 {}/{} 次尝试：{}", t["attempt"], t["maxAttempts"], js_head(summary, 180)));
            }
        }
        Ok(Outcome::Done {
            phase: "BLOCKED",
            result: format!("本轮存在未完成或未交付任务，未合入。{}", limits.join("；")),
            reviewed: false,
            keep: changed,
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
    let (phase, mut result, reviewed, keep) = match outcome {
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
    let sid = run.session_id.clone();
    if state.orchestrator.shutting_down() || state.db.call(move |conn| repo::get_session(conn, &sid)).await.ok().flatten().is_none() {
        return;
    }
    persist_logged(state, &run, phase).await;
    let resumed = run.evidence.get("resumed") == Some(&json!(true));
    if let Some(c) = &candidate
        && !(relay && phase == "INTERRUPTED" && !run.cancelled)
        && !(resumed && phase == "REVIEWED")
        && let Err(e) = c.close(keep).await
    {
        logging::warn("REVIEW", "候选工作树未清理", json!({"error": e.to_string()}));
        result.push_str(&format!("\n\n候选工作树仍保留：`{}`。", c.execution_path.to_string_lossy()));
    }
    if !candidate_label.is_empty() && keep {
        result.push_str(&format!("\n\n{candidate_label}"));
    }
    let mut receipt_lines = Vec::new();
    for t in &threads {
        receipt_lines.push(format!("- {} · {}：{}", s(t, "title"), s(t, "agentName"), get_line(state, t).await));
    }
    if !receipt_lines.is_empty() {
        result.push_str(&format!("\n\n{}", receipt_lines.join("\n")));
    }
    if phase == "NO_CHANGES" && threads.len() == 1 && threads[0]["receipt"]["outputExcerpt"].as_str().is_some_and(|e| !e.is_empty()) {
        result.push_str("\n\n子任务原文可在任务回执中查看。");
    }
    let success = phase == "PUBLISHED" || phase == "NO_CHANGES";
    run.feedback_emitted = true;
    if let Some((_, ctl)) = state.orchestrator.registry().run(&run.run_id) {
        ctl.feedback.store(true, Ordering::SeqCst);
    }
    let supervisor_name = if reviewed {
        let agents = state.agents(Some(run.supervisor_id.clone())).await.unwrap_or_default();
        super::planner::find_agent(&agents, &run.supervisor_id).and_then(|a| a["displayName"].as_str()).unwrap_or("主控验收").to_string()
    } else {
        "本轮证据摘要".into()
    };
    let sender = if reviewed { run.supervisor_id.clone() } else { "system".into() };
    let feedback_id = util::uuid_prefix(36);
    run.evidence.insert("feedbackId".into(), json!(feedback_id));
    let (sid, first, rid, snapshot_phase) =
        (run.session_id.clone(), run.thread_ids.first().cloned(), run.run_id.clone(), phase.to_string());
    let mut snapshot = run.snapshot(phase, Some(&result));
    let content = result.clone();
    let message = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let message = add_linked(&tx, &sid, (&sender, &supervisor_name), "EXECUTION_FEEDBACK", &content, first.as_deref())?;
            snapshot["feedbackId"] = message["id"].clone();
            super::runs::save_run(&tx, &rid, &snapshot)?;
            tx.commit()?;
            Ok(message)
        })
        .await;
    let _ = snapshot_phase;
    match message {
        Ok(message) => {
            run.evidence.insert("feedbackId".into(), message["id"].clone());
            emit(state, "MESSAGE_ADDED", "message", message);
        }
        Err(e) => logging::error("REVIEW", "状态写入失败", json!({"error": e.message})),
    }
    let (session, run_id) = (run.session_id.clone(), run.run_id.clone());
    recompute(state, &session, Some((&run_id, success))).await;
    run.evidence.insert("settled".into(), json!(true));
    if let Err(e) = persist(state, &run, phase, Some(&result)).await {
        logging::error("REVIEW", "状态写入失败", json!({"error": e.message}));
    }
}

async fn get_line(state: &Shared, thread: &Value) -> String {
    let current = get_thread(state, s(thread, "id")).await.unwrap_or_else(|| thread.clone());
    if current["status"] == "DONE" {
        "已回传".into()
    } else {
        current["latestLine"].as_str().filter(|l| !l.is_empty()).unwrap_or("未通过").to_string()
    }
}
