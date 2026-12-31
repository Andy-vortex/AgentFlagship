//! Claude Code's `--output-format stream-json` as the kernel reads it: the incremental parser
//! (`ClaudeStreamJsonParser` of cli-output-cleaner.ts), the planning outcome check
//! (`readClaudePlanningResult` of claude-planning.ts), the planning model filter
//! (`claudePlanningModel`) and the partial plan preview (`extractPartialPlanMarkdown` of
//! orchestration-support.ts).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::claude_quota::{QuotaStop, QuotaWatch, is_retry};
use super::text::{StreamLineBuffer, ThinkingFilter, js_trim, re, strip_leading_reasoning_preamble, strip_model_thinking_tags};

/// Token figures a stream reported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: i64,
    pub output: i64,
}

/// What one piece of output adds.
#[derive(Debug, Default, PartialEq)]
pub struct Feed {
    /// Text for the live terminal.
    pub terminal: String,
    /// New answer text for the chat.
    pub delta: String,
    /// A new answer turn began after a tool call: the chat drops the earlier interim text.
    pub reset: bool,
    pub tokens: Option<Tokens>,
}

#[derive(Default)]
pub struct ClaudeStreamParser {
    line_buffer: StreamLineBuffer,
    saw_json_event: bool,
    saw_delta_in_turn: bool,
    saw_thinking_in_turn: bool,
    in_tool_use_block: bool,
    assistant_accum: String,
    current_turn_text: String,
    pending_turn_reset: bool,
    result_text: String,
    agg_input: i64,
    agg_output: i64,
    has_tokens: bool,
    filter: ThinkingFilter,
    quota: QuotaWatch,
}

fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

fn num(value: &Value) -> i64 {
    // `typeof x === 'number' ? x : 0`; token counts are whole numbers.
    value.as_f64().map(|f| f as i64).unwrap_or(0)
}

impl ClaudeStreamParser {
    pub fn feed(&mut self, raw: &str) -> Feed {
        let lines = self.line_buffer.push(raw);
        self.process_lines(lines)
    }

    pub fn flush(&mut self) -> Feed {
        let (lines, tail) = self.line_buffer.finish();
        let mut out = self.process_lines(lines);
        if !js_trim(&tail).is_empty() {
            let res = self.process_line(&tail);
            out.terminal.push_str(&res.terminal);
            if res.reset {
                out.delta.clear();
                out.reset = true;
            }
            if !res.delta.is_empty() {
                out.delta.push_str(&res.delta);
            }
            if res.tokens.is_some() {
                out.tokens = res.tokens;
            }
        }
        let flushed = self.filter.flush();
        if !flushed.is_empty() {
            if self.pending_turn_reset && !js_trim(&flushed).is_empty() {
                self.current_turn_text.clear();
                self.pending_turn_reset = false;
                out.delta.clear();
                out.reset = true;
            }
            self.current_turn_text.push_str(&flushed);
            self.assistant_accum.push_str(&flushed);
            out.delta.push_str(&flushed);
        }
        out
    }

    fn process_lines(&mut self, lines: Vec<String>) -> Feed {
        let mut out = Feed::default();
        let mut deltas: Vec<String> = Vec::new();
        for line in lines {
            let res = self.process_line(&line);
            out.terminal.push_str(&res.terminal);
            if res.reset {
                deltas.clear();
                out.reset = true;
            }
            if !res.delta.is_empty() {
                deltas.push(res.delta);
            }
            if res.tokens.is_some() {
                out.tokens = res.tokens;
            }
        }
        out.delta = deltas.concat();
        out
    }

    #[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
    pub fn saw_events(&self) -> bool {
        self.saw_json_event
    }

    #[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
    pub fn final_text(&self) -> String {
        let text = [&self.result_text, &self.current_turn_text, &self.assistant_accum].into_iter().find(|t| !t.is_empty());
        strip_leading_reasoning_preamble(js_trim(text.map_or("", |t| t.as_str())))
    }

    #[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
    pub fn tokens(&self) -> Option<Tokens> {
        self.has_tokens.then_some(Tokens { input: self.agg_input, output: self.agg_output })
    }

    /// Set when the run ended because the account had nothing left (`claude_quota.rs`).
    pub fn quota_stop(&self) -> Option<&QuotaStop> {
        self.quota.stop()
    }

