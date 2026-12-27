//! Session memory (`session-memory.ts` and `buildSessionMemoryBlock` of ops-context.ts): the
//! block of long-term project memories, the rolling checkpoint, recalled history, cross-session
//! recall, the task ledger and the recent turns that the planning prompt, the direct answer and
//! the worker prompt carry; the deterministic status report; and the checkpoint compaction rules
//! (`computeMemoryBudget`, `shouldTriggerStructuredCompaction`, `buildDeterministicRollingSummary`).
//!
//! Lengths and cuts count UTF-16 units and times are local, as in the TypeScript kernel.

use std::collections::HashSet;
use std::sync::LazyLock;

use chrono::{Local, TimeZone, Timelike};
use regex::Regex;
use serde_json::Value;

use super::ACTIVE_THREAD_STATUSES;
use super::store::{is_held_turn, is_pending_card};
use super::text::{js_head, js_len, js_trim, js_trim_end, re, strip_ansi_and_control, strip_model_thinking_tags};

static MODE_AUTO_WARNING: LazyLock<Regex> = LazyLock::new(|| re(r"(?im)^warning:\s+--mode auto[^\n\r\x{2028}\x{2029}]*"));
static BLANK_LINES: LazyLock<Regex> = LazyLock::new(|| re(r"\n{2,}"));

pub(super) fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

pub(super) fn num(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap_or(0.0)
}

/// A number as JavaScript prints it in a template.
pub(super) fn js_num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 9.0e15 { format!("{}", x as i64) } else { format!("{x}") }
}

pub(super) fn time_prefix(ts: f64) -> String {
    if ts == 0.0 || !ts.is_finite() {
        return String::new();
    }
    format!("[{}] ", crate::history::time_text(ts as i64))
}

/// `truncateCompact`.
pub fn truncate_compact(text: &str, max: usize) -> String {
    let cleaned = strip_model_thinking_tags(&strip_ansi_and_control(text));
    let cleaned = MODE_AUTO_WARNING.replace_all(&cleaned, "");
    let cleaned = BLANK_LINES.replace_all(&cleaned, "\n");
    let compact = js_trim(&cleaned);
    if compact.is_empty() {
        return String::new();
    }
    if js_len(compact) <= max {
        return compact.to_string();
    }
    format!("{}…", js_trim_end(js_head(compact, max)))
}

/// `(ms / 1000).toFixed(1) + 's'`, or `--`.
pub(super) fn duration_text(ms: Option<f64>) -> String {
    match ms {
        Some(ms) if ms > 0.0 => format!("{}s", to_fixed_1(ms / 1000.0)),
        _ => "--".into(),
    }
}

/// `x.toFixed(1)` for a non-negative number. Rust prints the exact decimal value like JavaScript,
/// but settles an exact tie (`x.25`, `x.75`, the only ties a binary number can hold) to even where
/// JavaScript picks the larger.
pub(crate) fn to_fixed_1(x: f64) -> String {
    let quarters = x * 4.0;
    if quarters.fract() == 0.0 && (quarters as i64) % 2 == 1 {
        let tenths = (quarters as i64 * 10 + 3) / 4;
        return format!("{}.{}", tenths / 10, tenths % 10);
    }
    format!("{x:.1}")
}

const RELEVANT: [&str; 3] = ["USER_TEXT", "EXECUTION_FEEDBACK", "PLAN_APPROVAL_CARD"];

/// `getRelevantConversationMessages`.
pub fn relevant<'a>(messages: &'a [Value], exclude: Option<&str>) -> Vec<&'a Value> {
    messages.iter().filter(|m| exclude.is_none_or(|id| s(m, "id") != id) && RELEVANT.contains(&s(m, "type"))).collect()
}

pub(super) fn sender_or(m: &Value, fallback: &str) -> String {
    let name = s(m, "senderName");
    if name.is_empty() { fallback.to_string() } else { name.to_string() }
}

/// Who a `USER_TEXT` is from: the user, or a task the user scheduled.
fn user_or_task(m: &Value) -> String {
    super::scheduled_turn::speaker(m).unwrap_or_else(|| "指挥官".to_string())
}

