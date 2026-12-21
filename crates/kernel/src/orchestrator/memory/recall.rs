//! Search tokens, time hints and the recall of related history (`tokenizeSearchQuery`,
//! `buildRelevantHistoricalRecall` of session-memory.ts).

use super::*;

const STOP_TOKENS: [&str; 36] = [
    "一下",
    "一个",
    "一些",
    "这个",
    "那个",
    "这里",
    "那里",
    "今天",
    "明天",
    "昨天",
    "昨晚",
    "前天",
    "刚才",
    "之前",
    "上次",
    "复盘",
    "总结",
    "结合",
    "实际",
    "表现",
    "帮我",
    "请问",
    "怎么",
    "如何",
    "什么",
    "为什么",
    "让你",
    "给我",
    "我们",
    "你们",
    "他们",
    "可以",
    "能不能",
    "是否",
    "进行",
    "做一个",
];

static LATIN: LazyLock<Regex> = LazyLock::new(|| re(r"[a-z0-9_.-]{2,}"));
static HYBRID: LazyLock<Regex> = LazyLock::new(|| re(r"[a-z0-9]+[\x{4e00}-\x{9fa5}]|[\x{4e00}-\x{9fa5}][a-z0-9]+"));
static CJK_RUN: LazyLock<Regex> = LazyLock::new(|| re(r"[\x{4e00}-\x{9fa5}]{2,}"));
static EVENING: LazyLock<Regex> = LazyLock::new(|| re(r"(?:昨晚|昨天晚|昨夜|晚间|夜里|深夜|晚上)"));
static YESTERDAY: LazyLock<Regex> = LazyLock::new(|| re(r"(?:昨天|昨晚|昨日|昨夜|前一天)"));
static CN_DATE: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9]{1,2})月([0-9]{1,2})[日号]"));
static DASH_DATE: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|[^0-9])([0-9]{2})-([0-9]{2})(?:[^0-9]|$)"));

