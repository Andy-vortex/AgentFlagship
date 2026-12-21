//! Conversation history reads: search, one message with its neighbours, date hints and the
//! local time text the TypeScript kernel shows (`searchHistoryMessages`, `getMessageWithContext`,
//! `extractDateRangeFromHint` in packages/kernel/src). Times are the machine's local time, as in
//! the TypeScript kernel.

use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone};
use rusqlite::{Connection, OptionalExtension, params_from_iter, types::Value as Sql};
use serde_json::{Map, Value, json};

use crate::error::ApiResult;
use crate::repo;

const RELEVANT_TYPES: [&str; 3] = ["USER_TEXT", "EXECUTION_FEEDBACK", "PLAN_APPROVAL_CARD"];

/// `MM-DD HH:mm` in local time.
pub fn time_text(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(time) => time.format("%m-%d %H:%M").to_string(),
        None => String::new(),
    }
}

/// `new Date(year, month - 1, day)`: out-of-range months and days roll over like JavaScript.
fn js_date(year: i32, month: i64, day: i64) -> Option<NaiveDate> {
    let months = month - 1;
    let first = NaiveDate::from_ymd_opt(year + months.div_euclid(12) as i32, months.rem_euclid(12) as u32 + 1, 1)?;
    first.checked_add_signed(Duration::days(day - 1))
}

fn local_ms(date: NaiveDate, h: u32, m: u32, s: u32, ms: i64) -> Option<i64> {
    let naive = date.and_hms_opt(h, m, s)?;
    Local.from_local_datetime(&naive).earliest().map(|t| t.timestamp_millis() + ms)
}

fn day_range(date: NaiveDate) -> (Option<i64>, Option<i64>) {
    (local_ms(date, 0, 0, 0, 0), local_ms(date, 23, 59, 59, 999))
}

fn digits_before(chars: &[char], end: usize) -> Option<i64> {
    let mut start = end;
    while start > 0 && end - start < 2 && chars[start - 1].is_ascii_digit() {
        start -= 1;
    }
    (start < end).then(|| chars[start..end].iter().collect::<String>().parse().ok()).flatten()
}

/// `(\d{1,2})月(\d{1,2})[日号]`
fn month_day(chars: &[char]) -> Option<(i64, i64)> {
    for (i, c) in chars.iter().enumerate() {
        if *c != '月' {
            continue;
        }
        let Some(month) = digits_before(chars, i) else { continue };
        let mut j = i + 1;
        while j < chars.len() && j - (i + 1) < 2 && chars[j].is_ascii_digit() {
            j += 1;
        }
        if j > i + 1 && j < chars.len() && (chars[j] == '日' || chars[j] == '号') {
            let day = chars[i + 1..j].iter().collect::<String>().parse().ok()?;
            return Some((month, day));
        }
    }
    None
}

/// `(?:^|[^\d])(\d{2})-(\d{2})(?:[^\d]|$)`
fn dashed(chars: &[char]) -> Option<(i64, i64)> {
    let digit = |i: usize| chars.get(i).is_some_and(|c| c.is_ascii_digit());
    for i in 0..chars.len() {
        if (i == 0 || !digit(i - 1))
            && digit(i)
            && digit(i + 1)
            && chars.get(i + 2) == Some(&'-')
            && digit(i + 3)
            && digit(i + 4)
            && !digit(i + 5)
        {
            let a: String = chars[i..i + 2].iter().collect();
            let b: String = chars[i + 3..i + 5].iter().collect();
            return Some((a.parse().ok()?, b.parse().ok()?));
        }
    }
    None
}

/// Local-day range named by a hint such as 昨天, 昨晚, 前天, 今天, 12月6日 or 12-06.
pub fn date_range(hint: Option<&str>, now_ms: i64) -> (Option<i64>, Option<i64>) {
    let q = hint.unwrap_or_default().trim();
    if q.is_empty() {
        return (None, None);
    }
    let Some(now) = Local.timestamp_millis_opt(now_ms).single() else { return (None, None) };
    let has = |words: &[&str]| words.iter().any(|w| q.contains(w));
    if has(&["昨天", "昨晚", "昨日", "昨夜", "前一天"]) {
        let Some(day) = Local.timestamp_millis_opt(now_ms - 86_400_000).single().map(|t| t.date_naive()) else { return (None, None) };
        let (start, end) = day_range(day);
        if has(&["昨晚", "昨天晚", "昨夜", "晚间", "夜里", "深夜", "晚上"]) {
            return (local_ms(day, 17, 0, 0, 0), end);
        }
        return (start, end);
    }
    if q.contains("前天") {
        return Local.timestamp_millis_opt(now_ms - 2 * 86_400_000).single().map(|t| day_range(t.date_naive())).unwrap_or((None, None));
    }
    if has(&["今天", "今日"]) {
        return day_range(now.date_naive());
    }
    let chars: Vec<char> = q.chars().collect();
    if let Some((month, day)) = month_day(&chars).or_else(|| dashed(&chars)) {
        return js_date(now.year(), month, day).map(day_range).unwrap_or((None, None));
    }
    (None, None)
}