    fn record_usage(&mut self, usage: Option<&Value>) -> Option<Tokens> {
        let usage = usage.filter(|u| u.is_object())?;
        let input = num(&usage["input_tokens"]) + num(&usage["cache_read_input_tokens"]) + num(&usage["cache_creation_input_tokens"]);
        let output = num(&usage["output_tokens"]);
        if input <= 0 && output <= 0 {
            return None;
        }
        self.has_tokens = true;
        self.agg_input = self.agg_input.max(input);
        self.agg_output = self.agg_output.max(output);
        Some(Tokens { input: self.agg_input, output: self.agg_output })
    }

    fn text_delta(&mut self, raw: &str) -> Feed {
        self.saw_delta_in_turn = true;
        let filtered = self.filter.feed(raw);
        let mut reset = false;
        if !filtered.is_empty() {
            if self.pending_turn_reset && !js_trim(&filtered).is_empty() {
                self.current_turn_text.clear();
                self.pending_turn_reset = false;
                reset = true;
            }
            self.current_turn_text.push_str(&filtered);
            self.assistant_accum.push_str(&filtered);
        }
        Feed { terminal: crlf(raw), delta: filtered, reset, tokens: None }
    }

    fn stream_event(&mut self, event: &Value) -> Feed {
        let kind = event["type"].as_str().unwrap_or_default().to_lowercase();
        match kind.as_str() {
            "message_start" => Feed { tokens: self.record_usage(event["message"].get("usage")), ..Feed::default() },
            "content_block_start" => {
                if event["content_block"]["type"] == "tool_use" {
                    self.in_tool_use_block = true;
                    if !js_trim(&self.current_turn_text).is_empty() || !js_trim(&self.assistant_accum).is_empty() {
                        self.pending_turn_reset = true;
                    }
                    let name = event["content_block"]["name"].as_str().unwrap_or("tool");
                    return Feed { terminal: format!("\r\n\x1b[90m[工具] {name}\x1b[0m\r\n"), ..Feed::default() };
                }
                Feed::default()
            }
            "content_block_delta" if event["delta"].is_object() => {
                let delta = &event["delta"];
                if delta["type"] == "text_delta"
                    && let Some(text) = delta["text"].as_str()
                {
                    return self.text_delta(text);
                }
                if delta["type"] == "thinking_delta"
                    && let Some(thinking) = delta["thinking"].as_str()
                {
                    self.saw_thinking_in_turn = true;
                    return Feed { terminal: format!("\x1b[90m{}\x1b[0m", crlf(thinking)), ..Feed::default() };
                }
                Feed::default()
            }
            "content_block_stop" => {
                self.in_tool_use_block = false;
                Feed::default()
            }
            "message_delta" => Feed { tokens: self.record_usage(event.get("usage")), ..Feed::default() },
            _ => Feed::default(),
        }
    }