/// `formatConversationLine`.
pub(super) fn conversation_line(m: &Value, user_max: usize, reply_max: usize) -> Option<String> {
    let ts = time_prefix(num(m, "timestamp"));
    match s(m, "type") {
        "USER_TEXT" => {
            let body = truncate_compact(s(m, "content"), user_max);
            (!body.is_empty()).then(|| format!("- {ts}{}: {body}", user_or_task(m)))
        }
        "PLAN_APPROVAL_CARD" => {
            let plan = &m["planPayload"];
            if is_held_turn(m) {
                let stands = match plan["status"].as_str() {
                    Some("APPROVED") => "用户点了开始",
                    Some("CANCELLED") => "用户收起了，没有开始",
                    _ => "还没开始，等用户点",
                };
                let said = truncate_compact(s(plan, "originalGoal"), reply_max);
                return Some(format!("- {ts}{} (到点的话 · {stands}): {said}", sender_or(m, "主控")));
            }
            let status = plan["status"].as_str().unwrap_or("PENDING");
            let names: Vec<&str> = plan["proposedTasks"].as_array().into_iter().flatten().map(|t| s(t, "title")).take(4).collect();
            let names = names.join(" / ");
            let body = if names.is_empty() { truncate_compact(s(m, "content"), reply_max) } else { truncate_compact(&names, reply_max) };
            Some(format!("- {ts}{} (执行方案 · {status}): {body}", sender_or(m, "主控")))
        }
        "EXECUTION_FEEDBACK" => {
            let body = truncate_compact(s(m, "content"), reply_max);
            (!body.is_empty()).then(|| format!("- {ts}{}: {body}", sender_or(m, "主控汇报")))
        }
        _ => None,
    }
}

/// `MemoryBudgetConfig`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    pub keep_recent_turns: usize,
    pub recent_max_chars: usize,
    pub user_line_max_chars: usize,
    pub reply_line_max_chars: usize,
    pub checkpoint_max_chars: usize,
    pub recall_max_chars: usize,
    pub long_term_max_chars: usize,
    pub compaction_token_threshold: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Supervisor,
    Worker,
}

/// `computeMemoryBudget`.
pub fn budget(role: Role, context_window: Option<f64>) -> Budget {
    let ctx = context_window.filter(|c| *c > 0.0).unwrap_or(128_000.0);
    let sup = role == Role::Supervisor;
    let b = |k, r, u, rep, c, rec, l, t| Budget {
        keep_recent_turns: k,
        recent_max_chars: r,
        user_line_max_chars: u,
        reply_line_max_chars: rep,
        checkpoint_max_chars: c,
        recall_max_chars: rec,
        long_term_max_chars: l,
        compaction_token_threshold: t,
    };
    let twelve = (ctx * 0.12).round();
    if ctx >= 180_000.0 {
        if sup {
            b(36, 24_000, 900, 3_200, 4_500, 7_000, 1_800, 18_000.0)
        } else {
            b(24, 16_000, 700, 2_400, 3_000, 6_000, 1_000, 18_000.0)
        }
    } else if ctx >= 100_000.0 {
        let t = twelve.min(16_000.0);
        if sup { b(28, 16_000, 700, 2_200, 3_800, 6_000, 1_500, t) } else { b(20, 12_000, 600, 1_800, 2_400, 5_000, 900, t) }
    } else {
        let t = twelve.max(3_500.0);
        if sup { b(18, 9_000, 500, 1_400, 2_400, 3_500, 1_200, t) } else { b(12, 6_500, 420, 1_100, 1_600, 3_000, 700, t) }
    }
}

/// `estimateMessagesTokens`.
pub fn estimate_tokens(messages: &[&Value]) -> f64 {
    let chars: usize = messages.iter().map(|m| js_len(s(m, "content")) + 24).sum();
    (chars as f64 * 0.55).ceil()
}

/// `buildWorkspaceLongTermMemoryBlock`.
pub fn long_term_block(memories: &[Value], query: Option<&str>, max_items: usize, max_chars: usize) -> String {
    if memories.is_empty() {
        return String::new();
    }
    let tokens = search_tokens(query.unwrap_or_default());
    let pinned: Vec<&Value> = memories.iter().filter(|m| m["pinned"] == true).collect();
    let regular: Vec<&Value> = memories.iter().filter(|m| m["pinned"] != true).collect();
    let n = regular.len();
    let mut scored: Vec<(usize, usize, &Value)> = regular
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let hay = s(m, "ruleSummary").to_lowercase();
            (tokens.iter().filter(|t| hay.contains(t.as_str())).count(), n - i, *m)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0).then_with(|| {
            let by_time = num(b.2, "updatedAt") - num(a.2, "updatedAt");
            if by_time != 0.0 { by_time.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal) } else { b.1.cmp(&a.1) }
        })
    });
    let ordered: Vec<&Value> = pinned.into_iter().chain(scored.into_iter().map(|e| e.2)).take(max_items).collect();
    let mut lines = vec!["[工作区长期记忆（跨会话持久生效）]".to_string()];
    let mut used = js_len(&lines[0]);
    for m in ordered {
        let label = match s(m, "category") {
            "preference" => "偏好",
            "architecture" => "架构",
            "pitfall" => "避坑",
            _ => "经验",
        };
        let star = if m["pinned"] == true { "★ " } else { "" };
        let line = format!("- {star}[{label}] {}", truncate_compact(s(m, "ruleSummary"), 220));
        if lines.len() > 1 && used + js_len(&line) + 1 > max_chars {
            break;
        }
        used += js_len(&line) + 1;
        lines.push(line);
    }
    if lines.len() > 1 { lines.join("\n") } else { String::new() }
}

