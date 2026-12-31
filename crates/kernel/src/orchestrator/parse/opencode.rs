//! `OpenCodeJsonStreamParser` and `parseOpenCodeJsonOutput` of cli-output-cleaner.ts: OpenCode's
//! `run --format json` NDJSON. Tool calls and reasoning stay in the terminal; the text of the last
//! finished step is the answer.

use serde_json::Value;

use super::{Feed, ParsedTokens, crlf, opt_num, opt_str};
use crate::orchestrator::text::{StreamLineBuffer, ThinkingFilter, js_trim, strip_model_thinking_tags};

#[derive(Default)]
pub struct OpenCodeParser {
    line_buffer: StreamLineBuffer,
    current_step_texts: Vec<String>,
    last_step_raw_text: String,
    latest_non_empty_text: String,
    final_step_text: String,
    saw_json_event: bool,
    agg_input: i64,
    agg_output: i64,
    agg_total: i64,
    has_tokens: bool,
    filter: ThinkingFilter,
}

impl OpenCodeParser {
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
            out.delta.push_str(&res.delta);
            if res.tokens.is_some() {
                out.tokens = res.tokens;
            }
        }
        let flushed = self.filter.flush();
        out.delta.push_str(&flushed);
        out
    }

    fn process_lines(&mut self, lines: Vec<String>) -> Feed {
        let mut out = Feed::default();
        for line in lines {
            let res = self.process_line(&line);
            out.terminal.push_str(&res.terminal);
            out.delta.push_str(&res.delta);
            if res.tokens.is_some() {
                out.tokens = res.tokens;
            }
        }
        out
    }

    pub fn saw_events(&self) -> bool {
        self.saw_json_event
    }

    pub fn final_text(&self) -> String {
        let text = if self.final_step_text.is_empty() { &self.latest_non_empty_text } else { &self.final_step_text };
        strip_model_thinking_tags(js_trim(text))
    }

    pub fn aggregated(&self) -> Option<ParsedTokens> {
        self.has_tokens.then(|| ParsedTokens {
            input: Some(self.agg_input),
            output: Some(self.agg_output),
            total: Some(if self.agg_total > 0 { self.agg_total } else { self.agg_input + self.agg_output }),
        })
    }

    fn text(&mut self, event: &Value) -> Feed {
        let part = &event["part"];
        let explicit = opt_str(&part["delta"]).or(opt_str(&event["delta"]));
        let full = [&part["text"], &event["text"], &part["content"], &event["content"]].into_iter().find_map(opt_str).unwrap_or_default();
        let mut raw_delta = String::new();
        if let Some(delta) = explicit {
            raw_delta = delta.to_string();
            self.last_step_raw_text.push_str(delta);
            let clean = strip_model_thinking_tags(&self.last_step_raw_text);
            if !clean.is_empty() {
                self.current_step_texts = vec![clean.clone()];
                self.latest_non_empty_text = clean;
            }
        } else if !full.is_empty() {
            let continues = !self.last_step_raw_text.is_empty() && full.starts_with(&self.last_step_raw_text);
            raw_delta = if continues {
                full[self.last_step_raw_text.len()..].to_string()
            } else if !self.current_step_texts.is_empty() {
                format!("\n\n{full}")
            } else {
                full.to_string()
            };
            self.last_step_raw_text = full.to_string();
            let clean = strip_model_thinking_tags(full);
            if !clean.is_empty() {
                // A text that continues the last one replaces it. The TypeScript parser appends it
                // as another paragraph, so a growing text ends up in the answer once per update
                // while its deltas show it once; that defect is not copied.
                match self.current_step_texts.last_mut() {
                    Some(last) if continues => *last = clean,
                    _ => self.current_step_texts.push(clean),
                }
                self.latest_non_empty_text = js_trim(&self.current_step_texts.join("\n\n")).to_string();
            }
        }
        if raw_delta.is_empty() {
            return Feed::default();
        }
        let delta = self.filter.feed(&raw_delta);
        let terminal = if explicit.is_some() { crlf(&raw_delta) } else { format!("{}\r\n", crlf(&raw_delta)) };
        Feed { terminal, delta, ..Feed::default() }
    }

    fn step_finish(&mut self, event: &Value) -> Feed {
        if !self.current_step_texts.is_empty() {
            self.final_step_text = js_trim(&self.current_step_texts.join("\n\n")).to_string();
            self.latest_non_empty_text = self.final_step_text.clone();
        }
        let t = &event["part"]["tokens"];
        let (input, output, total) = (opt_num(&t["input"]), opt_num(&t["output"]), opt_num(&t["total"]));
        if input.is_none() && output.is_none() && total.is_none() {
            return Feed::default();
        }
        self.has_tokens = true;
        self.agg_input += input.unwrap_or(0);
        self.agg_output += output.unwrap_or(0);
        self.agg_total += total.unwrap_or(input.unwrap_or(0) + output.unwrap_or(0));
        Feed { tokens: Some(ParsedTokens { input, output, total }), ..Feed::default() }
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
            let part = &event["part"];
            return match kind.to_lowercase().as_str() {
                "step_start" | "step-start" => {
                    self.current_step_texts.clear();
                    self.last_step_raw_text.clear();
                    Feed::default()
                }
                "text" => self.text(&event),
                "tool_use" | "tool" | "tool-use" => {
                    let name = opt_str(&part["tool"]).or(opt_str(&part["name"])).unwrap_or("tool");
                    let title = opt_str(&part["state"]["title"]).map(js_trim).filter(|t| !t.is_empty()).map(|t| format!(" · {t}"));
                    Feed { terminal: format!("\x1b[90m[工具] {name}{}\x1b[0m\r\n", title.unwrap_or_default()), ..Feed::default() }
                }
                "reasoning" | "thinking" => {
                    let thought =
                        [&part["delta"], &event["delta"], &part["text"], &event["text"]].into_iter().find_map(opt_str).unwrap_or_default();
                    if js_trim(thought).is_empty() {
                        return Feed::default();
                    }
                    Feed { terminal: format!("\x1b[90m{}\x1b[0m\r\n", crlf(thought)), ..Feed::default() }
                }
                "step_finish" | "step-finish" => self.step_finish(&event),
                "error" => {
                    let text = opt_str(&part["text"]).or(opt_str(&event["text"])).unwrap_or(trimmed);
                    Feed { terminal: format!("\x1b[31m{text}\x1b[0m\r\n"), ..Feed::default() }
                }
                _ => Feed::default(),
            };
        }
        Feed { terminal: format!("{raw}\r\n"), ..Feed::default() }
    }
}