    fn assistant(&mut self, event: &Value) -> Feed {
        let tokens = self.record_usage(event["message"].get("usage"));
        let mut terminal = String::new();
        let mut deltas: Vec<String> = Vec::new();
        let mut reset = false;
        if !self.saw_delta_in_turn {
            for block in event["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("thinking") if !self.saw_thinking_in_turn => {
                        if let Some(thinking) = block["thinking"].as_str().filter(|t| !js_trim(t).is_empty()) {
                            terminal.push_str(&format!("\x1b[90m{}\x1b[0m\r\n", crlf(thinking)));
                        }
                    }
                    Some("tool_use") => {
                        if !js_trim(&self.current_turn_text).is_empty() || !js_trim(&self.assistant_accum).is_empty() {
                            self.pending_turn_reset = true;
                        }
                        let name = block["name"].as_str().unwrap_or("tool");
                        terminal.push_str(&format!("\x1b[90m[工具] {name}\x1b[0m\r\n"));
                    }
                    Some("text") => {
                        let Some(text) = block["text"].as_str().filter(|t| !t.is_empty()) else { continue };
                        if self.pending_turn_reset && !js_trim(text).is_empty() {
                            self.current_turn_text.clear();
                            self.pending_turn_reset = false;
                            deltas.clear();
                            reset = true;
                        }
                        let prefix = if self.current_turn_text.is_empty() { "" } else { "\n\n" };
                        let filtered = self.filter.feed(&format!("{prefix}{text}"));
                        if !filtered.is_empty() {
                            self.current_turn_text.push_str(&filtered);
                            self.assistant_accum.push_str(&filtered);
                            deltas.push(filtered);
                        }
                        terminal.push_str(&format!("{}\r\n", crlf(text)));
                    }
                    _ => {}
                }
            }
        } else {
            terminal.push_str("\r\n");
        }
        self.saw_delta_in_turn = false;
        self.saw_thinking_in_turn = false;
        Feed { terminal, delta: deltas.concat(), reset, tokens }
    }

    fn result(&mut self, event: &Value) -> Feed {
        let tokens = self.record_usage(event.get("usage"));
        let final_text = event["result"].as_str().map(js_trim).unwrap_or_default().to_string();
        if !final_text.is_empty() {
            self.result_text = final_text.clone();
        }
        let mut out = Feed { tokens, ..Feed::default() };
        if js_trim(&self.assistant_accum).is_empty() && !final_text.is_empty() {
            let filtered = strip_model_thinking_tags(&final_text);
            if !filtered.is_empty() {
                self.assistant_accum = filtered.clone();
                out.terminal = format!("{}\r\n", crlf(&filtered));
                out.delta = filtered;
            }
        }
        if truthy(&event["is_error"]) && !final_text.is_empty() && out.terminal.is_empty() {
            out.terminal = format!("\x1b[31m{final_text}\x1b[0m\r\n");
        }
        out
    }

    fn process_line(&mut self, raw: &str) -> Feed {
        let trimmed = js_trim(raw);
        if trimmed.is_empty() {
            return Feed::default();
        }
        if trimmed.starts_with('{')
            && trimmed.ends_with('}')
            && let Ok(event) = serde_json::from_str::<Value>(trimmed)
            && let Some(kind) = event["type"].as_str()
        {
            self.saw_json_event = true;
            self.quota.event(&event);
            return match kind.to_lowercase().as_str() {
                "stream_event" if event["event"]["type"].is_string() => self.stream_event(&event["event"]),
                "stream_event" => Feed::default(),
                "assistant" => self.assistant(&event),
                "result" => self.result(&event),
                _ => Feed::default(),
            };
        }
        Feed { terminal: format!("{raw}\r\n"), ..Feed::default() }
    }
}

/// JavaScript truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

static PLANNING_MODEL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:sonnet|opus|haiku|fable|opusplan|claude-[\w.-]+)(?:\[1m\])?$"));

/// `claudePlanningModel`: only Claude's own model names are passed to `--model` when planning.
pub fn planning_model(value: Option<&str>) -> Option<String> {
    let id = js_trim(value?);
    (!id.is_empty() && PLANNING_MODEL.is_match(id)).then(|| id.to_string())
}

/// `readClaudePlanningResult`.
#[derive(Debug, Default, PartialEq)]
pub struct PlanningOutcome {
    pub text: Option<String>,
    pub error: Option<String>,
    pub model: Option<String>,
}

static AUTH_FAILURE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)authentication_failed|not logged in|invalid api key|unauthorized"));
static MODEL_FAILURE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)unrecognized_model|invalid model|model_not_found|model.*not available"));