/// The plans that wait for the user, and the due sentences that wait to be started.
pub(super) fn pending_cards(messages: &[Value]) -> (Vec<&Value>, Vec<&Value>) {
    messages.iter().filter(|m| is_pending_card(m)).partition(|m| !is_held_turn(m))
}

pub(super) fn active(t: &Value) -> bool {
    ACTIVE_THREAD_STATUSES.contains(&s(t, "status"))
}

pub(super) fn failure_reason(t: &Value) -> String {
    [t["receipt"]["summary"].as_str(), t["reworkReason"].as_str(), t["latestLine"].as_str()]
        .into_iter()
        .flatten()
        .find(|r| !r.is_empty())
        .unwrap_or("执行未通过")
        .to_string()
}

/// `buildSessionTaskLedger`.
pub fn task_ledger(threads: &[Value], messages: &[Value], max_threads: usize) -> String {
    let (pending, held) = pending_cards(messages);
    if threads.is_empty() && pending.is_empty() && held.is_empty() {
        return String::new();
    }
    let mut lines = vec!["[当前会话任务台账]".to_string()];
    if let Some(latest) = pending.last() {
        let tasks: Vec<&Value> = latest["planPayload"]["proposedTasks"].as_array().into_iter().flatten().collect();
        let titles: Vec<String> = tasks.iter().map(|t| format!("「{}」({})", s(t, "title"), s(t, "agentName"))).collect();
        let titles = titles.join("、");
        let tail = if titles.is_empty() { String::new() } else { format!("：{}", truncate_compact(&titles, 240)) };
        lines.push(format!("- ⏳ **待指挥官确认方案**：共 {} 项待派发子任务{tail}", tasks.len()));
    }
    for card in held {
        let said = truncate_compact(s(&card["planPayload"], "originalGoal"), 120);
        lines.push(format!("- ⏳ **[还没开始]** 定时任务到点的一句话，等用户点“现在开始”，没有方案，也没有人在做：「{said}」"));
    }
    let mut selected: Vec<&Value> = threads.iter().filter(|t| active(t)).collect();
    let mut finished: Vec<&Value> =
        threads.iter().filter(|t| s(t, "status") == "FAILED").chain(threads.iter().filter(|t| s(t, "status") == "DONE")).collect();
    finished.sort_by(|a, b| num(b, "updatedAt").partial_cmp(&num(a, "updatedAt")).unwrap_or(std::cmp::Ordering::Equal));
    for t in finished {
        if selected.len() >= max_threads {
            break;
        }
        if !selected.iter().any(|x| x["id"] == t["id"]) {
            selected.push(t);
        }
    }
    for t in selected {
        let (title, agent) = (s(t, "title"), s(t, "agentName"));
        if active(t) {
            let detail = match s(t, "latestLine") {
                "" => String::new(),
                line => format!(" · {}", truncate_compact(line, 90)),
            };
            lines.push(format!(
                "- 🔄 **[未完成/{}]** 「{title}」→ 负责: {agent} · 进度 {}%{detail}",
                s(t, "status"),
                js_num(num(t, "progress"))
            ));
        } else if s(t, "status") == "FAILED" {
            lines.push(format!("- ❌ **[失败未完成]** 「{title}」→ 负责: {agent} · 原因: {}", truncate_compact(&failure_reason(t), 120)));
        } else {
            let receipt = &t["receipt"];
            let changed = receipt["filesChanged"].as_f64().unwrap_or(0.0);
            let files = if receipt.is_object() && changed > 0.0 {
                format!("改动 {} 个文件", js_num(changed))
            } else {
                "无代码改动".into()
            };
            let summary = match receipt["summary"].as_str() {
                Some(sum) if !sum.is_empty() => format!(" · {}", truncate_compact(sum, 110)),
                _ => String::new(),
            };
            lines.push(format!(
                "- ✅ **[已完成]** 「{title}」→ 负责: {agent} · {} · {files}{summary}",
                duration_text(receipt["durationMs"].as_f64())
            ));
        }
    }
    lines.join("\n")
}

