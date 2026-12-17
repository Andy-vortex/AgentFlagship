//! The worker answer a receipt keeps (`extractUnifiedAgentResponse` of cli-output-cleaner.ts):
//! the model's own text, without terminal control codes, the orchestrator's banner lines and CLI
//! chrome. Claude stream-json, the Codex final section and the generic noise filter are ported;
//! the OpenCode, Aider and generic stream-json parsers are not (their logs take the generic path).

use std::sync::LazyLock;

use regex::Regex;

use super::claude_stream::ClaudeStreamParser;
use super::text::{
    js_head, js_len, js_tail, js_trim, js_trim_start, re, strip_ansi_and_control, strip_leading_reasoning_preamble,
    strip_model_thinking_tags,
};

static BLANKS: LazyLock<Regex> = LazyLock::new(|| re(r"\n{3,}"));
static ECHO_END: LazyLock<Regex> = LazyLock::new(|| re(r"^>\s+[\w.-]+\s+·\s+"));
static RULE: LazyLock<Regex> = LazyLock::new(|| re(r"^-{8,}$"));
static ECHO_START: LazyLock<Regex> = LazyLock::new(|| re(r"(?:opencode\s+run|codex\b|claude\b|aider\b|agy\b|antigravity\b|grok\b)"));
static MODEL_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"^>\s+[\w.-]+\s+·\s+[\w./:-]+$"));
static CODEX_META: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:workdir|model|provider|approval|sandbox|reasoning effort|reasoning summaries|session id|tokens used):?"));
static CODEX_BANNER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^OpenAI Codex v\d"));
static TOKEN_COUNT: LazyLock<Regex> = LazyLock::new(|| re(r"^\d{1,3}(?:,\d{3})+$"));

const NOISE_PREFIXES: &[&str] = &[
    "[AgentOffice]",
    "[AgentFlagship]",
    "[成本路由]",
    "[思考调度]",
    "[API 推理]",
    "[模型自适应切换]",
    "[路由自动降级]",
    "[claude-code:",
    "[进程退出 code=",
    "[超时保护]",
    "[工具]",
    "工作目录:",
    "尝试轮次:",
    "$ ",
];

