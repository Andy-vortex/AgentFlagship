//! Session checkpoints (`compactSessionHistory`, `maybeRefreshSessionRollingSummary` and
//! `runFastSupervisorInference` of ops-memory.ts, the `/compact` directive of
//! ops-directives.ts): messages that slid out of the recent window are folded into a rolling
//! checkpoint, first deterministically, then refined by the supervisor when it answers with a
//! structured summary.
//!
//! P1 (`plan_gate`) is not asked here: folding the conversation gives nobody work and changes nothing in
//! the project, and a session whose supervisor may not lead any more still has to be kept in order.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::direct::{CliUsage, Live, by_stdin, cli_args, run_cli};
use super::memory::{self, CHECKPOINT_SYSTEM_PROMPT, Role};
use super::planner::find_agent;
use super::plans::{StepResult, agents_updated, display_name, emit, msg, str_of};
use super::store;
use super::text::{js_head, js_len, js_trim, strip_model_thinking_tags};
use crate::repo;
use crate::server::Shared;

const API_LIMIT: Duration = Duration::from_secs(15);

/// `summarizingSessions`: a background refresh does not start while another runs.
static SUMMARIZING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

struct Guard(String);

impl Drop for Guard {
    fn drop(&mut self) {
        SUMMARIZING.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// What `compactSessionHistory` answers (the body of `POST /api/sessions/:id/compact`).
#[derive(Debug, Clone, Default)]
pub struct Report {
    pub compacted: bool,
    pub total_relevant: usize,
    pub summarized_count: usize,
    pub keep_recent: usize,
    pub rolling_summary: String,
}

impl Report {
    pub fn to_json(&self) -> Value {
        json!({
            "compacted": self.compacted,
            "totalRelevant": self.total_relevant,
            "summarizedCount": self.summarized_count,
            "keepRecent": self.keep_recent,
            "summaryLength": js_len(&self.rolling_summary),
            "rollingSummary": self.rolling_summary,
        })
    }
}

/// `compactSessionHistory`. `unattended`: a scheduled task asks for it, so the summary is refined only by a supervisor
/// that is held to reading (`unattended.rs`); without one the deterministic checkpoint stays.
pub async fn compact_session(state: &Shared, session_id: &str, force: bool, unattended: bool) -> Report {
    let sid = session_id.to_string();
    let Ok(Some((session, messages))) = state
        .db
        .call(move |conn| {
            let Some(session) = repo::get_session(conn, &sid)? else { return Ok(None) };
            Ok(Some((session, repo::list_messages(conn, &sid)?)))
        })
        .await
    else {
        return Report::default();
    };
    let supervisor = str_of(&session, "supervisorAgentId");
    let previous = session["rollingSummary"].as_str().unwrap_or_default().to_string();
    let summarized = session["summarizedCount"].as_u64().unwrap_or(0) as usize;
    let relevant = memory::relevant(&messages, None);
    let window = state.quotas.quota(&supervisor).and_then(|q| q["limitTokens"].as_f64());
    let budget = memory::budget(Role::Supervisor, window);
    let gate = memory::compaction(&relevant, summarized, window, force);
    let unchanged = Report {
        compacted: false,
        total_relevant: relevant.len(),
        summarized_count: summarized,
        keep_recent: gate.keep_recent,
        rolling_summary: previous.clone(),
    };
    if !gate.should_compact || gate.uncompacted.is_empty() {
        return unchanged;
    }
    let guard = {
        let mut running = SUMMARIZING.lock().unwrap_or_else(|e| e.into_inner());
        if !running.insert(session_id.to_string()) && !force {
            return unchanged;
        }
        Guard(session_id.to_string())
    };

    let prior = Some(previous.as_str()).filter(|p| !p.is_empty());
    let deterministic = memory::rolling_summary(prior, &gate.uncompacted, budget.checkpoint_max_chars);
    let mut summary = if deterministic.is_empty() { previous.clone() } else { deterministic.clone() };
    if !deterministic.is_empty() {
        save(state, session_id, &deterministic, gate.overflow_count).await;
    }
    let digest = memory::rolling_summary(None, &gate.uncompacted, budget.checkpoint_max_chars.min(4000));
    if !digest.is_empty() {
        let user = [
            prior.map(|p| format!("[已有检查点]\n{p}")).unwrap_or_default(),
            format!("[新增早期对话（共 {} 条）]\n{digest}", gate.uncompacted.len()),
        ]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        let workspace = str_of(&session, "workspacePath");
        let refined = match crate::local::work::reading_folder_as(state, &workspace, crate::local::work::ReaderKind::Compact).await {
            Ok((folder, _kept)) => {
                fast_inference(state, session_id, &folder, &supervisor, (CHECKPOINT_SYSTEM_PROMPT, &user), unattended).await
            }
            Err(_) => None,
        };
        if let Some(refined) = refined.filter(|r| js_len(r) >= 24 && r.contains("## ")) {
            summary = js_trim(js_head(&refined, budget.checkpoint_max_chars)).to_string();
            save(state, session_id, &summary, gate.overflow_count).await;
        }
    }
    drop(guard);
    Report {
        compacted: true,
        total_relevant: relevant.len(),
        summarized_count: gate.overflow_count,
        keep_recent: gate.keep_recent,
        rolling_summary: summary,
    }
}

async fn save(state: &Shared, session_id: &str, summary: &str, summarized: usize) {
    let (sid, text) = (session_id.to_string(), summary.to_string());
    if let Ok(Some(s)) = state.db.call(move |conn| store::set_checkpoint(conn, &sid, &text, summarized)).await {
        emit(state, "SESSION_UPDATED", "session", s);
    }
}

/// `runFastSupervisorInference`: a short answer from the supervisor, by its API provider (15 s)
/// or its CLI (the low planning time limit, nothing shown in the terminal).
pub async fn fast_inference(
    state: &Shared,
    session_id: &str,
    workspace: &str,
    supervisor_id: &str,
    (system, user): (&str, &str),
    unattended: bool,
) -> Option<String> {
    let agents = state.agents(Some(supervisor_id.to_string())).await.ok()?;
    let supervisor = find_agent(&agents, supervisor_id)?.clone();
    if supervisor["kind"] == "api" {
        let secrets = state.secrets.clone();
        let sup = supervisor.clone();
        let target = state.db.call(move |conn| super::api_model::planner_target(conn, &secrets, None, Some(&sup))).await.ok().flatten()?;
        let estimate = state.quotas.record_prompt(&target.agent_id, &format!("{system}\n{user}"), Some(&target.model));
        let reply = super::api_model::generate_with_usage(&target, &target.model, system, user, API_LIMIT).await.ok()?;
        state.quotas.reconcile_telemetry(&target.agent_id, &target.model, &reply.usage, estimate, 0);
        agents_updated(state, supervisor_id).await;
        let clean = strip_model_thinking_tags(&reply.text);
        return (!clean.is_empty()).then_some(clean);
    }
    if supervisor["kind"] != "cli" || supervisor["installed"] != true {
        return None;
    }
    let executable = supervisor["executablePath"].as_str().filter(|p| !p.is_empty())?;
    let _reading = crate::local::work::reading_mirror_in(state, std::path::Path::new(workspace), crate::local::work::ReaderKind::Compact)
        .await
        .ok()?;
    let id = str_of(&supervisor, "id");
    let prompt = format!("{system}\n\n{user}");
    let mcp = memory::supervisor_mcp_config(state);
    let mcp = mcp.is_file().then_some(mcp.as_path());
    let args = if unattended { super::unattended::cli_args(&id, &prompt)? } else { cli_args(&id, &prompt, workspace, mcp)? };
    let policy = state.db.call(|conn| store::read_policy(conn)).await.ok()?;
    let limit = Duration::from_secs(super::budget::Limits::from_json(&policy["planningTimeoutSeconds"]).low);
    // `effectiveModel` of the planner CLI: the supervisor's quota model, else its configured one.
    let model = supervisor["quota"]["modelId"].as_str().or_else(|| supervisor["modelId"].as_str()).map(str::to_string);
    let est_prompt = state.quotas.record_prompt(&id, &prompt, model.as_deref());
    agents_updated(state, supervisor_id).await;
    let mut live = Live::quiet(state, session_id);
    let out = run_cli(
        state,
        &id,
        executable,
        args,
        &mut live,
        &CliUsage {
            cwd: workspace,
            limit,
            est_prompt,
            model,
            prompt_chars: js_len(&prompt),
            // These arguments are the ordinary ones, which hold nobody to reading: with nobody there, a prompt that is
            // too long gets no answer.
            by_stdin: if unattended { None } else { by_stdin(&id, &prompt, workspace, mcp) },
            instead: "",
        },
    )
    .await;
    agents_updated(state, supervisor_id).await;
    let text = super::cleaner::extract(&id, &out?, "", 1200);
    (!text.is_empty()).then_some(text)
}

/// The `/compact` directive: compacts now and reports what was folded as a supervisor message.
pub async fn directive(state: &Shared, session: &Value, agents: &[Value]) -> StepResult<()> {
    let session_id = str_of(session, "id");
    let supervisor = str_of(session, "supervisorAgentId");
    let report = compact_session(state, &session_id, true, false).await;
    let content = if report.compacted {
        [
            "✅ **已完成结构化上下文检查点压缩（5 段式 Checkpoint）**".to_string(),
            format!(
                "- **本次归档消息**：共压缩 `{}` 条早期对话（保留最近 `{}` 条完整原文，检查点 `{}` 字符）",
                report.summarized_count,
                report.keep_recent,
                js_len(&report.rolling_summary)
            ),
            "- **全量原文可溯源**：所有历史完整原文仍永久保留在 `~/.agenthub/history.db`（支持 FTS5 自动召回与 MCP 查档）".to_string(),
            String::new(),
            report.rolling_summary.clone(),
        ]
        .join("\n")
    } else {
        format!("ℹ️ 当前会话共有 `{}` 条有效对话，尚无需额外压缩（已全部保留在最近完整原文窗口内）。", report.total_relevant)
    };
    let name = display_name(agents, &supervisor);
    let sid = session_id.clone();
    let (message, updated) = state
        .db
        .call(move |conn| {
            let m = store::add_message(conn, &sid, (&supervisor, &name), "EXECUTION_FEEDBACK", &content)?;
            let s = store::set_status(conn, &sid, "COMPLETED", Some(100.0))?;
            Ok((m, s))
        })
        .await
        .map_err(msg)?;
    emit(state, "MESSAGE_ADDED", "message", message);
    if let Some(s) = updated {
        emit(state, "SESSION_UPDATED", "session", s);
    }
    Ok(())
}
