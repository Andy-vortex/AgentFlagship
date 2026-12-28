//! `buildDeterministicTaskStatusReport`: the status answer built from the session's threads and
//! pending plan cards, used when no model answers a status question.

use serde_json::Value;

use super::{active, duration_text, failure_reason, js_num, num, pending_cards, s, truncate_compact};

/// `selectLatestBatchThreads` (threads read from the database carry no run id, so the batch is
/// the threads created within 15 s of the newest).
fn latest_batch(threads: &[Value]) -> Vec<&Value> {
    let Some(mut latest) = threads.first() else { return Vec::new() };
    for t in &threads[1..] {
        if num(t, "createdAt") >= num(latest, "createdAt") {
            latest = t;
        }
    }
    if let Some(run) = latest["runId"].as_str().filter(|r| !r.is_empty()) {
        let same: Vec<&Value> = threads.iter().filter(|t| t["runId"] == run).collect();
        if !same.is_empty() {
            return same;
        }
    }
    let at = num(latest, "createdAt");
    threads.iter().filter(|t| (num(t, "createdAt") - at).abs() <= 15_000.0).collect()
}

/// `buildDeterministicTaskStatusReport`.
pub fn status_report(threads: &[Value], messages: &[Value]) -> String {
    let (pending, held) = pending_cards(messages);
    let running: Vec<&Value> = threads.iter().filter(|t| active(t)).collect();
    let batch = latest_batch(threads);
    let failed: Vec<&&Value> = batch.iter().filter(|t| s(t, "status") == "FAILED").collect();
    if threads.is_empty() && pending.is_empty() && held.is_empty() {
        return "当前会话还没有派发过任务或待确认方案；如果你需要我处理某项工作，请直接说明具体目标。".into();
    }
    let unfinished = running.len() + pending.len() + held.len() + failed.len();
    let mut sections: Vec<String> = Vec::new();
    if unfinished > 0 {
        let mut parts = Vec::new();
        if !running.is_empty() {
            parts.push(format!("{} 项执行中", running.len()));
        }
        if !pending.is_empty() {
            parts.push(format!("{} 项待确认方案", pending.len()));
        }
        if !held.is_empty() {
            parts.push(format!("{} 句定时的话等你开始", held.len()));
        }
        if !failed.is_empty() {
            parts.push(format!("{} 项失败/中断", failed.len()));
        }
        sections.push(format!("**结论：当前仍有未完成任务**（共 {unfinished} 项：{}）。", parts.join("，")));
        if !running.is_empty() {
            let rows: Vec<String> = running
                .iter()
                .map(|t| {
                    let line = match s(t, "latestLine") {
                        "" => String::new(),
                        l => format!("\n  > 最新状态：{}", truncate_compact(l, 120)),
                    };
                    format!(
                        "- **{}**（负责：{} · 状态：{} · 进度 {}%）{line}",
                        s(t, "title"),
                        s(t, "agentName"),
                        s(t, "status"),
                        js_num(num(t, "progress"))
                    )
                })
                .collect();
            sections.push(format!("### 🔄 进行中任务\n{}", rows.join("\n")));
        }
        if let Some(latest) = pending.last() {
            let rows: Vec<String> = latest["planPayload"]["proposedTasks"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, t)| format!("{}. **{}** → 拟委派 {}", i + 1, s(t, "title"), s(t, "agentName")))
                .collect();
            sections.push(format!("### ⏳ 待确认执行方案\n{}", rows.join("\n")));
        }
        if !held.is_empty() {
            let rows: Vec<String> =
                held.iter().map(|m| format!("- 「{}」", truncate_compact(s(&m["planPayload"], "originalGoal"), 120))).collect();
            sections.push(format!("### ⏳ 还没开始的定时的话（在那张卡上点“现在开始”或“不用了”）\n{}", rows.join("\n")));
        }
        if !failed.is_empty() {
            let rows: Vec<String> = failed
                .iter()
                .map(|t| format!("- **{}**（负责：{}）：{}", s(t, "title"), s(t, "agentName"), truncate_compact(&failure_reason(t), 140)))
                .collect();
            sections.push(format!("### ❌ 当前失败 / 未通过任务\n{}", rows.join("\n")));
        }
        return sections.join("\n\n");
    }
    let done: Vec<&Value> = batch.iter().filter(|t| s(t, "status") == "DONE").copied().collect();
    let shown = if done.is_empty() { batch } else { done };
    sections.push(if shown.len() <= 1 {
        "**结论：当前任务已完成。**".into()
    } else {
        format!("**结论：当前任务（{} 项子任务）已全部完成。**", shown.len())
    });
    if !shown.is_empty() {
        let rows: Vec<String> = shown
            .iter()
            .map(|t| {
                let summary = match t["receipt"]["summary"].as_str() {
                    Some(sum) if !sum.is_empty() => format!(" · {}", truncate_compact(sum, 120)),
                    _ => String::new(),
                };
                format!(
                    "- ✅ **{}**（负责：{} · 用时 {}）{summary}",
                    s(t, "title"),
                    s(t, "agentName"),
                    duration_text(t["receipt"]["durationMs"].as_f64())
                )
            })
            .collect();
        sections.push(rows.join("\n"));
    }
    sections.join("\n\n")
}
