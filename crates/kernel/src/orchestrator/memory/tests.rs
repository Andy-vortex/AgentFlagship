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

// Frozen copy of recall::search_tokens at 67d806d. Do not edit.
const REF_STOP_TOKENS: [&str; 36] = [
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

static REF_LATIN: LazyLock<Regex> = LazyLock::new(|| re(r"[a-z0-9_.-]{2,}"));
static REF_HYBRID: LazyLock<Regex> = LazyLock::new(|| re(r"[a-z0-9]+[\x{4e00}-\x{9fa5}]|[\x{4e00}-\x{9fa5}][a-z0-9]+"));
static REF_CJK_RUN: LazyLock<Regex> = LazyLock::new(|| re(r"[\x{4e00}-\x{9fa5}]{2,}"));

fn reference_search_tokens(query: &str) -> Vec<String> {
    let cleaned = js_trim(&query.to_lowercase()).to_string();
    let mut tokens: Vec<String> = Vec::new();
    let mut add = |token: &str| {
        let t = js_trim(token);
        if t.is_empty() || REF_STOP_TOKENS.contains(&t) || tokens.iter().any(|x| x == t) {
            return;
        }
        tokens.push(t.to_string());
    };
    if cleaned.is_empty() {
        return Vec::new();
    }
    for m in REF_LATIN.find_iter(&cleaned) {
        add(m.as_str());
    }
    for m in REF_HYBRID.find_iter(&cleaned) {
        add(m.as_str());
        if m.as_str() == "大a" || m.as_str() == "a股" {
            add("a股");
            add("大a");
            add("股市");
        }
    }
    for m in REF_CJK_RUN.find_iter(&cleaned) {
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
            let _ = recall::take_search_work();
            let got = search_tokens(input);
            let work = recall::take_search_work();
            let want = reference_search_tokens(input);
            println!("[recall T4] {name}: work={work} (limit={})", 64 * N);
            (*name, work, got, want)
        })
        .collect();
    for (name, work, got, want) in results {
        assert!(work <= 64 * N, "{name}: work={work} exceeded {}", 64 * N);
        assert_eq!(got, want, "{name}");
    }
}

// O4c-R M1: memory tells what a scheduled task said from what the user said, in the recent lines,
// in the recall across sessions and in the compacted summary, also when that is compacted again.
#[test]
fn a_scheduled_message_is_remembered_as_one() {
    let said = json!({"id": "m1", "type": "USER_TEXT", "senderId": "user", "senderName": "定时任务·早会", "content": "汇报一下进度",
        "timestamp": 1_772_442_000_000_i64, "source": {"kind": "schedule", "scheduleId": "sch_1", "name": "早会"}});
    let line = conversation_line(&said, 240, 240).unwrap();
    assert!(line.ends_with("定时任务「早会」（由用户设定）: 汇报一下进度") && !line.contains("指挥官"), "{line}");
    let first = rolling_summary(None, &[&said], 3600);
    let again = rolling_summary(Some(&first), &[], 3600);
    // An older checkpoint that has the line among the results: it is a request, as the user's own are.
    let misplaced = "## 2. 已完成进展与关键数据结论\n- [03-02 01:00] 定时任务「早会」（由用户设定）: 汇报一下进度";
    let moved = rolling_summary(Some(misplaced), &[], 3600);
    for summary in [&first, &again, &moved] {
        let goals = summary.split("## 2.").next().unwrap();
        assert!(goals.contains("定时任务「早会」（由用户设定）: 汇报一下进度"), "{summary}");
    }
    let block = context(&ContextInput {
        threads: &[],
        messages: &[],
        exclude_message_id: None,
        role: Role::Supervisor,
        rolling_summary: None,
        memories: &[],
        query: None,
        context_window: None,
        cross_session: &[(said.clone(), Some("旧会话".into()))],
        mcp_tools_available: false,
        now_ms: 1_772_442_000_001,
    });
    assert!(block.contains("[《旧会话》] 定时任务「早会」（由用户设定）: 汇报一下进度"), "{block}");
    assert!(!block.contains("指挥官"), "{block}");
}
