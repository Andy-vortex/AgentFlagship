//! Compares the port with the TypeScript kernel's output for the same input: `fixture.json` holds
//! the messages, threads and memories and what `session-memory.ts` returned for them (made with
//! the time zone set to UTC; times are masked, so the comparison holds in any zone within eleven
//! hours of UTC, which keeps every message on its day).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::*;

static FIXTURE: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("fixture.json")).expect("fixture"));
static TIME: LazyLock<Regex> = LazyLock::new(|| re(r"\[[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}\] "));

fn masked(text: &str) -> String {
    TIME.replace_all(text, "[T] ").into_owned()
}

fn list(key: &str) -> Vec<Value> {
    FIXTURE[key].as_array().cloned().unwrap_or_default()
}

fn expected(key: &str) -> &'static Value {
    &FIXTURE["expected"][key]
}

fn assert_text(actual: &str, expected: &Value) {
    assert_eq!(masked(actual), masked(expected.as_str().expect("text")));
}

#[test]
fn long_term_block_matches() {
    let memories = list("memories");
    for (query, want) in list("queries").iter().zip(expected("longTerm").as_array().unwrap()) {
        assert_text(&long_term_block(&memories, query.as_str(), 3, 1200), want);
    }
}

#[test]
fn ledger_matches() {
    let (threads, messages) = (list("threads"), list("messages"));
    assert_text(&task_ledger(&threads, &messages, 3), expected("ledger"));
    let done: Vec<Value> = threads.iter().filter(|t| t["status"] == "DONE").cloned().collect();
    assert_text(&task_ledger(&done, &[], 6), expected("ledgerDone"));
}

#[test]
fn context_matches() {
    let (threads, messages, memories) = (list("threads"), list("messages"), list("memories"));
    let cross: Vec<(Value, Option<String>)> =
        list("cross").into_iter().map(|m| (m.clone(), m["sessionTitle"].as_str().map(str::to_string))).collect();
    let now = Local::now().timestamp_millis();
    let want = expected("contexts").as_array().unwrap();
    let query = FIXTURE["queries"][2].as_str();
    assert_text(
        &context(&ContextInput {
            threads: &threads,
            messages: &messages,
            exclude_message_id: Some("m36"),
            role: Role::Supervisor,
            rolling_summary: Some("## 1. 用户目标与关键请求\n- 指挥官: 旧目标"),
            memories: &memories,
            query,
            context_window: Some(50_000.0),
            cross_session: &cross,
            mcp_tools_available: true,
            now_ms: now,
        }),
        &want[0],
    );
    assert_text(
        &context(&ContextInput {
            threads: &threads,
            messages: &messages,
            exclude_message_id: None,
            role: Role::Worker,
            rolling_summary: None,
            memories: &memories,
            query: Some("大A 股市"),
            context_window: Some(200_000.0),
            cross_session: &[],
            mcp_tools_available: false,
            now_ms: now,
        }),
        &want[1],
    );
    assert_text(
        &context(&ContextInput {
            threads: &[],
            messages: &[],
            exclude_message_id: None,
            role: Role::Supervisor,
            rolling_summary: None,
            memories: &[],
            query: None,
            context_window: None,
            cross_session: &[],
            mcp_tools_available: false,
            now_ms: now,
        }),
        &want[2],
    );
}

#[test]
fn status_reports_match() {
    let (threads, messages) = (list("threads"), list("messages"));
    let done: Vec<Value> = threads.iter().filter(|t| t["status"] == "DONE").cloned().collect();
    let want = expected("reports").as_array().unwrap();
    assert_text(&status_report(&[], &[]), &want[0]);
    assert_text(&status_report(&threads, &messages), &want[1]);
    assert_text(&status_report(&done, &[]), &want[2]);
    assert_text(&status_report(&done[..1], &[]), &want[3]);
}

#[test]
fn compaction_matches() {
    let messages = list("messages");
    let rel = relevant(&messages, None);
    for case in expected("compaction").as_array().unwrap() {
        let force = case["force"] == true;
        let summarized = case["summarized"].as_u64().unwrap() as usize;
        let c = compaction(&rel, summarized, Some(50_000.0), force);
        let ids: Vec<&str> = c.uncompacted.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(
            json!({ "force": force, "summarized": summarized, "should": c.should_compact, "keep": c.keep_recent, "overflow": c.overflow_count, "ids": ids }),
            *case
        );
    }
}

#[test]
fn rolling_summaries_match() {
    let messages = list("messages");
    let rel = relevant(&messages, None);
    let want = expected("rolling").as_array().unwrap();
    let previous =
        "## 2. 已完成进展与关键数据结论\n- 旧进展\nwarning: --mode auto ignored\n- 指挥官: 旧请求\n- [12-01 10:00] 指挥官: 带时间的旧请求";
    assert_text(&rolling_summary(Some(previous), &rel[..12], 3600), &want[0]);
    assert_text(&rolling_summary(None, &rel, 900), &want[1]);
}

#[test]
fn budgets_match() {
    let cases = [
        (Role::Supervisor, None),
        (Role::Worker, Some(50_000.0)),
        (Role::Supervisor, Some(120_000.0)),
        (Role::Worker, Some(1_000_000.0)),
        (Role::Supervisor, Some(0.0)),
    ];
    for ((role, ctx), want) in cases.into_iter().zip(expected("budgets").as_array().unwrap()) {
        let b = budget(role, ctx);
        let got = json!({
            "keepRecentTurns": b.keep_recent_turns, "recentMaxChars": b.recent_max_chars, "userLineMaxChars": b.user_line_max_chars,
            "replyLineMaxChars": b.reply_line_max_chars, "checkpointMaxChars": b.checkpoint_max_chars, "recallMaxChars": b.recall_max_chars,
            "longTermMaxChars": b.long_term_max_chars, "compactionTokenThreshold": b.compaction_token_threshold,
        });
        // JSON numbers: compare as f64 so 15360 and 15360.0 agree.
        for (k, v) in want.as_object().unwrap() {
            assert_eq!(got[k].as_f64(), v.as_f64(), "{k}");
        }
    }
}

#[test]
fn search_tokens_and_rounding() {
    assert_eq!(search_tokens("大A 股市"), vec!["大a", "a股", "股市"]);
    assert_eq!(search_tokens("  "), Vec::<String>::new());
    assert_eq!(to_fixed_1(0.25), "0.3");
    assert_eq!(to_fixed_1(1.25), "1.3");
    assert_eq!(to_fixed_1(0.75), "0.8");
    assert_eq!(to_fixed_1(1.05), "1.1");
    assert_eq!(to_fixed_1(0.15), "0.1");
}
