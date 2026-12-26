//! The checkpoint compaction rules: when the slid-out messages are folded into the rolling
//! checkpoint, and the deterministic five-section checkpoint used before (or instead of) a model.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::super::text::{js_len, js_trim, re};
use super::{Role, budget, conversation_line, estimate_tokens, num, s, sender_or, time_prefix, truncate_compact};

/// What `shouldTriggerStructuredCompaction` decides: whether to compact, how many recent
/// messages stay verbatim, how many have slid out, and the slid-out ones not yet in the checkpoint.
pub struct Compaction<'a> {
    pub should_compact: bool,
    pub keep_recent: usize,
    pub overflow_count: usize,
    pub uncompacted: Vec<&'a Value>,
}

/// `shouldTriggerStructuredCompaction`.
pub fn compaction<'a>(relevant: &[&'a Value], summarized: usize, context_window: Option<f64>, force: bool) -> Compaction<'a> {
    let b = budget(Role::Supervisor, context_window);
    let total = relevant.len();
    let keep_recent =
        if force { 8.min(total.saturating_sub(2)) } else { 26.min(14.max((b.keep_recent_turns as f64 * 0.65).round() as usize)) };
    if total <= if force { 2 } else { keep_recent } {
        return Compaction { should_compact: false, keep_recent, overflow_count: 0, uncompacted: Vec::new() };
    }
    let overflow = total.saturating_sub(keep_recent);
    let prev = overflow.min(summarized);
    let uncompacted: Vec<&Value> = relevant[prev..overflow].to_vec();
    let tokens = estimate_tokens(&uncompacted);
    if force {
        let uncompacted = if uncompacted.is_empty() { relevant[..overflow].to_vec() } else { uncompacted };
        return Compaction { should_compact: overflow > prev || total > keep_recent, keep_recent, overflow_count: overflow, uncompacted };
    }
    let fresh = overflow - prev;
    let should_compact = fresh >= 6 || (fresh >= 2 && tokens >= b.compaction_token_threshold);
    Compaction { should_compact, keep_recent, overflow_count: overflow, uncompacted }
}

pub const CHECKPOINT_SYSTEM_PROMPT: &str = "你是 AgentOffice 会话记忆压缩引擎。请将[已有检查点]与[新增早期对话]无损合并为一份高信息密度的 5 段结构化 Checkpoint（总长度不超过 1800 字），严格使用以下 5 个 Markdown 二级标题，每条尽量保留 [MM-DD HH:mm] 时间、具体数值结论、预测判断、关键文件路径与状态（禁止寒暄和 CLI 警告噪音）：\n## 1. 用户目标与关键请求\n## 2. 已完成进展与关键数据结论\n## 3. 关键发现、决策与避坑\n## 4. 涉及文件与任务状态\n## 5. 待跟进事项";

const SECTIONS: [&str; 5] = [
    "## 1. 用户目标与关键请求",
    "## 2. 已完成进展与关键数据结论",
    "## 3. 关键发现、决策与避坑",
    "## 4. 涉及文件与任务状态",
    "## 5. 待跟进事项",
];

static USER_LINE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^-\s+(?:\[[0-9]{2}-[0-9]{2}\s+[0-9]{2}:[0-9]{2}\]\s+)?(?:指挥官|定时任务(?:「.*?」)?（由用户设定）):"));
static WARNING_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^warning:\s+--mode auto"));
static FOLLOW_UP: LazyLock<Regex> = LazyLock::new(|| re(r"(?:❌|未能完成|失败|⚠️|待跟进|需要.*补充|缺少)"));
static FINDING: LazyLock<Regex> = LazyLock::new(|| re(r"(?:原因|发现|避坑|规范|架构|决定|注意)"));
static FILE_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z0-9_.-]+\.(?:ts|tsx|js|jsx|json|md|py|html|css|glb)"));

/// `parseCheckpointBuckets`.
fn checkpoint_buckets(raw: Option<&str>) -> [Vec<String>; 5] {
    let mut buckets: [Vec<String>; 5] = Default::default();
    let text = js_trim(raw.unwrap_or_default());
    let mut current = 1;
    for raw_line in text.split('\n').filter(|_| !text.is_empty()) {
        let line = js_trim(raw_line);
        if line.is_empty() {
            continue;
        }
        if let Some(i) = SECTIONS.iter().position(|sec| line.starts_with(&sec[..5])) {
            current = i;
            continue;
        }
        if USER_LINE.is_match(line) {
            buckets[0].push(line.to_string());
        } else if !WARNING_LINE.is_match(line) {
            buckets[current].push(line.to_string());
        }
    }
    buckets
}

/// `buildDeterministicRollingSummary`.
pub fn rolling_summary(previous: Option<&str>, older: &[&Value], max_chars: usize) -> String {
    let mut buckets = checkpoint_buckets(previous);
    for m in older {
        match s(m, "type") {
            "USER_TEXT" => buckets[0].extend(conversation_line(m, 240, 240)),
            "PLAN_APPROVAL_CARD" => buckets[3].extend(conversation_line(m, 220, 260)),
            "EXECUTION_FEEDBACK" => {
                let body = truncate_compact(s(m, "content"), 360);
                if body.is_empty() {
                    continue;
                }
                let ts = time_prefix(num(m, "timestamp"));
                let line = format!("- {ts}{}: {body}", sender_or(m, "主控汇报"));
                let section = if FOLLOW_UP.is_match(&body) {
                    4
                } else if FINDING.is_match(&body) {
                    2
                } else {
                    1
                };
                buckets[section].push(line);
                let mut files: Vec<&str> = Vec::new();
                for f in FILE_NAME.find_iter(&body) {
                    if !files.contains(&f.as_str()) {
                        files.push(f.as_str());
                    }
                }
                if !files.is_empty() {
                    files.truncate(6);
                    buckets[3].push(format!("- {ts}相关文件: {}", files.join(", ")));
                }
            }
            _ => {}
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut total = 0;
    let per_section = 360.max(max_chars / 4);
    for (sec, bucket) in SECTIONS.iter().zip(buckets.iter()) {
        let mut deduped: Vec<&String> = Vec::new();
        for l in bucket {
            if !deduped.contains(&l) {
                deduped.push(l);
            }
        }
        let mut picked: Vec<&str> = Vec::new();
        let mut sec_chars = js_len(sec) + 1;
        for l in deduped.iter().rev() {
            if !picked.is_empty() && sec_chars + js_len(l) + 1 > per_section {
                break;
            }
            if total + sec_chars + js_len(l) + 2 > max_chars && !out.is_empty() {
                break;
            }
            picked.insert(0, l);
            sec_chars += js_len(l) + 1;
        }
        if !picked.is_empty() {
            let mut section = vec![*sec];
            section.extend(picked);
            out.push(section.join("\n"));
            total += sec_chars + 2;
        }
    }
    js_trim(&out.join("\n\n")).to_string()
}
