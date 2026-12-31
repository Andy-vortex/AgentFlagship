//! `GenericStreamJsonParser` of cli-output-cleaner.ts: the NDJSON (or plain text) of the
//! structured CLIs other than Claude and OpenCode (Antigravity, Grok, Cursor, CodeBuddy, Gemini,
//! Qwen, Kimi, Copilot). The branches are tried in the TypeScript order: Antigravity's native
//! events, Anthropic `stream_event`, Grok's metadata, a top-level `delta`, tool calls, message
//! pieces, the final result.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{Feed, ParsedTokens, crlf, is_js_object, num, opt_str};
use crate::orchestrator::claude_stream::truthy;
use crate::orchestrator::text::{
    StreamLineBuffer, ThinkingFilter, js_trim, re, strip_leading_reasoning_preamble, strip_model_thinking_tags,
};

static LOG_LEVEL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:warning|warn|info|error):\s+"));
static FETCHING_MODELS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^Fetching available models"));

#[derive(Default)]
pub struct GenericStreamParser {
    line_buffer: StreamLineBuffer,
    saw_json_event: bool,
    saw_delta_in_turn: bool,
    assistant_accum: String,
    current_turn_text: String,
    pending_turn_reset: bool,
    result_text: String,
    agg_input: i64,
    agg_output: i64,
    agg_total: i64,
    has_tokens: bool,
    filter: ThinkingFilter,
}

/// `extractTextFromContent`.
fn content_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    let Some(blocks) = content.as_array() else { return String::new() };
    let mut out = String::new();
    for block in blocks {
        if let Some(text) = block.as_str() {
            out.push_str(text);
        } else if is_js_object(block) {
            if block["type"] == "text"
                && let Some(text) = block["text"].as_str()
            {
                out.push_str(text);
            } else if let Some(text) = block["content"].as_str() {
                out.push_str(text);
            }
        }
    }
    out
}

/// `a ?? b ?? …`: the first value that is neither missing nor null.
fn first_present<'a>(values: &[&'a Value]) -> &'a Value {
    values.iter().copied().find(|v| !v.is_null()).unwrap_or(&Value::Null)
}

impl GenericStreamParser {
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

    pub fn saw_events(&self) -> bool {
        self.saw_json_event
    }

    pub fn final_text(&self) -> String {
        let text = [&self.result_text, &self.current_turn_text, &self.assistant_accum].into_iter().find(|t| !t.is_empty());
        strip_leading_reasoning_preamble(js_trim(text.map_or("", |t| t.as_str())))
    }

    pub fn aggregated(&self) -> Option<ParsedTokens> {
        self.has_tokens.then(|| ParsedTokens {
            input: Some(self.agg_input),
            output: Some(self.agg_output),
            total: Some(if self.agg_total > 0 { self.agg_total } else { self.agg_input + self.agg_output }),
        })
    }

    fn record_usage(&mut self, usage: &Value) -> Option<ParsedTokens> {
        // `!rawUsage || typeof rawUsage !== 'object'`; an array passes and counts nothing.
        if !is_js_object(usage) {
            return None;
        }
        let pick = |a: &str, b: &str| if usage[a].is_number() { num(&usage[a]) } else { num(&usage[b]) };
        let input = pick("input_tokens", "prompt_tokens")
            + num(&usage["cache_read_input_tokens"])
            + num(&usage["cache_read_tokens"])
            + num(&usage["cache_creation_input_tokens"]);
        let output = pick("output_tokens", "completion_tokens");
        let total = if usage["total_tokens"].is_number() { num(&usage["total_tokens"]) } else { input + output };
        if input <= 0 && output <= 0 && total <= 0 {
            return None;
        }
        self.has_tokens = true;
        self.agg_input = self.agg_input.max(input);
        self.agg_output = self.agg_output.max(output);
        self.agg_total = self.agg_total.max(total);
        Some(ParsedTokens { input: Some(self.agg_input), output: Some(self.agg_output), total: Some(self.agg_total) })
    }