pub fn read_planning_result(stdout: &str, code: Option<i32>, timed_out: bool, aborted: bool, mut model_warning: bool) -> PlanningOutcome {
    let err = |model: Option<String>, message: &str| PlanningOutcome { text: None, error: Some(message.into()), model };
    if aborted {
        return err(None, "规划已取消。");
    }
    if timed_out {
        return err(None, "规划超时，已丢弃未完成的输出，请重新规划。");
    }
    let mut model: Option<String> = None;
    let mut result: Option<Value> = None;
    let (mut failed, mut auth, mut auth_retried) = (false, false, false);
    let mut quota = QuotaWatch::default();
    for line in stdout.split('\n') {
        if js_trim(line).is_empty() {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(line) else { return err(None, "Claude CLI 输出格式异常。") };
        if !event.is_object() {
            // `typeof null === 'object'` passes the JavaScript check and then fails on `.type`.
            return err(None, if event.is_null() { "Claude CLI 输出格式异常。" } else { "Claude CLI 事件格式异常。" });
        }
        if event["type"] == "system"
            && let Some(m) = event["model"].as_str()
        {
            model = Some(m.to_string());
        }
        if event["type"] == "result" {
            result = Some(event.clone());
        }
        quota.event(&event);
        // A request the CLI sends again by itself: how that ends is what counts. (The TypeScript kernel took
        // the word `error` in it for the end and threw away the plan that followed.)
        if is_retry(&event) {
            auth_retried = AUTH_FAILURE.is_match(line);
            continue;
        }
        if truthy(&event["error"])
            || truthy(&event["is_error"])
            || event["type"] == "error"
            || (event["type"] == "result" && event["subtype"] != "success")
        {
            failed = true;
            auth |= AUTH_FAILURE.is_match(line);
            model_warning |= MODEL_FAILURE.is_match(line);
        }
    }
    if auth || (failed && auth_retried) {
        return err(model, "Claude CLI 登录验证失败，请检查用户配置或在终端运行 claude auth login 后重试。");
    }
    let complete = result.as_ref().is_some_and(|r| r["is_error"] == Value::Bool(false));
    if failed || code != Some(0) || !complete {
        if let Some(stop) = quota.stop() {
            return err(model, &stop.words());
        }
        if model_warning {
            return err(model, "Claude CLI 无法识别模型，请检查默认模型和网关配置。");
        }
        if failed {
            return err(model, "Claude CLI 请求失败，请检查服务连接及可用额度。");
        }
        if code != Some(0) {
            let shown = code.map_or_else(|| "进程中断".to_string(), |c| c.to_string());
            return err(model, &format!("Claude CLI 异常退出（{shown}）。"));
        }
        return err(model, "Claude CLI 未返回完整的成功结果。");
    }
    match result.as_ref().and_then(|r| r["result"].as_str()).map(js_trim).filter(|t| !t.is_empty()) {
        Some(text) => PlanningOutcome { text: Some(text.to_string()), error: None, model },
        None => err(model, "Claude CLI 返回了空方案。"),
    }
}

static PLAN_MARKDOWN_KEY: LazyLock<Regex> = LazyLock::new(|| re(r#""planMarkdown"\s*:\s*""#));

/// `extractPartialPlanMarkdown`: the `planMarkdown` string of a JSON answer still being written,
/// unescaped as far as it goes.
pub fn partial_plan_markdown(raw: &str) -> String {
    let Some(found) = PLAN_MARKDOWN_KEY.find(raw) else { return String::new() };
    // JavaScript indexes UTF-16 units; walking the UTF-16 form keeps `\uXXXX` handling identical.
    let units: Vec<u16> = raw[found.end()..].encode_utf16().collect();
    let mut out: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < units.len() {
        let ch = units[i];
        if ch == u16::from(b'\\') {
            if i + 1 >= units.len() {
                break;
            }
            let next = units[i + 1];
            match u8::try_from(next).ok() {
                Some(b'n') => out.push(u16::from(b'\n')),
                Some(b'r') => out.push(u16::from(b'\r')),
                Some(b't') => out.push(u16::from(b'\t')),
                Some(b'"') => out.push(u16::from(b'"')),
                Some(b'\\') => out.push(u16::from(b'\\')),
                Some(b'/') => out.push(u16::from(b'/')),
                Some(b'u') if i + 5 < units.len() => {
                    let hex = String::from_utf16_lossy(&units[i + 2..i + 6]);
                    if let Some(code) = parse_hex_prefix(&hex) {
                        out.push(code);
                        i += 6;
                        continue;
                    }
                    // `Number.parseInt` gave NaN: the JavaScript code then falls through without
                    // adding anything and skips the two characters.
                }
                Some(b'u') => {}
                _ => out.push(next),
            }
            i += 2;
            continue;
        }
        if ch == u16::from(b'"') {
            break;
        }
        out.push(ch);
        i += 1;
    }
    String::from_utf16_lossy(&out)
}

/// `Number.parseInt(hex, 16)` for four characters: the leading hexadecimal digits, if any.
fn parse_hex_prefix(text: &str) -> Option<u16> {
    let digits: String = text.chars().take_while(char::is_ascii_hexdigit).collect();
    if digits.is_empty() { None } else { u16::from_str_radix(&digits, 16).ok() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stream(text: &str) -> String {
        let mut out = String::new();
        out += &json!({"type":"system","subtype":"init","model":"stub-model"}).to_string();
        out += "\n";
        out += &json!({"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":12,"output_tokens":1}}}})
            .to_string();
        out += "\n";
        for piece in [&text[..text.len() / 2], &text[text.len() / 2..]] {
            out +=
                &json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":piece}}})
                    .to_string();
            out += "\n";
        }
        out += &json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}).to_string();
        out += "\n";
        out += &json!({"type":"result","subtype":"success","is_error":false,"result":text,"usage":{"input_tokens":12,"output_tokens":5}})
            .to_string();
        out += "\n";
        out
    }

    #[test]
    fn stream_json_gives_deltas_terminal_text_and_the_final_answer() {
        let raw = stream("hello world");
        let mut parser = ClaudeStreamParser::default();
        let (head, tail) = raw.split_at(37);
        let mut a = parser.feed(head);
        let b = parser.feed(tail);
        a.delta += &b.delta;
        a.terminal += &b.terminal;
        let c = parser.flush();
        assert_eq!(a.delta + &c.delta, "hello world");
        assert!(a.terminal.contains("hello world") || a.terminal.contains("hello"));
        assert_eq!(parser.final_text(), "hello world");
        assert_eq!(parser.tokens(), Some(Tokens { input: 12, output: 5 }));
        assert!(parser.saw_events());
    }

    #[test]
    fn tool_use_starts_a_new_turn_and_plain_lines_pass_through() {
        let mut parser = ClaudeStreamParser::default();
        let lines = [
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"先看看"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"Read"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"结论"}}}),
        ];
        let input: String = lines.iter().map(|l| l.to_string() + "\n").collect::<String>() + "not json\n";
        let feed = parser.feed(&input);
        assert!(feed.reset);
        assert_eq!(feed.delta, "结论");
        assert!(feed.terminal.contains("[工具] Read"));
        assert!(feed.terminal.ends_with("not json\r\n"));
        assert_eq!(parser.final_text(), "结论");
    }

    #[test]
    fn result_without_deltas_becomes_the_answer() {
        let mut parser = ClaudeStreamParser::default();
        let feed =
            parser.feed(&(json!({"type":"result","subtype":"success","is_error":false,"result":"<think>x</think>答"}).to_string() + "\n"));
        assert_eq!(feed.delta, "答");
        assert_eq!(parser.final_text(), "答");
    }

    #[test]
    fn planning_outcomes_match_the_typescript_rules() {
        let ok = stream("{\"planMarkdown\":\"x\"}");
        assert_eq!(read_planning_result(&ok, Some(0), false, false, false).text.as_deref(), Some("{\"planMarkdown\":\"x\"}"));
        assert_eq!(read_planning_result(&ok, Some(0), false, false, false).model.as_deref(), Some("stub-model"));
        let failed = json!({"type":"result","subtype":"error_during_execution","is_error":true,"result":""}).to_string();
        assert_eq!(
            read_planning_result(&failed, Some(1), false, false, false).error.as_deref(),
            Some("Claude CLI 请求失败，请检查服务连接及可用额度。")
        );
        let auth = json!({"type":"result","subtype":"error","is_error":true,"result":"Invalid API key"}).to_string();
        assert!(read_planning_result(&auth, Some(1), false, false, false).error.unwrap().contains("登录验证失败"));
        assert_eq!(read_planning_result("garbage", Some(0), false, false, false).error.as_deref(), Some("Claude CLI 输出格式异常。"));
        assert_eq!(read_planning_result("", Some(2), false, false, false).error.as_deref(), Some("Claude CLI 异常退出（2）。"));
        assert_eq!(read_planning_result("", None, false, false, false).error.as_deref(), Some("Claude CLI 异常退出（进程中断）。"));
        assert_eq!(
            read_planning_result("", Some(0), false, false, true).error.as_deref(),
            Some("Claude CLI 无法识别模型，请检查默认模型和网关配置。")
        );
        assert_eq!(
            read_planning_result("", Some(0), true, false, false).error.as_deref(),
            Some("规划超时，已丢弃未完成的输出，请重新规划。")
        );
        let empty = json!({"type":"result","subtype":"success","is_error":false,"result":"  "}).to_string();
        assert_eq!(read_planning_result(&empty, Some(0), false, false, false).error.as_deref(), Some("Claude CLI 返回了空方案。"));
    }

    #[test]
    fn only_claude_model_names_are_used_for_planning() {
        assert_eq!(planning_model(Some(" claude-x-1 ")).as_deref(), Some("claude-x-1"));
        assert_eq!(planning_model(Some("claude-x[1m]")).as_deref(), Some("claude-x[1m]"));
        assert_eq!(planning_model(Some("other-model")), None);
        assert_eq!(planning_model(None), None);
    }

    #[test]
    fn partial_plan_markdown_is_unescaped_as_far_as_written() {
        assert_eq!(partial_plan_markdown("{\"planMarkdown\": \"## 方案\\n第\\u4e00步"), "## 方案\n第一步");
        assert_eq!(partial_plan_markdown("{\"planMarkdown\":\"a\\\"b\",\"x\":1}"), "a\"b");
        assert_eq!(partial_plan_markdown("{\"proposedTasks\":[]}"), "");
        assert_eq!(partial_plan_markdown("{\"planMarkdown\":\"end\\"), "end");
    }

    // TS: planning-approval.test.ts — Claude 规划仅加载用户配置，保留工具隔离，拒绝错误和残缺结果
    #[test]
    fn partial_stream_without_result_is_rejected_and_short_model_name_is_allowed() {
        let assistant_only =
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"{\"planMarkdown\":\"ok\"}"}]}}).to_string() + "\n";
        let outcome = read_planning_result(&assistant_only, Some(0), false, false, false);
        assert!(outcome.text.is_none());
        assert!(outcome.error.as_deref().is_some_and(|e| e.contains("未返回完整的成功结果")), "{outcome:?}");
        assert_eq!(planning_model(Some("sonnet")).as_deref(), Some("sonnet"));
    }

    // TS: planning-approval.test.ts — 超时、取消和模型错误不能派发任务
    #[test]
    fn aborted_planning_result_reports_cancellation() {
        let ok = stream("{\"planMarkdown\":\"x\"}");
        let outcome = read_planning_result(&ok, Some(0), false, true, false);
        assert!(outcome.text.is_none());
        assert_eq!(outcome.error.as_deref(), Some("规划已取消。"));
    }

    #[test]
    fn claude_stream_a_long_line_costs_linear_work() {
        const TOTAL: usize = 256 * 1024;
        const CHUNK: usize = 512;
        let piece = "x".repeat(CHUNK);
        let mut parser = ClaudeStreamParser::default();
        for _ in 0..(TOTAL / CHUNK) {
            assert_eq!(parser.feed(&piece), Feed::default());
        }
        let feed = parser.feed("\n");
        let scanned = parser.line_buffer.scanned();
        assert!((TOTAL..=2 * TOTAL + CHUNK).contains(&scanned), "scanned={scanned}");
        assert_eq!(feed.delta, "");
        assert_eq!(feed.terminal.len(), TOTAL + 2);
        assert!(feed.terminal.ends_with("\r\n"));
        assert!(feed.terminal[..TOTAL].bytes().all(|b| b == b'x'));
    }

    #[test]
    fn claude_stream_output_is_invariant_to_chunk_boundaries() {
        let run_chunks = |chunks: &[&str]| {
            let mut parser = ClaudeStreamParser::default();
            let mut terminal = String::new();
            let mut delta = String::new();
            let mut tokens = None;
            for chunk in chunks {
                let f = parser.feed(chunk);
                terminal.push_str(&f.terminal);
                if f.reset {
                    delta.clear();
                }
                delta.push_str(&f.delta);
                if f.tokens.is_some() {
                    tokens = f.tokens;
                }
            }
            let f = parser.flush();
            terminal.push_str(&f.terminal);
            if f.reset {
                delta.clear();
            }
            delta.push_str(&f.delta);
            if f.tokens.is_some() {
                tokens = f.tokens;
            }
            (terminal, delta, tokens, parser.final_text(), parser.saw_events())
        };
        let e1 =
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"中文😀"}}}).to_string();
        let e2 = json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"Read"}}})
            .to_string();
        let e3 =
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"结论"}}}).to_string();
        let e4 =
            json!({"type":"result","subtype":"success","is_error":false,"result":"最终😀","usage":{"input_tokens":7,"output_tokens":3}})
                .to_string();
        let sample1 =
            format!("\x1b]0;窗口标题\x07\x1b[32m{e1}\x1b[0m\r\n\r\n\x1b]2;st-title\x1b\\{e2}\r\n{e3}\n半截\x1b[12!中间\n无换行尾\x1b[3");
        let over_osc = format!("\x1b]0;{}\x07", "x".repeat(4200));
        let sample2 = format!("进度50%\r进度100%\r\n\x1b[31m{e4}\x1b[0m\r\n{over_osc}\n收尾");
        for sample in [&sample1, &sample2] {
            let expected = run_chunks(&[sample.as_str()]);
            crate::orchestrator::text::for_each_cut(sample, |chunks| {
                assert_eq!(run_chunks(chunks), expected, "chunks mismatch (len={})", chunks.len());
            });
        }
    }
}