fn is_cjk(c: char) -> bool {
    ('\u{4e00}'..='\u{9fa5}').contains(&c)
}

fn is_word(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.' || c == '-'
}

fn is_alnum(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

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
pub(crate) fn take_search_work() -> usize {
    SEARCH_WORK.with(|w| w.replace(0))
}

/// Search tokens of `searchHistoryMessages`, in the same order, at most 24.
// Test work counter rules (keep in sync if this function's loops or dedup change):
// +1 per outer `while` iteration across all three passes, +1 per inner `while` step,
// and +`tokens.len()` right before each actual `tokens.contains(&t)` call.
pub fn search_tokens(query: &str) -> Vec<String> {
    let lower: Vec<char> = query.trim().to_lowercase().chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let add = |t: String, tokens: &mut Vec<String>| {
        // Only the first 24 tokens survive `truncate(24)`, and later candidates cannot affect dedup of the first 24.
        if tokens.len() >= 24 {
            return;
        }
        #[cfg(test)]
        count_work(tokens.len());
        if !tokens.contains(&t) {
            tokens.push(t);
        }
    };
    // [a-z0-9_.-]{2,}
    let mut i = 0;
    while i < lower.len() {
        #[cfg(test)]
        count_work(1);
        let start = i;
        while i < lower.len() && is_word(lower[i]) {
            #[cfg(test)]
            count_work(1);
            i += 1;
        }
        if i - start >= 2 {
            add(lower[start..i].iter().collect(), &mut tokens);
        }
        if i == start {
            i += 1;
        }
    }
    // [a-z0-9]+[\u4e00-\u9fa5] | [\u4e00-\u9fa5][a-z0-9]+
    let mut i = 0;
    while i < lower.len() {
        #[cfg(test)]
        count_work(1);
        let mut j = i;
        while j < lower.len() && is_alnum(lower[j]) {
            #[cfg(test)]
            count_work(1);
            j += 1;
        }
        let found = if j > i && j < lower.len() && is_cjk(lower[j]) {
            Some(j + 1)
        } else if is_cjk(lower[i]) && i + 1 < lower.len() && is_alnum(lower[i + 1]) {
            let mut k = i + 1;
            while k < lower.len() && is_alnum(lower[k]) {
                #[cfg(test)]
                count_work(1);
                k += 1;
            }
            Some(k)
        } else {
            None
        };
        match found {
            Some(end) => {
                let hybrid: String = lower[i..end].iter().collect();
                if hybrid == "大a" || hybrid == "a股" {
                    add(hybrid.clone(), &mut tokens);
                    for extra in ["a股", "大a", "股市"] {
                        add(extra.into(), &mut tokens);
                    }
                } else {
                    add(hybrid, &mut tokens);
                }
                i = end;
            }
            // Every later start inside the same [a-z0-9] run reaches the same `j`, so none of them matches either.
            None => i = if j > i { j } else { i + 1 },
        }
    }
    // [\u4e00-\u9fa5]{2,} and its bigrams
    let mut i = 0;
    while i < lower.len() {
        #[cfg(test)]
        count_work(1);
        let start = i;
        while i < lower.len() && is_cjk(lower[i]) {
            #[cfg(test)]
            count_work(1);
            i += 1;
        }
        if i - start >= 2 {
            let run = &lower[start..i];
            if run.len() <= 8 {
                add(run.iter().collect(), &mut tokens);
            }
            for pair in run.windows(2) {
                add(pair.iter().collect(), &mut tokens);
            }
        }
        if i == start {
            i += 1;
        }
    }
    tokens.truncate(24);
    tokens
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The first `max` UTF-16 units of `text` (whole characters only).
pub fn utf16_prefix(text: &str, max: usize) -> &str {
    let mut used = 0;
    for (index, c) in text.char_indices() {
        used += c.len_utf16();
        if used > max {
            return &text[..index];
        }
    }
    text
}

pub struct SearchInput {
    pub session_id: String,
    pub workspace_path: Option<String>,
    pub query: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub cross_session: bool,
    pub limit: f64,
}

/// `searchConversationHistory`: scored hits with an excerpt and local time text.
pub fn search(conn: &Connection, input: SearchInput) -> ApiResult<Value> {
    let results: Vec<Value> = messages(conn, input)?
        .into_iter()
        .map(|(message, title)| {
            let timestamp = message["timestamp"].as_i64().unwrap_or(0);
            let content = message["content"].as_str().unwrap_or_default();
            let excerpt =
                if utf16_len(content) > 480 { format!("{}…", utf16_prefix(content, 480).trim_end()) } else { content.to_string() };
            let mut hit = Map::new();
            hit.insert("messageId".into(), message["id"].clone());
            hit.insert("sessionId".into(), message["sessionId"].clone());
            if let Some(title) = title {
                hit.insert("sessionTitle".into(), json!(title));
            }
            hit.insert("type".into(), message["type"].clone());
            if let Some(name) = message.get("senderName") {
                hit.insert("senderName".into(), name.clone());
            }
            hit.insert("timestamp".into(), message["timestamp"].clone());
            hit.insert("timeText".into(), json!(time_text(timestamp)));
            hit.insert("excerpt".into(), json!(excerpt));
            hit.insert("fullLength".into(), json!(utf16_len(content)));
            Value::Object(hit)
        })
        .collect();
    Ok(json!({ "total": results.len(), "results": results }))
}

/// Search tokens longer than this many characters stay out of the FTS phrase query, and only their
/// first this many characters go into their LIKE pattern. A trigram phrase costs time in proportion
/// to its length times every indexed position of its trigrams, a LIKE pattern in proportion to its
/// length times the text it is tried on, and SQLite refuses LIKE patterns over 50,000 bytes.
pub const LONG_TOKEN_CHARS: usize = 64;

/// The FTS `MATCH` expression: the first ten tokens of three characters or more, minus the long ones.
fn fts_expression(tokens: &[String]) -> Option<String> {
    let kept: Vec<&String> =
        tokens.iter().filter(|t| t.chars().count() >= 3).take(10).filter(|t| t.chars().count() <= LONG_TOKEN_CHARS).collect();
    (!kept.is_empty()).then(|| kept.iter().map(|t| format!("\"{}\"", t.replace('"', "\"\""))).collect::<Vec<_>>().join(" OR "))
}

/// The LIKE pattern of a token: the token, or its first `LONG_TOKEN_CHARS` characters.
fn like_pattern(token: &str) -> String {
    let head = token.char_indices().nth(LONG_TOKEN_CHARS).map_or(token, |(i, _)| &token[..i]);
    format!("%{head}%")
}

/// `searchHistoryMessages`: the best matching messages with their session title, best first.
pub fn messages(conn: &Connection, input: SearchInput) -> ApiResult<Vec<(Value, Option<String>)>> {
    let limit = (input.limit.floor() as i64).clamp(1, 30) as usize;
    let tokens = search_tokens(&input.query);
    let bounded = input.start.is_some() || input.end.is_some();
    if tokens.is_empty() && !bounded {
        return Ok(Vec::new());
    }
    let mut fts_hits: Vec<String> = Vec::new();
    if let Some(expression) = fts_expression(&tokens) {
        // FTS problems fall back to LIKE and in-memory scoring, as in the TypeScript kernel.
        if let Ok(mut stmt) = conn.prepare("SELECT message_id FROM messages_fts WHERE messages_fts MATCH ? LIMIT 200")
            && let Ok(rows) = stmt.query_map([&expression], |r| r.get::<_, Option<String>>(0))
        {
            for id in rows.flatten().flatten() {
                if !id.is_empty() && !fts_hits.contains(&id) {
                    fts_hits.push(id);
                }
            }
        }
    }
    let mut parts = vec!["m.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD')".to_string()];
    let mut binds: Vec<Sql> = Vec::new();
    match (&input.workspace_path, input.cross_session) {
        (Some(path), true) => {
            parts.push("s.workspace_path = ?".into());
            binds.push(Sql::Text(path.clone()));
        }
        _ => {
            parts.push("m.session_id = ?".into());
            binds.push(Sql::Text(input.session_id.clone()));
        }
    }
    if let Some(start) = input.start {
        parts.push("m.timestamp >= ?".into());
        binds.push(Sql::Integer(start));
    }
    if let Some(end) = input.end {
        parts.push("m.timestamp <= ?".into());
        binds.push(Sql::Integer(end));
    }
    if !tokens.is_empty() {
        let mut or = Vec::new();
        for token in tokens.iter().take(12) {
            or.push("lower(m.content) LIKE ?".to_string());
            binds.push(Sql::Text(like_pattern(token)));
        }
        if !fts_hits.is_empty() {
            let list: Vec<&String> = fts_hits.iter().take(80).collect();
            or.push(format!("m.id IN ({})", vec!["?"; list.len()].join(",")));
            binds.extend(list.into_iter().map(|id| Sql::Text(id.clone())));
        }
        parts.push(format!("({})", or.join(" OR ")));
    }
    let sql = format!(
        "SELECT m.*, s.title AS session_title FROM messages m LEFT JOIN sessions s ON s.id = m.session_id WHERE {} ORDER BY m.timestamp DESC LIMIT 120",
        parts.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(Value, Option<String>)> = stmt
        .query_map(params_from_iter(binds.iter()), |row| {
            Ok((repo::map_message(row), row.get::<_, Option<String>>("session_title")?.filter(|t| !t.is_empty())))
        })?
        .collect::<Result<_, _>>()?;
    let mut scored: Vec<(i64, i64, Value, Option<String>)> = rows
        .into_iter()
        .map(|(message, title)| {
            let content = message["content"].as_str().unwrap_or_default().to_lowercase();
            let id = message["id"].as_str().unwrap_or_default();
            let mut score = if fts_hits.iter().any(|h| h == id) { 3 } else { 0 };
            for token in &tokens {
                if content.contains(token.as_str()) {
                    score += if token.chars().count() >= 3 { 3 } else { 2 };
                }
            }
            if message["sessionId"] == input.session_id.as_str() {
                score += 2;
            }
            if bounded {
                score += 3;
            }
            (score, message["timestamp"].as_i64().unwrap_or(0), message, title)
        })
        .filter(|(score, ..)| *score > 0 || bounded)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    scored.truncate(limit);
    Ok(scored.into_iter().map(|(_, _, message, title)| (message, title)).collect())
}

/// `readHistoryMessage`: the full message with up to `radius` relevant neighbours each side.
pub fn message_detail(conn: &Connection, message_id: &str, radius: f64) -> ApiResult<Option<Value>> {
    let target: Option<(Value, Option<String>)> = conn
        .query_row(
            "SELECT m.*, s.title AS session_title FROM messages m LEFT JOIN sessions s ON s.id = m.session_id WHERE m.id = ?",
            [message_id],
            |row| Ok((repo::map_message(row), row.get::<_, Option<String>>("session_title")?.filter(|t| !t.is_empty()))),
        )
        .optional()?;
    let Some((target, title)) = target else { return Ok(None) };
    let target_id = target["id"].as_str().unwrap_or_default().to_string();
    let session_id = target["sessionId"].as_str().unwrap_or_default().to_string();
    let list: Vec<Value> = repo::list_messages(conn, &session_id)?
        .into_iter()
        .filter(|m| m["id"] == target_id.as_str() || RELEVANT_TYPES.iter().any(|t| m["type"] == *t))
        .collect();
    let context: Vec<Value> = match list.iter().position(|m| m["id"] == target_id.as_str()) {
        None => vec![target.clone()],
        Some(index) => {
            let radius = (radius.floor() as i64).clamp(0, 6) as usize;
            let start = index.saturating_sub(radius);
            let end = (index + radius + 1).min(list.len());
            list[start..end].to_vec()
        }
    };
    let messages: Vec<Value> = context
        .into_iter()
        .map(|m| {
            let mut item = Map::new();
            item.insert("messageId".into(), m["id"].clone());
            item.insert("type".into(), m["type"].clone());
            if let Some(name) = m.get("senderName") {
                item.insert("senderName".into(), name.clone());
            }
            item.insert("timestamp".into(), m["timestamp"].clone());
            item.insert("timeText".into(), json!(time_text(m["timestamp"].as_i64().unwrap_or(0))));
            item.insert("content".into(), m["content"].clone());
            item.insert("isTarget".into(), json!(m["id"] == target_id.as_str()));
            Value::Object(item)
        })
        .collect();
    let mut detail = Map::new();
    detail.insert("found".into(), json!(true));
    if let Some(title) = title {
        detail.insert("sessionTitle".into(), json!(title));
    }
    detail.insert("targetMessageId".into(), json!(target_id));
    detail.insert("messages".into(), Value::Array(messages));
    Ok(Some(Value::Object(detail)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_follow_the_typescript_rules() {
        assert_eq!(search_tokens("契约"), vec!["契约"]);
        assert_eq!(search_tokens("Hello 世界和平"), vec!["hello", "世界和平", "世界", "界和", "和平"]);
        assert_eq!(search_tokens("看看大A走势"), vec!["大a", "a股", "股市", "看看大", "看看", "看大", "走势"]);
        assert!(search_tokens("a").is_empty());
    }

    #[test]
    fn date_hints_name_local_days() {
        let now = Local.with_ymd_and_hms(2026, 12, 17, 15, 30, 0).unwrap().timestamp_millis();
        let (start, end) = date_range(Some("昨晚的讨论"), now);
        assert_eq!(start, Some(Local.with_ymd_and_hms(2026, 12, 16, 17, 0, 0).unwrap().timestamp_millis()));
        assert_eq!(end, Some(Local.with_ymd_and_hms(2026, 12, 16, 23, 59, 59).unwrap().timestamp_millis() + 999));
        let (start, _) = date_range(Some("12月6日那次"), now);
        assert_eq!(start, Some(Local.with_ymd_and_hms(2026, 12, 6, 0, 0, 0).unwrap().timestamp_millis()));
        let (start, _) = date_range(Some("2月30号"), now);
        assert_eq!(start, Some(Local.with_ymd_and_hms(2026, 3, 2, 0, 0, 0).unwrap().timestamp_millis()), "rolls over like Date");
        let (start, _) = date_range(Some("见 03-04 记录"), now);
        assert_eq!(start, Some(Local.with_ymd_and_hms(2026, 3, 4, 0, 0, 0).unwrap().timestamp_millis()));
        // As with the TypeScript pattern, "26-03" is refused (a digit before it) but "03-04" matches.
        let (start, _) = date_range(Some("2026-03-04"), now);
        assert_eq!(start, Some(Local.with_ymd_and_hms(2026, 3, 4, 0, 0, 0).unwrap().timestamp_millis()));
        assert_eq!(date_range(Some("123-45"), now), (None, None), "three digits before the dash do not match");
        assert_eq!(date_range(Some("随便"), now), (None, None));
    }

    #[test]
    fn prefixes_count_utf16_units() {
        assert_eq!(utf16_prefix("ab😀c", 3), "ab");
        assert_eq!(utf16_prefix("ab😀c", 4), "ab😀");
    }

    // Frozen copy of history::search_tokens at 67d806d. Do not edit.
    fn ref_is_cjk(c: char) -> bool {
        ('\u{4e00}'..='\u{9fa5}').contains(&c)
    }

    fn ref_is_word(c: char) -> bool {
        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.' || c == '-'
    }

    fn ref_is_alnum(c: char) -> bool {
        c.is_ascii_lowercase() || c.is_ascii_digit()
    }

    fn reference_search_tokens(query: &str) -> Vec<String> {
        let lower: Vec<char> = query.trim().to_lowercase().chars().collect();
        let mut tokens: Vec<String> = Vec::new();
        let add = |t: String, tokens: &mut Vec<String>| {
            if !tokens.contains(&t) {
                tokens.push(t);
            }
        };
        // [a-z0-9_.-]{2,}
        let mut i = 0;
        while i < lower.len() {
            let start = i;
            while i < lower.len() && ref_is_word(lower[i]) {
                i += 1;
            }
            if i - start >= 2 {
                add(lower[start..i].iter().collect(), &mut tokens);
            }
            if i == start {
                i += 1;
            }
        }
        // [a-z0-9]+[\u4e00-\u9fa5] | [\u4e00-\u9fa5][a-z0-9]+
        let mut i = 0;
        while i < lower.len() {
            let mut j = i;
            while j < lower.len() && ref_is_alnum(lower[j]) {
                j += 1;
            }
            let found = if j > i && j < lower.len() && ref_is_cjk(lower[j]) {
                Some(j + 1)
            } else if ref_is_cjk(lower[i]) && i + 1 < lower.len() && ref_is_alnum(lower[i + 1]) {
                let mut k = i + 1;
                while k < lower.len() && ref_is_alnum(lower[k]) {
                    k += 1;
                }
                Some(k)
            } else {
                None
            };
            match found {
                Some(end) => {
                    let hybrid: String = lower[i..end].iter().collect();
                    if hybrid == "大a" || hybrid == "a股" {
                        add(hybrid.clone(), &mut tokens);
                        for extra in ["a股", "大a", "股市"] {
                            add(extra.into(), &mut tokens);
                        }
                    } else {
                        add(hybrid, &mut tokens);
                    }
                    i = end;
                }
                None => i += 1,
            }
        }
        // [\u4e00-\u9fa5]{2,} and its bigrams
        let mut i = 0;
        while i < lower.len() {
            let start = i;
            while i < lower.len() && ref_is_cjk(lower[i]) {
                i += 1;
            }
            if i - start >= 2 {
                let run = &lower[start..i];
                if run.len() <= 8 {
                    add(run.iter().collect(), &mut tokens);
                }
                for pair in run.windows(2) {
                    add(pair.iter().collect(), &mut tokens);
                }
            }
            if i == start {
                i += 1;
            }
        }
        tokens.truncate(24);
        tokens
    }

    struct Lcg(u64);

    impl Lcg {
        fn next_usize(&mut self, bound: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % bound
        }
    }

    fn gen_query(rng: &mut Lcg, len: usize) -> String {
        const BASE: &[char] = &[
            'a', 'b', 'z', '0', '9', '_', '.', '-', ' ', 'A', 'Q', '大', '股', '市', '一', '下', '个', '这', '测', '试', '为', '什', '么',
            '\n', '，', '😀', 'é', '（', '昨', '天',
        ];
        let mut out = String::with_capacity(len * 3);
        for _ in 0..len {
            let pick = rng.next_usize(BASE.len() + 60);
            let ch = if pick < BASE.len() { BASE[pick] } else { char::from_u32(0x4e00 + (pick - BASE.len()) as u32).unwrap() };
            out.push(ch);
        }
        out
    }

    #[test]
    fn search_tokens_match_the_frozen_reference() {
        let many_cjk: String = (0..50u32).map(|k| char::from_u32(0x4e00 + k).unwrap()).collect();
        let hand_picked: Vec<String> = vec![
            "".into(),
            "a".into(),
            "契约".into(),
            "Hello 世界和平".into(),
            "看看大A走势".into(),
            "大A".into(),
            "a股".into(),
            "ab-大c".into(),
            "a".repeat(5000),
            format!("{}大", "a".repeat(3000)),
            format!("大{}", "1".repeat(3000)),
            "ab,大c".into(),
            many_cjk,
        ];
        for s in &hand_picked {
            assert_eq!(search_tokens(s), reference_search_tokens(s), "{s:?}");
        }
        let mut rng = Lcg(0x5eed_cafe_1234_5678);
        for idx in 0..50_000usize {
            let len = if idx % 1000 == 0 { 3000 } else { rng.next_usize(161) };
            let s = gen_query(&mut rng, len);
            assert_eq!(search_tokens(&s), reference_search_tokens(&s), "{s:?}");
        }
    }

    #[test]
    fn search_tokens_work_is_linear() {
        const N: usize = 16_384;
        let prefix = "[probe:x] ";
        let probe_a = format!("{prefix}{}", "a".repeat(N - prefix.len()));
        let mut rng_cjk = Lcg(0x1111_2222_3333_4444);
        let random_cjk: String = (0..N).map(|_| char::from_u32(0x4e00 + rng_cjk.next_usize(3000) as u32).unwrap()).collect();
        const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
        let mut rng_alnum = Lcg(0xaaaa_bbbb_cccc_dddd);
        let random_alnum: String = (0..N).map(|_| ALNUM[rng_alnum.next_usize(ALNUM.len())] as char).collect();

        let cases = [("probe_a", probe_a), ("random_cjk", random_cjk), ("random_alnum", random_alnum)];
        let results: Vec<(&str, usize, Vec<String>, Vec<String>)> = cases
            .iter()
            .map(|(name, input)| {
                let _ = take_search_work();
                let got = search_tokens(input);
                let work = take_search_work();
                let want = reference_search_tokens(input);
                println!("[history T2] {name}: work={work} (limit={})", 64 * N);
                (*name, work, got, want)
            })
            .collect();
        for (name, work, got, want) in results {
            assert!(work <= 64 * N, "{name}: work={work} exceeded {}", 64 * N);
            assert_eq!(got, want, "{name}");
        }
    }
}

#[cfg(test)]
#[path = "history_fts_tests.rs"]
mod fts_tests;