/// `parseOpenCodeJsonOutput`: the answer of a whole OpenCode log, if it has events and text.
pub fn parse_output(raw: &str) -> Option<String> {
    let mut parser = OpenCodeParser::default();
    parser.feed(raw);
    parser.flush();
    if !parser.saw_events() {
        return None;
    }
    let text = parser.final_text();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(events: &[Value]) -> String {
        events.iter().map(|e| e.to_string() + "\n").collect()
    }

    #[test]
    fn full_text_events_give_the_last_finished_step() {
        let log = lines(&[
            json!({"type":"step_start","part":{"type":"step-start"}}),
            json!({"type":"text","part":{"type":"text","text":"第一步说明"}}),
            json!({"type":"tool_use","part":{"tool":"bash","state":{"title":" ls src "}}}),
            json!({"type":"step_finish","part":{"tokens":{"input":10,"output":2}}}),
            json!({"type":"step_start"}),
            json!({"type":"text","part":{"text":"最终回答"}}),
            json!({"type":"step_finish","part":{"tokens":{"input":5,"output":3,"total":9}}}),
        ]);
        let mut parser = OpenCodeParser::default();
        let feed = parser.feed(&log);
        assert_eq!(feed.delta, "第一步说明最终回答");
        assert!(feed.terminal.contains("[工具] bash · ls src"));
        assert_eq!(feed.tokens, Some(ParsedTokens { input: Some(5), output: Some(3), total: Some(9) }));
        assert_eq!(parser.final_text(), "最终回答");
        assert_eq!(parser.aggregated(), Some(ParsedTokens { input: Some(15), output: Some(5), total: Some(21) }));
        assert_eq!(parse_output(&log).as_deref(), Some("最终回答"));
    }

    #[test]
    fn growing_full_text_adds_only_the_new_part() {
        let mut parser = OpenCodeParser::default();
        let a = parser.feed(&lines(&[json!({"type":"text","text":"你好"}), json!({"type":"text","text":"你好，世界"})]));
        assert_eq!(a.delta, "你好，世界");
        assert_eq!(a.terminal, "你好\r\n，世界\r\n");
        // A text that does not continue the last one starts a new paragraph.
        let b = parser.feed(&lines(&[json!({"type":"text","content":"另起"})]));
        assert_eq!(b.delta, "\n\n另起");
        assert_eq!(parser.final_text(), "你好，世界\n\n另起");
    }

    #[test]
    fn explicit_deltas_accumulate_and_the_think_block_is_dropped() {
        let mut parser = OpenCodeParser::default();
        let feed = parser.feed(&lines(&[
            json!({"type":"text","part":{"delta":"<think>想"}}),
            json!({"type":"text","delta":"一想</think>答"}),
            json!({"type":"text","part":{"delta":"案"}}),
        ]));
        assert_eq!(feed.delta, "答案");
        assert_eq!(feed.terminal, "<think>想一想</think>答案");
        assert_eq!(parser.final_text(), "答案");
        // No step_finish: the latest text is the answer and no tokens were seen.
        assert_eq!(parser.aggregated(), None);
    }

    #[test]
    fn reasoning_error_unknown_and_plain_lines() {
        let mut parser = OpenCodeParser::default();
        let feed = parser.feed(&lines(&[
            json!({"type":"reasoning","part":{"text":"先\n想"}}),
            json!({"type":"thinking","text":"  "}),
            json!({"type":"error","part":{"text":"出错"}}),
            json!({"type":"error","code":1}),
            json!({"type":"session.updated"}),
            json!({"notype":true}),
        ]));
        let raw_error = json!({"type":"error","code":1}).to_string();
        let no_type = json!({"notype":true}).to_string();
        assert_eq!(feed.terminal, format!("\x1b[90m先\r\n想\x1b[0m\r\n\x1b[31m出错\x1b[0m\r\n\x1b[31m{raw_error}\x1b[0m\r\n{no_type}\r\n"));
        let plain = parser.feed("not json\n\n{broken}\n");
        assert_eq!(plain.terminal, "not json\r\n{broken}\r\n");
        assert_eq!(plain.delta, "");
        assert_eq!(parser.final_text(), "");
    }

    #[test]
    fn partial_lines_wait_for_the_flush_and_tokens_need_a_number() {
        let mut parser = OpenCodeParser::default();
        let head = parser.feed("{\"type\":\"text\",\"part\":{\"text\":\"半");
        assert_eq!(head, Feed::default());
        let tail = parser.flush();
        assert_eq!(tail.delta, "");
        let mut parser = OpenCodeParser::default();
        parser.feed("{\"type\":\"text\",\"part\":{\"text\":\"半行\"}}");
        assert_eq!(parser.flush().delta, "半行");
        let mut parser = OpenCodeParser::default();
        let feed = parser.feed(&lines(&[
            json!({"type":"step_finish","part":{"tokens":{"input":"5"}}}),
            json!({"type":"step-finish","part":{"tokens":{"output":4}}}),
        ]));
        assert_eq!(feed.tokens, Some(ParsedTokens { input: None, output: Some(4), total: None }));
        assert_eq!(parser.aggregated(), Some(ParsedTokens { input: Some(0), output: Some(4), total: Some(4) }));
        assert_eq!(parse_output("no events"), None);
        assert_eq!(parse_output(&lines(&[json!({"type":"step_start"})])), None);
    }

    #[test]
    fn opencode_a_long_line_costs_linear_work() {
        const TOTAL: usize = 256 * 1024;
        const CHUNK: usize = 512;
        let piece = "x".repeat(CHUNK);
        let mut parser = OpenCodeParser::default();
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
    fn opencode_output_is_invariant_to_chunk_boundaries() {
        let run_chunks = |chunks: &[&str]| {
            let mut parser = OpenCodeParser::default();
            let mut terminal = String::new();
            let mut delta = String::new();
            let mut tokens = None;
            for chunk in chunks {
                let f = parser.feed(chunk);
                terminal.push_str(&f.terminal);
                delta.push_str(&f.delta);
                if f.tokens.is_some() {
                    tokens = f.tokens;
                }
            }
            let f = parser.flush();
            terminal.push_str(&f.terminal);
            delta.push_str(&f.delta);
            if f.tokens.is_some() {
                tokens = f.tokens;
            }
            (terminal, delta, tokens, parser.aggregated(), parser.final_text(), parser.saw_events())
        };
        let e1 = json!({"type":"step_start"}).to_string();
        let e2 = json!({"type":"text","part":{"text":"中文😀"}}).to_string();
        let e3 = json!({"type":"tool_use","part":{"tool":"bash","state":{"title":"ls"}}}).to_string();
        let e4 = json!({"type":"step_finish","part":{"tokens":{"input":5,"output":2,"total":7}}}).to_string();
        let sample1 =
            format!("\x1b]0;oc\x07\x1b[32m{e1}\x1b[0m\r\n{e2}\r\n\x1b]2;st\x1b\\{e3}\r\n\r\n{e4}\n半截\x1b[12!中间\n无换行尾\x1b[3");
        let over_osc = format!("\x1b]0;{}\x07", "o".repeat(4200));
        let e5 = json!({"type":"text","part":{"delta":"<think>想</think>答"}}).to_string();
        let sample2 = format!("进度1\r进度2\r\n{over_osc}\r\n\x1b[35m{e5}\x1b[0m");
        for sample in [&sample1, &sample2] {
            let expected = run_chunks(&[sample.as_str()]);
            crate::orchestrator::text::for_each_cut(sample, |chunks| {
                assert_eq!(run_chunks(chunks), expected, "chunks mismatch (len={})", chunks.len());
            });
        }
    }
}