/// `filterCommonNoiseLines`.
pub fn filter_noise(clean: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for raw in clean.split('\n') {
        let line = raw.trim_end();
        let trimmed = js_trim(line);
        if skipping {
            if ECHO_END.is_match(trimmed) || RULE.is_match(trimmed) {
                skipping = false;
            }
            continue;
        }
        if trimmed.starts_with("$ ") && ECHO_START.is_match(trimmed) && trimmed.contains("[推理模式:") {
            skipping = true;
            continue;
        }
        if NOISE_PREFIXES.iter().any(|p| trimmed.starts_with(p))
            || MODEL_LINE.is_match(trimmed)
            || CODEX_META.is_match(trimmed)
            || CODEX_BANNER.is_match(trimmed)
            || RULE.is_match(trimmed)
        {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| TOKEN_COUNT.is_match(js_trim(l))) {
        out.pop();
    }
    js_trim(&BLANKS.replace_all(&out.join("\n"), "\n\n")).to_string()
}

/// `clampResponseLength`.
pub fn clamp(text: &str, max: usize, keep_tail: bool) -> String {
    let normalized = BLANKS.replace_all(text, "\n\n");
    let normalized = js_trim(&normalized);
    if normalized.is_empty() {
        return String::new();
    }
    if js_len(normalized) <= max {
        return normalized.to_string();
    }
    if keep_tail {
        return format!("…\n{}", js_trim_start(js_tail(normalized, max)));
    }
    let mut sliced = super::text::js_trim_end(js_head(normalized, max)).to_string();
    if sliced.matches("```").count() % 2 == 1 {
        sliced.push_str("\n```");
    }
    format!("{sliced}\n\n…（内容过长，完整输出请查看右侧实时终端）")
}

/// `extractCodexFinalSection`.
pub fn codex_final(clean: &str) -> Option<String> {
    let lines: Vec<&str> = clean.split('\n').collect();
    let is = |l: &str, w: &str| js_trim(l).to_lowercase() == w;
    let markers = lines.iter().any(|l| CODEX_BANNER.is_match(js_trim(l)))
        || (lines.iter().any(|l| is(l, "user")) && lines.iter().any(|l| is(l, "codex")));
    if !markers {
        return None;
    }
    let last = lines.iter().rposition(|l| is(l, "codex"))?;
    let mut answer = Vec::new();
    for l in &lines[last + 1..] {
        let t = js_trim(l);
        if t.to_lowercase() == "tokens used"
            || t.starts_with("[进程退出 code=")
            || t.starts_with("[超时保护]")
            || t.starts_with("[AgentOffice 执行完成]")
        {
            break;
        }
        answer.push(l.trim_end());
    }
    let lines = answer.join("\n");
    let joined = BLANKS.replace_all(&lines, "\n\n");
    let result = strip_model_thinking_tags(js_trim(&joined));
    (!result.is_empty()).then_some(result)
}

fn claude_final(clean: &str) -> Option<String> {
    let mut parser = ClaudeStreamParser::default();
    parser.feed(clean);
    parser.flush();
    if !parser.saw_events() {
        return None;
    }
    let text = parser.final_text();
    (!text.is_empty()).then_some(text)
}

/// `extractUnifiedAgentResponse`.
pub fn extract(agent_id: &str, raw_logs: &str, assistant: &str, max: usize) -> String {
    let direct = strip_leading_reasoning_preamble(&strip_ansi_and_control(assistant));
    if !direct.is_empty() {
        return clamp(&direct, max, false);
    }
    let clean = strip_ansi_and_control(raw_logs);
    if js_trim(&clean).is_empty() {
        return String::new();
    }
    if (clean.contains("\"type\":\"stream_event\"")
        || clean.contains("\"type\": \"stream_event\"")
        || (clean.contains("\"type\":\"assistant\"") && clean.contains("\"type\":\"result\"")))
        && let Some(text) = claude_final(&clean)
    {
        return clamp(&strip_leading_reasoning_preamble(&text), max, false);
    }
    if (agent_id.eq_ignore_ascii_case("codex") || clean.contains("OpenAI Codex v"))
        && let Some(text) = codex_final(&clean)
    {
        return clamp(&strip_leading_reasoning_preamble(&text), max, false);
    }
    clamp(&strip_leading_reasoning_preamble(&filter_noise(&clean)), max, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_and_chrome_lines_are_dropped() {
        let log = "\x1b[36m[AgentOffice]\x1b[0m 启动执行成员: Codex CLI (CLI)\r\n\x1b[90m工作目录: /w\x1b[0m\r\n尝试轮次: 1/6\r\n\
                   [思考调度] 中等\r\n$ codex <prompt (12 chars)>\r\nOpenAI Codex v0.1\r\nmodel: x\r\n--------\r\n正在写入 src/core.ts\r\n\
                   已写入 src/core.ts\r\n\r\n\r\n\r\n[进程退出 code=0]\r\n1,234";
        assert_eq!(filter_noise(&strip_ansi_and_control(log)), "正在写入 src/core.ts\n已写入 src/core.ts");
    }

    #[test]
    fn an_echoed_prompt_is_skipped_until_the_model_line() {
        let log = "$ codex exec [推理模式: 深度思考] 很长的提示\n提示第二行\n> codex · gpt-x\n回答";
        assert_eq!(filter_noise(log), "回答");
    }

    #[test]
    fn the_codex_final_section_is_the_text_after_the_last_codex_marker() {
        let log = "user\n写文件\ncodex\n第一次\ncodex\n最终回答\n<think>x</think>\ntokens used\n123";
        assert_eq!(codex_final(log).as_deref(), Some("最终回答"));
        assert_eq!(codex_final("没有标记"), None);
        assert_eq!(extract("codex", log, "", 100), "最终回答");
    }

    #[test]
    fn the_assistant_channel_wins_and_long_text_is_clamped() {
        assert_eq!(extract("codex", "日志", "  直接回答  ", 100), "直接回答");
        let long = "a".repeat(30);
        assert_eq!(clamp(&long, 10, true), format!("…\n{}", "a".repeat(10)));
        let fenced = format!("```\n{}", "b".repeat(20));
        assert!(clamp(&fenced, 10, false).starts_with("```\nbbbbbb\n```\n\n…（内容过长"));
    }

    #[test]
    fn claude_stream_json_gives_the_final_text() {
        let log = concat!(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"完成"}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"完成了"}]}}"#,
            "\n",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"完成了"}"#,
            "\n"
        );
        assert_eq!(extract("claude", log, "", 100), "完成了");
    }
}