#[cfg(test)]
thread_local! {
    static SEARCH_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn count_work(n: usize) {
    SEARCH_WORK.with(|w| w.set(w.get() + n));
}

/// Resets the counter and returns what it held.
#[cfg(test)]
pub(super) fn take_search_work() -> usize {
    SEARCH_WORK.with(|w| w.replace(0))
}

/// `extractSearchTokens`.
// Test work counter rules (keep in sync if this function's candidate loop or dedup changes):
// +1 per `add` call, and +`tokens.len()` right before each actual `tokens.iter().any(..)` call.
pub fn search_tokens(query: &str) -> Vec<String> {
    let cleaned = js_trim(&query.to_lowercase()).to_string();
    let mut tokens: Vec<String> = Vec::new();
    let mut add = |token: &str| {
        #[cfg(test)]
        count_work(1);
        let t = js_trim(token);
        // Only the first 36 tokens survive `truncate(36)`, and later candidates cannot affect dedup of the first 36.
        if tokens.len() >= 36 || t.is_empty() || STOP_TOKENS.contains(&t) {
            return;
        }
        #[cfg(test)]
        count_work(tokens.len());
        if tokens.iter().any(|x| x == t) {
            return;
        }
        tokens.push(t.to_string());
    };
    if cleaned.is_empty() {
        return Vec::new();
    }
    for m in LATIN.find_iter(&cleaned) {
        add(m.as_str());
    }
    for m in HYBRID.find_iter(&cleaned) {
        add(m.as_str());
        if m.as_str() == "大a" || m.as_str() == "a股" {
            add("a股");
            add("大a");
            add("股市");
        }
    }
    for m in CJK_RUN.find_iter(&cleaned) {
        let run: Vec<char> = m.as_str().chars().collect();
        if run.len() <= 8 {
            add(m.as_str());
        }
        for pair in run.windows(2) {
            add(&pair.iter().collect::<String>());
        }
    }
    tokens.truncate(36);
    tokens
}

fn local_day_key(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

fn month_day_key(ms: i64) -> String {
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%m-%d").to_string()).unwrap_or_default()
}

fn local_hour(ms: i64) -> u32 {
    Local.timestamp_millis_opt(ms).single().map(|t| t.hour()).unwrap_or(0)
}

/// `extractQueryTimeHint`.
fn time_hint(query: &str, now_ms: i64) -> (HashSet<String>, bool) {
    let mut keys = HashSet::new();
    let evening = EVENING.is_match(query);
    if YESTERDAY.is_match(query) {
        keys.insert(local_day_key(now_ms - 86_400_000));
    }
    if query.contains("前天") {
        keys.insert(local_day_key(now_ms - 2 * 86_400_000));
    }
    for c in CN_DATE.captures_iter(query) {
        keys.insert(format!("MD:{:0>2}-{:0>2}", &c[1], &c[2]));
    }
    for c in DASH_DATE.captures_iter(query) {
        keys.insert(format!("MD:{}-{}", &c[1], &c[2]));
    }
    (keys, evening)
}

/// `[MM-DD HH:mm] ` in local time, or nothing.
/// `buildRelevantHistoricalRecall`.
pub(super) fn historical_recall(
    messages: &[Value],
    query: Option<&str>,
    exclude: Option<&str>,
    skip: &HashSet<String>,
    max_chars: usize,
    now_ms: i64,
) -> String {
    let query = js_trim(query.unwrap_or_default());
    if query.is_empty() {
        return String::new();
    }
    let tokens = search_tokens(query);
    let (days, evening) = time_hint(query, now_ms);
    if tokens.is_empty() && days.is_empty() {
        return String::new();
    }
    let all: Vec<&Value> =
        relevant(messages, exclude).into_iter().filter(|m| matches!(s(m, "type"), "USER_TEXT" | "EXECUTION_FEEDBACK")).collect();
    if all.is_empty() {
        return String::new();
    }
    let score = |m: &Value| -> i64 {
        let hay = strip_model_thinking_tags(&strip_ansi_and_control(s(m, "content"))).to_lowercase();
        let mut score = tokens.iter().filter(|t| hay.contains(t.as_str())).map(|t| if js_len(t) >= 3 { 3 } else { 2 }).sum::<i64>();
        let ts = num(m, "timestamp") as i64;
        if ts != 0 && !days.is_empty() && (days.contains(&local_day_key(ts)) || days.contains(&format!("MD:{}", month_day_key(ts)))) {
            score += 4;
            if evening && local_hour(ts) >= 18 {
                score += 3;
            }
        }
        score
    };
    let threshold = if days.is_empty() { 3 } else { 4 };
    let mut candidates: Vec<(usize, i64)> =
        all.iter().enumerate().map(|(i, m)| (i, score(m))).filter(|(i, sc)| !skip.contains(s(all[*i], "id")) && *sc >= threshold).collect();
    candidates.sort_by(|a, b| {
        b.1.cmp(&a.1).then_with(|| num(all[b.0], "timestamp").partial_cmp(&num(all[a.0], "timestamp")).unwrap_or(std::cmp::Ordering::Equal))
    });
    if candidates.is_empty() {
        return String::new();
    }
    let mut picked: Vec<usize> = Vec::new();
    let mut pick = |i: usize| {
        if !picked.contains(&i) {
            picked.push(i);
        }
    };
    for &(idx, _) in candidates.iter().take(4) {
        pick(idx);
        if s(all[idx], "type") == "USER_TEXT" {
            let next = all.iter().enumerate().take(all.len().min(idx + 3)).skip(idx + 1);
            if let Some((j, m)) = next.into_iter().find(|(_, m)| s(m, "type") == "EXECUTION_FEEDBACK")
                && !skip.contains(s(m, "id"))
            {
                pick(j);
            }
        } else {
            for j in (idx.saturating_sub(2)..idx).rev() {
                if s(all[j], "type") == "USER_TEXT" {
                    if !skip.contains(s(all[j], "id")) {
                        pick(j);
                    }
                    break;
                }
            }
        }
    }
    picked.sort_unstable();
    let mut lines = vec!["[关联历史记录原文召回（按当前问题自动检索）]".to_string()];
    let mut used = js_len(&lines[0]);
    for idx in picked {
        let Some(line) = conversation_line(all[idx], 600, 2400) else { continue };
        if lines.len() > 1 && used + js_len(&line) + 1 > max_chars {
            break;
        }
        used += js_len(&line) + 1;
        lines.push(line);
    }
    if lines.len() > 1 { lines.join("\n") } else { String::new() }
}
