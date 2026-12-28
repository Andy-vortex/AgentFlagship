//! The answer a receipt, a direct answer or a compaction keeps (`extractUnifiedAgentResponse` of
//! cli-output-cleaner.ts): the model's own text, without terminal control codes, the
//! orchestrator's banner lines and CLI chrome. The branches run in the TypeScript order: the
//! answer channel, OpenCode NDJSON, Claude stream-json, the Codex final section, Aider, OpenCode
//! text, the generic noise filter. The parsers live in `parse/`.
//!
//! JavaScript's `\w`, `\d` and `\b` are ASCII-only; the patterns spell that out, as Rust's are
//! Unicode-aware.

use std::sync::LazyLock;

use regex::Regex;

use super::claude_stream::ClaudeStreamParser;
use super::parse;
use super::text::{
    js_head, js_len, js_tail, js_trim, js_trim_end, js_trim_start, re, strip_ansi_and_control, strip_leading_reasoning_preamble,
    strip_model_thinking_tags,
};

static BLANKS: LazyLock<Regex> = LazyLock::new(|| re(r"\n{3,}"));
static ECHO_END: LazyLock<Regex> = LazyLock::new(|| re(r"^>\s+[A-Za-z0-9_.-]+\s+·\s+"));
static RULE: LazyLock<Regex> = LazyLock::new(|| re(r"^-{8,}$"));
static ECHO_START: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:opencode\s+run|codex(?-u:\b)|claude(?-u:\b)|aider(?-u:\b)|agy(?-u:\b)|antigravity(?-u:\b)|grok(?-u:\b))"));
static MODEL_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"^>\s+[A-Za-z0-9_.-]+\s+·\s+[A-Za-z0-9_./:-]+$"));
static CODEX_META: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:workdir|model|provider|approval|sandbox|reasoning effort|reasoning summaries|session id|tokens used):?"));
static CODEX_BANNER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^OpenAI Codex v[0-9]"));
static TOKEN_COUNT: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9]{1,3}(?:,[0-9]{3})+$"));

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
    super::degraded::MARK,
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
        let line = js_trim_end(raw);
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
        answer.push(js_trim_end(l));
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

/// Which branch of `extractUnifiedAgentResponse` gave the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Branch {
    Empty,
    Assistant,
    OpenCodeJson,
    ClaudeJson,
    Codex,
    Aider,
    OpenCodeText,
    Generic,
}

/// `extractUnifiedAgentResponse`.
pub fn extract(agent_id: &str, raw_logs: &str, assistant: &str, max: usize) -> String {
    extract_branch(agent_id, raw_logs, assistant, max).1
}