/// `buildRecentHistoryWithIds`.
fn recent_history(
    messages: &[Value],
    exclude: Option<&str>,
    max_turns: usize,
    max_chars: usize,
    user_max: usize,
    reply_max: usize,
) -> (String, HashSet<String>) {
    let all = relevant(messages, exclude);
    let sliced = &all[all.len().saturating_sub(max_turns)..];
    let entries: Vec<(String, String)> =
        sliced.iter().filter_map(|m| conversation_line(m, user_max, reply_max).map(|l| (s(m, "id").to_string(), l))).collect();
    if entries.is_empty() {
        return (String::new(), HashSet::new());
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut ids = HashSet::new();
    let mut used = 0;
    for (id, line) in entries.iter().rev() {
        if !kept.is_empty() && used + js_len(line) + 1 > max_chars {
            break;
        }
        kept.insert(0, line);
        ids.insert(id.clone());
        used += js_len(line) + 1;
    }
    let mut out = vec!["[最近对话记忆（按时间顺序）]"];
    out.extend(kept);
    (out.join("\n"), ids)
}

/// Inputs of `buildSessionMemoryContext`.
pub struct ContextInput<'a> {
    pub threads: &'a [Value],
    pub messages: &'a [Value],
    pub exclude_message_id: Option<&'a str>,
    pub role: Role,
    pub rolling_summary: Option<&'a str>,
    pub memories: &'a [Value],
    pub query: Option<&'a str>,
    pub context_window: Option<f64>,
    /// Messages of other sessions in the same project with their session title.
    pub cross_session: &'a [(Value, Option<String>)],
    pub mcp_tools_available: bool,
    pub now_ms: i64,
}

/// `buildSessionMemoryContext`.
pub fn context(input: &ContextInput) -> String {
    let sup = input.role == Role::Supervisor;
    let b = budget(input.role, input.context_window);
    let long_term = long_term_block(input.memories, input.query, if sup { 8 } else { 5 }, b.long_term_max_chars);
    let rolling = input.rolling_summary.map(js_trim).filter(|r| !r.is_empty());
    let rolling_block = match input.rolling_summary {
        Some(summary) if rolling.is_some() => {
            format!("[会话前情提要（结构化 Checkpoint 压缩记忆）]\n{}", truncate_compact(summary, b.checkpoint_max_chars))
        }
        _ => String::new(),
    };
    let ledger = task_ledger(input.threads, input.messages, if sup { 10 } else { 6 });
    let (recent, included) = recent_history(
        input.messages,
        input.exclude_message_id,
        b.keep_recent_turns,
        b.recent_max_chars,
        b.user_line_max_chars,
        b.reply_line_max_chars,
    );
    let recall = historical_recall(input.messages, input.query, input.exclude_message_id, &included, b.recall_max_chars, input.now_ms);
    let cross: Vec<&(Value, Option<String>)> = input.cross_session.iter().filter(|(m, _)| !included.contains(s(m, "id"))).collect();
    let mut cross_block = String::new();
    if !cross.is_empty() {
        let mut lines = vec!["[跨会话关联历史召回（同工作区其他历史会话）]".to_string()];
        let mut used = js_len(&lines[0]);
        let cap = 2400usize.min((b.recall_max_chars as f64 * 0.45).round() as usize);
        for (m, title) in cross.iter().take(4) {
            let tag = match title.as_deref().filter(|t| !t.is_empty()) {
                Some(t) => format!("《{}》", truncate_compact(t, 24)),
                None => "历史会话".into(),
            };
            let body = truncate_compact(s(m, "content"), 600);
            if body.is_empty() {
                continue;
            }
            let who = if s(m, "type") == "USER_TEXT" { user_or_task(m) } else { sender_or(m, "主控") };
            let line = format!("- {}[{tag}] {who}: {body}", time_prefix(num(m, "timestamp")));
            if lines.len() > 1 && used + js_len(&line) + 1 > cap {
                break;
            }
            used += js_len(&line) + 1;
            lines.push(line);
        }
        if lines.len() > 1 {
            cross_block = lines.join("\n");
        }
    }
    let hint = if sup && input.mcp_tools_available && (input.messages.len() > b.keep_recent_turns || !cross.is_empty() || rolling.is_some())
    {
        "[历史全量归档查档能力]\n如需核对被压缩的早期原文细节、跨会话讨论或精确数值，可调用 MCP 工具 `search_conversation_history` 检索并调用 `read_history_message` 读取完整未截断记录。".to_string()
    } else {
        String::new()
    };
    [hint, long_term, rolling_block, recall, cross_block, ledger, recent]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

mod block;
mod checkpoint;
mod recall;
mod report;

pub use block::{BlockOptions, session_block, supervisor_mcp_config};

pub use checkpoint::{CHECKPOINT_SYSTEM_PROMPT, compaction, rolling_summary};
use recall::historical_recall;
pub use recall::search_tokens;
pub use report::status_report;

#[cfg(test)]
mod tests;