    /// `appendAssistantChunk`.
    fn append(&mut self, raw: &str) -> Feed {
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

    fn mark_tool_turn(&mut self) {
        if !js_trim(&self.current_turn_text).is_empty() || !js_trim(&self.assistant_accum).is_empty() {
            self.pending_turn_reset = true;
        }
    }

    /// The final answer of a result event: becomes the answer when none streamed.
    fn final_answer(&mut self, text: &str, tokens: Option<ParsedTokens>) -> Option<Feed> {
        if js_trim(&self.assistant_accum).is_empty() && !text.is_empty() {
            let filtered = strip_model_thinking_tags(text);
            if !filtered.is_empty() {
                self.assistant_accum = filtered.clone();
                return Some(Feed { terminal: format!("{}\r\n", crlf(&filtered)), delta: filtered, reset: false, tokens });
            }
        }
        None
    }

    fn event(&mut self, event: &Value) -> Feed {
        self.saw_json_event = true;
        let kind = event["type"].as_str().map(str::to_lowercase).unwrap_or_default();
        let top_event = event["event"].as_str().map(str::to_lowercase).unwrap_or_default();
        let nested = is_js_object(&event["event"]).then_some(&event["event"]);
        let result_obj = (truthy(&event["result"]) && is_js_object(&event["result"])).then_some(&event["result"]);
        let usage = first_present(&[
            &event["usage"],
            &event["step_update"]["usage"],
            result_obj.map_or(&Value::Null, |r| &r["usage"]),
            &event["message"]["usage"],
            nested.map_or(&Value::Null, |n| &n["usage"]),
            nested.map_or(&Value::Null, |n| &n["message"]["usage"]),
        ]);
        let tokens = self.record_usage(usage);
        let with = |mut feed: Feed| {
            feed.tokens = tokens;
            feed
        };
        let plain = |terminal: &str| Feed { terminal: terminal.to_string(), tokens, ..Feed::default() };

        // 0. Antigravity's native events.
        if top_event == "init" {
            return Feed::default();
        }
        if top_event == "step_update" && truthy(&event["step_update"]) {
            let su = &event["step_update"];
            let step_type = su["step_type"].as_str().map(str::to_lowercase).unwrap_or_default();
            if let Some(thinking) = su["thinking_delta"].as_str().filter(|t| !t.is_empty()) {
                return plain(&format!("\x1b[90m{}\x1b[0m", crlf(thinking)));
            }
            if let Some(text) = su["text_delta"].as_str().filter(|t| !t.is_empty()) {
                self.saw_delta_in_turn = true;
                return with(self.append(text));
            }
            if (step_type.contains("tool") || step_type.contains("command"))
                && su["state"] == "ACTIVE"
                && let Some(name) = su["tool_name"].as_str().filter(|t| !t.is_empty())
            {
                self.mark_tool_turn();
                return plain(&format!("\r\n\x1b[90m[工具] {name}\x1b[0m\r\n"));
            }
            return plain("");
        }
        if top_event == "result"
            && let Some(result) = result_obj
        {
            self.saw_delta_in_turn = false;
            let response = result["response"].as_str().map(js_trim).unwrap_or_default().to_string();
            if !response.is_empty() {
                self.result_text = response.clone();
            }
            if let Some(feed) = self.final_answer(&response, tokens) {
                return feed;
            }
            return plain(if js_trim(&self.assistant_accum).is_empty() { "" } else { "\r\n" });
        }

        // 1. Anthropic `stream_event`.
        if kind == "stream_event"
            && let Some(se) = nested
        {
            let delta = &se["delta"];
            if se["type"].as_str().map(str::to_lowercase).as_deref() == Some("content_block_delta") && truthy(delta) {
                if delta["type"] == "text_delta"
                    && let Some(text) = delta["text"].as_str()
                {
                    self.saw_delta_in_turn = true;
                    return with(self.append(text));
                }
                if delta["type"] == "thinking_delta"
                    && let Some(thinking) = delta["thinking"].as_str()
                {
                    return plain(&format!("\x1b[90m{}\x1b[0m", crlf(thinking)));
                }
            }
            return plain("");
        }

        // 1b. Grok's metadata, reasoning and usage events.
        if kind == "available_commands" {
            return Feed::default();
        }
        if kind == "thought"
            && let Some(data) = event["data"].as_str()
        {
            return plain(&if data.is_empty() { String::new() } else { format!("\x1b[90m{}\x1b[0m", crlf(data)) });
        }
        if kind == "usage" || kind == "end" {
            return plain(if kind == "end" && self.saw_delta_in_turn { "\r\n" } else { "" });
        }

        // 2. A top-level delta.
        let delta = &event["delta"];
        let delta_text = match delta {
            Value::String(text) => text.clone(),
            _ if truthy(delta) && is_js_object(delta) => {
                opt_str(&delta["text"]).or(opt_str(&delta["content"])).unwrap_or_default().to_string()
            }
            _ => String::new(),
        };
        if !delta_text.is_empty() {
            self.saw_delta_in_turn = true;
            return with(self.append(&delta_text));
        }

        // 3. A tool call.
        if kind == "tool_use" || kind == "tool_call" {
            self.mark_tool_turn();
            let name = opt_str(&event["name"]).or(opt_str(&event["tool"])).unwrap_or("tool");
            return plain(&format!("\r\n\x1b[90m[工具] {name}\x1b[0m\r\n"));
        }

        // 4. Whole or partial message pieces.
        if ["text", "message", "assistant", "content"].contains(&kind.as_str()) {
            if kind == "message" && event["message"]["role"] == "user" {
                return Feed::default();
            }
            if kind == "text"
                && let Some(data) = event["data"].as_str().filter(|d| !d.is_empty())
            {
                self.saw_delta_in_turn = true;
                return with(self.append(data));
            }
            let mut body = event["text"].as_str().unwrap_or_default().to_string();
            if body.is_empty() {
                body = content_text(first_present(&[&event["content"], &event["message"]["content"]]));
            }
            if self.saw_delta_in_turn {
                self.saw_delta_in_turn = false;
                return plain("\r\n");
            }
            if !body.is_empty() {
                let prefix = if !self.current_turn_text.is_empty() && !self.pending_turn_reset { "\n\n" } else { "" };
                let mut appended = self.append(&format!("{prefix}{body}"));
                appended.terminal.push_str("\r\n");
                return with(appended);
            }
            return plain("");
        }

        // 5. The final result.
        if kind == "result" || kind == "done" || kind == "final" {
            self.saw_delta_in_turn = false;
            let mut text = event["result"].as_str().unwrap_or_default().to_string();
            if text.is_empty() {
                text = event["text"].as_str().unwrap_or_default().to_string();
            }
            if text.is_empty() {
                text = content_text(&event["content"]);
            }
            let text = js_trim(&text).to_string();
            if !text.is_empty() {
                self.result_text = text.clone();
            }
            if let Some(feed) = self.final_answer(&text, tokens) {
                return feed;
            }
            if truthy(&event["is_error"]) && !text.is_empty() {
                return plain(&format!("\x1b[31m{text}\x1b[0m\r\n"));
            }
            return plain("");
        }
        plain("")
    }

    fn process_line(&mut self, raw: &str) -> Feed {
        let trimmed = js_trim(raw);
        if trimmed.is_empty() {
            return Feed { terminal: if self.saw_json_event { String::new() } else { "\r\n".into() }, ..Feed::default() };
        }
        if trimmed.starts_with('{')
            && trimmed.ends_with('}')
            && let Ok(event) = serde_json::from_str::<Value>(trimmed)
        {
            return self.event(&event);
        }
        if self.saw_json_event
            || ["[AgentOffice]", "[AgentFlagship]", "[思考调度]", "[成本路由]", "$ "].iter().any(|p| trimmed.starts_with(p))
            || LOG_LEVEL.is_match(trimmed)
            || FETCHING_MODELS.is_match(trimmed)
        {
            return Feed { terminal: format!("{raw}\r\n"), ..Feed::default() };
        }
        let appended = self.append(&format!("{raw}\n"));
        Feed { terminal: format!("{raw}\r\n"), ..appended }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(events: &[Value]) -> String {
        events.iter().map(|e| e.to_string() + "\n").collect()
    }

    fn run(events: &[Value]) -> (GenericStreamParser, Feed) {
        let mut parser = GenericStreamParser::default();
        let feed = parser.feed(&lines(events));
        (parser, feed)
    }

    #[test]
    fn grok_text_pieces_usage_and_end() {
        let (parser, feed) = run(&[
            json!({"type":"available_commands","data":[]}),
            json!({"type":"thought","data":"想一想"}),
            json!({"type":"text","data":"你好，"}),
            json!({"type":"text","data":"世界"}),
            json!({"type":"usage","usage":{"input_tokens":30,"output_tokens":9,"total_tokens":39}}),
            json!({"type":"end"}),
        ]);
        assert_eq!(feed.delta, "你好，世界");
        assert_eq!(feed.terminal, "\x1b[90m想一想\x1b[0m你好，世界\r\n");
        assert_eq!(feed.tokens, Some(ParsedTokens { input: Some(30), output: Some(9), total: Some(39) }));
        assert_eq!(parser.final_text(), "你好，世界");
        assert_eq!(parser.aggregated(), feed.tokens);
    }

    #[test]
    fn antigravity_native_events() {
        let (parser, feed) = run(&[
            json!({"event":"init","session":"x"}),
            json!({"event":"step_update","step_update":{"thinking_delta":"思考"}}),
            json!({"event":"step_update","step_update":{"text_delta":"先读文件"}}),
            json!({"event":"step_update","step_update":{"step_type":"TOOL_CALL","state":"ACTIVE","tool_name":"read"}}),
            json!({"event":"step_update","step_update":{"step_type":"TOOL_CALL","state":"DONE","tool_name":"read"}}),
            json!({"event":"step_update","step_update":{"text_delta":"结论"},"usage":{"prompt_tokens":7,"completion_tokens":2}}),
            json!({"event":"result","result":{"response":" 结论 ","usage":{"input_tokens":8}}}),
        ]);
        assert!(feed.reset);
        assert_eq!(feed.delta, "结论");
        assert!(feed.terminal.contains("[工具] read"));
        assert!(feed.terminal.ends_with("结论\r\n"));
        assert_eq!(parser.final_text(), "结论");
        assert_eq!(parser.aggregated(), Some(ParsedTokens { input: Some(8), output: Some(2), total: Some(9) }));
    }

    #[test]
    fn a_result_object_without_streamed_text_becomes_the_answer() {
        let (parser, feed) = run(&[json!({"event":"result","result":{"response":"<think>x</think>只有结果"}})]);
        assert_eq!(feed.delta, "只有结果");
        assert_eq!(feed.terminal, "只有结果\r\n");
        assert_eq!(parser.final_text(), "只有结果");
    }

    #[test]
    fn anthropic_stream_events() {
        let (parser, feed) = run(&[
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"想"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"答"}}}),
            json!({"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":3}}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"答"}]}}),
        ]);
        assert_eq!(feed.delta, "答");
        assert_eq!(feed.terminal, "\x1b[90m想\x1b[0m答\r\n");
        assert_eq!(feed.tokens, Some(ParsedTokens { input: Some(0), output: Some(3), total: Some(3) }));
        assert_eq!(parser.final_text(), "答");
    }

    #[test]
    fn top_level_deltas_tool_calls_and_messages() {
        let (parser, feed) = run(&[
            json!({"type":"x","delta":"甲"}),
            json!({"type":"x","delta":{"text":"乙"}}),
            json!({"type":"x","delta":{"content":"丙"}}),
            json!({"type":"message","text":"已流过"}),
            json!({"type":"tool_call","tool":"edit"}),
            json!({"type":"message","message":{"role":"user","content":"提示"}}),
            json!({"type":"assistant","message":{"content":[{"type":"text","text":"新"},"轮",{"content":"答"},{"type":"image"}]}}),
            json!({"type":"content","content":"补充"}),
        ]);
        assert!(feed.reset);
        assert_eq!(feed.delta, "新轮答\n\n补充");
        assert!(feed.terminal.contains("\r\n\x1b[90m[工具] edit\x1b[0m\r\n"));
        assert!(!feed.terminal.contains("提示"));
        assert_eq!(parser.final_text(), "新轮答\n\n补充");
    }

    #[test]
    fn result_events_and_errors() {
        let (parser, feed) = run(&[json!({"type":"done","content":[{"type":"text","text":" 最终 "}]})]);
        assert_eq!(feed.delta, "最终");
        assert_eq!(parser.final_text(), "最终");
        let (parser, feed) = run(&[json!({"type":"text","data":"流式"}), json!({"type":"result","result":"汇总","is_error":true})]);
        assert_eq!(feed.terminal, "流式\x1b[31m汇总\x1b[0m\r\n");
        // The result text wins over the streamed text.
        assert_eq!(parser.final_text(), "汇总");
        let (_, feed) = run(&[json!({"type":"final","text":""}), json!({"type":"other"}), json!({"noType":1})]);
        assert_eq!(feed, Feed::default());
    }

    #[test]
    fn plain_text_before_any_event_is_the_answer() {
        let mut parser = GenericStreamParser::default();
        let feed = parser
            .feed("[AgentOffice] 启动\n$ gemini -p\nWarning: slow\nFetching available models...\n第一行\n\n第二行<think>不显示</think>\n");
        assert_eq!(feed.delta, "第一行\n第二行\n");
        assert_eq!(
            feed.terminal,
            "[AgentOffice] 启动\r\n$ gemini -p\r\nWarning: slow\r\nFetching available models...\r\n第一行\r\n\r\n第二行<think>不显示</think>\r\n"
        );
        parser.feed("{\"type\":\"x\"}\n后来的行\n\n");
        assert_eq!(parser.final_text(), "第一行\n第二行");
        // `{…}` that is not JSON is a plain line.
        let mut parser = GenericStreamParser::default();
        assert_eq!(parser.feed("{not json}\n").delta, "{not json}\n");
        let mut parser = GenericStreamParser::default();
        parser.feed("尾巴没有换行");
        let tail = parser.flush();
        assert_eq!(tail.delta, "尾巴没有换行\n");
        assert_eq!(parser.final_text(), "尾巴没有换行");
    }

    #[test]
    fn usage_takes_the_first_present_source() {
        let (parser, feed) = run(&[json!({"type":"usage","usage":null,"message":{"usage":{"output_tokens":5}}})]);
        assert_eq!(feed.tokens, Some(ParsedTokens { input: Some(0), output: Some(5), total: Some(5) }));
        assert!(parser.aggregated().is_some());
        let (parser, feed) = run(&[json!({"type":"usage","usage":5,"message":{"usage":{"output_tokens":5}}})]);
        assert_eq!(feed.tokens, None);
        assert!(parser.aggregated().is_none());
        let (_, feed) =
            run(&[json!({"type":"usage","usage":{"input_tokens":2,"prompt_tokens":9,"cache_read_tokens":1,"completion_tokens":4}})]);
        assert_eq!(feed.tokens, Some(ParsedTokens { input: Some(3), output: Some(4), total: Some(7) }));
    }

    #[test]
    fn generic_stream_a_long_line_costs_linear_work() {
        const TOTAL: usize = 256 * 1024;
        const CHUNK: usize = 512;
        let piece = "x".repeat(CHUNK);
        let mut parser = GenericStreamParser::default();
        for _ in 0..(TOTAL / CHUNK) {
            assert_eq!(parser.feed(&piece), Feed::default());
        }
        let feed = parser.feed("\n");
        let scanned = parser.line_buffer.scanned();
        assert!((TOTAL..=2 * TOTAL + CHUNK).contains(&scanned), "scanned={scanned}");
        assert_eq!(feed.terminal.len(), TOTAL + 2);
        assert!(feed.terminal.ends_with("\r\n"));
        assert!(feed.terminal[..TOTAL].bytes().all(|b| b == b'x'));
        assert_eq!(feed.delta.len(), TOTAL + 1);
        assert!(feed.delta.ends_with('\n'));
        assert!(feed.delta[..TOTAL].bytes().all(|b| b == b'x'));
    }

    #[test]
    fn generic_stream_output_is_invariant_to_chunk_boundaries() {
        let run_chunks = |chunks: &[&str]| {
            let mut parser = GenericStreamParser::default();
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
            (terminal, delta, tokens, parser.aggregated(), parser.final_text(), parser.saw_events())
        };
        let e1 = json!({"type":"thought","data":"想"}).to_string();
        let e2 = json!({"type":"text","data":"中文😀"}).to_string();
        let e3 = json!({"type":"tool_use","name":"bash"}).to_string();
        let e4 = json!({"type":"text","data":"结论"}).to_string();
        let e5 = json!({"type":"usage","usage":{"input_tokens":10,"output_tokens":4,"total_tokens":14}}).to_string();
        let sample1 = format!(
            "\x1b]0;grok\x07\x1b[32m{e1}\x1b[0m\r\n{e2}\r\n\x1b]2;st\x1b\\{e3}\r\n\r\n{e4}\n{e5}\n半截\x1b[12!中间\n无换行尾\x1b[3"
        );
        let over_osc = format!("\x1b]0;{}\x07", "g".repeat(4200));
        let sample2 = format!("进度1\r进度2\r\n\r\n\x1b[33m纯文本😀\x1b[0m\r\n{over_osc}\n尾巴");
        for sample in [&sample1, &sample2] {
            let expected = run_chunks(&[sample.as_str()]);
            crate::orchestrator::text::for_each_cut(sample, |chunks| {
                assert_eq!(run_chunks(chunks), expected, "chunks mismatch (len={})", chunks.len());
            });
        }
    }
}