/// `extractUnifiedAgentResponse`, with the branch that answered.
///
/// One Rust-only step: a worker's log keeps the CLI's raw output (the TypeScript kernel keeps the
/// structured CLIs' rendered terminal text, parity `differs`). When there is no answer text and
/// the log holds a structured CLI's events, the log is rendered first, so the branches see what
/// the TypeScript kernel's log would hold.
pub fn extract_branch(agent_id: &str, raw_logs: &str, assistant: &str, max: usize) -> (Branch, String) {
    let direct = strip_leading_reasoning_preamble(&strip_ansi_and_control(assistant));
    if !direct.is_empty() {
        return (Branch::Assistant, clamp(&direct, max, false));
    }
    let rendered = parse::render(agent_id, raw_logs);
    let clean = strip_ansi_and_control(rendered.as_deref().unwrap_or(raw_logs));
    if js_trim(&clean).is_empty() {
        return (Branch::Empty, String::new());
    }
    let answer = |branch: Branch, text: &str| (branch, clamp(&strip_leading_reasoning_preamble(text), max, false));
    if let Some(text) = parse::opencode::parse_output(&clean) {
        return answer(Branch::OpenCodeJson, &text);
    }
    if (clean.contains("\"type\":\"stream_event\"")
        || clean.contains("\"type\": \"stream_event\"")
        || (clean.contains("\"type\":\"assistant\"") && clean.contains("\"type\":\"result\"")))
        && let Some(text) = claude_final(&clean)
    {
        return answer(Branch::ClaudeJson, &text);
    }
    let agent = agent_id.to_lowercase();
    if (agent == "codex" || clean.contains("OpenAI Codex v"))
        && let Some(text) = codex_final(&clean)
    {
        return answer(Branch::Codex, &text);
    }
    if (agent == "aider" || clean.contains("<<<<<<< SEARCH"))
        && let Some(text) = parse::aider::extract(&clean)
    {
        return answer(Branch::Aider, &text);
    }
    if (agent == "opencode" || clean.contains("启动执行成员: OpenCode"))
        && let Some(text) = parse::opencode_text::extract(&clean)
    {
        return answer(Branch::OpenCodeText, &text);
    }
    (Branch::Generic, clamp(&strip_leading_reasoning_preamble(&filter_noise(&clean)), max, true))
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
        assert_eq!(extract("goose", log, "", 100), "完成了");
        // A Claude worker's raw log is read as its rendered terminal text, as the TypeScript
        // kernel keeps it: the streamed piece, not the final message.
        assert_eq!(extract("claude", log, "", 100), "完成");
    }

    const OPENCODE_JSON: &str = "{\"type\":\"text\",\"part\":{\"text\":\"开放代码回答\"}}\n";
    const CLAUDE_JSON: &str = concat!(
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"克劳德回答"}}}"#,
        "\n"
    );
    const CODEX_LOG: &str = "OpenAI Codex v0.1\nuser\n任务\ncodex\n代码回答\ntokens used\n";
    const AIDER_LOG: &str = "Aider v0.8\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE\n助手回答\n";
    const OPENCODE_TEXT: &str = "> build · m/x\n文本回答\n";

    fn branch(agent: &str, log: &str) -> Branch {
        extract_branch(agent, log, "", 1000).0
    }

    /// Each case holds the markers of its branch and of every later one: moving a branch below a
    /// later one turns the case red.
    #[test]
    fn the_branches_run_in_the_typescript_order() {
        let all = [OPENCODE_JSON, CLAUDE_JSON, CODEX_LOG, AIDER_LOG, OPENCODE_TEXT].concat();
        assert_eq!(extract_branch("goose", &all, "答案通道", 1000), (Branch::Assistant, "答案通道".into()));
        assert_eq!(extract_branch("goose", &all, "", 1000), (Branch::OpenCodeJson, "开放代码回答".into()));
        let rest = [CLAUDE_JSON, CODEX_LOG, AIDER_LOG, OPENCODE_TEXT].concat();
        assert_eq!(extract_branch("codex", &rest, "", 1000), (Branch::ClaudeJson, "克劳德回答".into()));
        let rest = [CODEX_LOG, AIDER_LOG, OPENCODE_TEXT].concat();
        assert_eq!(extract_branch("aider", &rest, "", 1000), (Branch::Codex, "代码回答".into()));
        let rest = [AIDER_LOG, OPENCODE_TEXT].concat();
        assert_eq!(branch("opencode", &rest), Branch::Aider);
        assert_eq!(extract_branch("opencode", OPENCODE_TEXT, "", 1000), (Branch::OpenCodeText, "文本回答".into()));
        assert_eq!(extract_branch("goose", "普通输出\n", "", 1000), (Branch::Generic, "普通输出".into()));
        assert_eq!(branch("goose", " \n\x1b[0m"), Branch::Empty);
    }

    #[test]
    fn agent_gated_branches_need_the_agent_or_their_marker() {
        let codex_sections = "user\n任务\ncodex\n回答\n";
        assert_eq!(branch("codex", codex_sections), Branch::Codex);
        assert_eq!(branch("CODEX", codex_sections), Branch::Codex);
        assert_eq!(branch("goose", codex_sections), Branch::Generic);
        assert_eq!(branch("aider", "Aider v1\n回答\n"), Branch::Aider);
        assert_eq!(branch("goose", "Aider v1\n回答\n"), Branch::Generic);
        assert_eq!(branch("goose", OPENCODE_TEXT), Branch::Generic);
        assert_eq!(branch("goose", "[AgentOffice] 启动执行成员: OpenCode (CLI)\n回答\n"), Branch::OpenCodeText);
        // A branch that finds nothing passes on to the next one.
        assert_eq!(branch("codex", "没有分段\n"), Branch::Generic);
    }

    #[test]
    fn a_structured_log_without_answer_text_is_read_as_rendered() {
        let log = "[AgentOffice] 启动执行成员: Grok (CLI)\n{\"type\":\"text\",\"data\":\"你好\"}\n{\"type\":\"end\"}\n[进程退出 code=0]\n";
        assert_eq!(extract_branch("grok", log, "", 1000), (Branch::Generic, "你好".into()));
        // Without rendering the raw events would be the answer.
        assert!(extract("goose", log, "", 1000).contains("\"type\":\"text\""));
        // Plain text of a structured CLI is not rendered (a direct answer's final text).
        assert_eq!(extract("grok", "第一段\n\n第二段", "", 1000), "第一段\n\n第二段");
    }

    #[test]
    fn javascript_word_classes_are_ascii() {
        // `\w` in JavaScript does not match 中, so this is no model line and is kept.
        assert_eq!(filter_noise("> 构建 · 模型\n回答"), "> 构建 · 模型\n回答");
        assert_eq!(filter_noise("> build · gpt-x\n回答"), "回答");
        // `codex\b` matches before a Chinese character in JavaScript.
        assert_eq!(filter_noise("$ codex中文 [推理模式: 低]\n提示\n--------\n回答"), "回答");
        assert_eq!(filter_noise("回答\n１,２３４"), "回答\n１,２３４");
    }
}
