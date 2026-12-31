//! `CodexLiveStreamParser` of cli-output-cleaner.ts: Codex prints plain text in sections (header,
//! `user`, `thinking`, `exec`, `codex`, `tokens used`). The terminal shows the raw output; the text
//! of the last `codex` section is the answer.

use super::Feed;
use crate::orchestrator::text::{StreamLineBuffer, ThinkingFilter, js_trim, js_trim_end, strip_model_thinking_tags};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Section {
    #[default]
    Init,
    User,
    Thinking,
    Exec,
    Codex,
    Tokens,
}

#[derive(Default)]
pub struct CodexLiveParser {
    line_buffer: StreamLineBuffer,
    section: Section,
    started_answer: bool,
    assistant_accum: String,
    filter: ThinkingFilter,
}

impl CodexLiveParser {
    pub fn feed(&mut self, raw: &str) -> Feed {
        let lines = self.line_buffer.push(raw);
        let delta: String = lines.iter().map(|line| self.process_line(line)).collect();
        Feed { terminal: raw.to_string(), delta, ..Feed::default() }
    }

    pub fn flush(&mut self) -> Feed {
        let (lines, tail) = self.line_buffer.finish();
        let mut line_delta: String = lines.iter().map(|line| self.process_line(line)).collect();
        if !tail.is_empty() {
            line_delta.push_str(&self.process_line(&tail));
        }
        let flushed = self.filter.flush();
        self.assistant_accum.push_str(&flushed);
        Feed { delta: format!("{line_delta}{flushed}"), ..Feed::default() }
    }

    pub fn final_text(&self) -> String {
        strip_model_thinking_tags(js_trim(&self.assistant_accum))
    }

    fn process_line(&mut self, raw: &str) -> String {
        let trimmed = js_trim(raw);
        let lower = trimmed.to_lowercase();
        if lower == "user" || lower.starts_with("user [推理模式:") {
            self.section = Section::User;
            return String::new();
        }
        if lower == "thinking" {
            self.section = Section::Thinking;
            return String::new();
        }
        if lower == "exec" {
            self.section = Section::Exec;
            return String::new();
        }
        if lower == "codex" {
            self.section = Section::Codex;
            self.assistant_accum.clear();
            self.started_answer = false;
            return String::new();
        }
        if lower == "tokens used"
            || trimmed.starts_with("[进程退出 code=")
            || trimmed.starts_with("[超时保护]")
            || trimmed.starts_with("[AgentOffice 执行完成]")
        {
            self.section = Section::Tokens;
            return String::new();
        }
        if self.section != Section::Codex {
            return String::new();
        }
        let line = js_trim_end(raw);
        if !self.started_answer && js_trim(line).is_empty() {
            return String::new();
        }
        let piece = format!("{}{line}", if self.started_answer { "\n" } else { "" });
        self.started_answer = true;
        let filtered = self.filter.feed(&piece);
        self.assistant_accum.push_str(&filtered);
        filtered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_codex_section_is_the_answer() {
        let mut parser = CodexLiveParser::default();
        let raw = "OpenAI Codex v0.1\r\n--------\r\nmodel: x\r\nuser\r\n写文件\r\n\r\nthinking\r\n先看看\r\nexec\r\nls\r\ncodex\r\n中间说明\r\ncodex\r\n\r\n最终\r\n\r\n回答  \r\ntokens used\r\n1,234\r\n";
        let feed = parser.feed(raw);
        assert_eq!(feed.terminal, raw, "the terminal gets the raw output");
        assert_eq!(feed.delta, "中间说明最终\n\n回答");
        assert_eq!(parser.final_text(), "最终\n\n回答");
    }

    #[test]
    fn exit_lines_end_the_answer_and_think_blocks_are_dropped() {
        let mut parser = CodexLiveParser::default();
        let delta = parser.feed("user [推理模式: 深度]\ncodex\n答<think>想\n").delta;
        assert_eq!(delta, "答");
        let delta = parser.feed("还在想</think>案\n[进程退出 code=0]\n不是回答\n").delta;
        assert_eq!(delta, "案");
        assert_eq!(parser.final_text(), "答案");
    }

    #[test]
    fn the_last_line_without_a_newline_comes_with_the_flush() {
        let mut parser = CodexLiveParser::default();
        assert_eq!(parser.feed("codex\n第一行\n第二").delta, "第一行");
        let tail = parser.flush();
        assert_eq!(tail.delta, "\n第二");
        assert_eq!(tail.terminal, "");
        assert_eq!(parser.final_text(), "第一行\n第二");
        let mut quiet = CodexLiveParser::default();
        assert_eq!(quiet.feed("没有分段的输出\n").delta, "");
        assert_eq!(quiet.flush(), Feed::default());
        assert_eq!(quiet.final_text(), "");
        let mut timeout = CodexLiveParser::default();
        timeout.feed("codex\n部分\n[超时保护] 停\n[AgentOffice 执行完成]\n");
        assert_eq!(timeout.final_text(), "部分");
    }

    #[test]
    fn codex_live_a_long_line_costs_linear_work() {
        const TOTAL: usize = 256 * 1024;
        const CHUNK: usize = 512;
        let piece = "x".repeat(CHUNK);
        let mut parser = CodexLiveParser::default();
        for _ in 0..(TOTAL / CHUNK) {
            let feed = parser.feed(&piece);
            assert_eq!(feed.delta, "");
            assert_eq!(feed.terminal.len(), CHUNK);
        }
        let feed = parser.feed("\n");
        let scanned = parser.line_buffer.scanned();
        assert!((TOTAL..=2 * TOTAL + CHUNK).contains(&scanned), "scanned={scanned}");
        assert_eq!(feed.delta, "");
        assert_eq!(feed.terminal, "\n");
    }

    #[test]
    fn codex_live_output_is_invariant_to_chunk_boundaries() {
        let run_chunks = |chunks: &[&str]| {
            let mut parser = CodexLiveParser::default();
            let mut terminal = String::new();
            let mut delta = String::new();
            for chunk in chunks {
                let f = parser.feed(chunk);
                terminal.push_str(&f.terminal);
                delta.push_str(&f.delta);
            }
            let f = parser.flush();
            terminal.push_str(&f.terminal);
            delta.push_str(&f.delta);
            (terminal, delta, parser.final_text())
        };
        let sample1 = "\x1b]0;codex\x07\x1b[36muser\x1b[0m\r\n任务\r\n\x1b]2;st\x1b\\\x1b[32mcodex\x1b[0m\r\n\r\n中文😀<think>想</think>答\r进度\n半截\x1b[12!中间\n尾巴\x1b[3";
        let over_osc = format!("\x1b]0;{}\x07", "z".repeat(4200));
        let sample2 = format!("codex\r\n旧答\r\n\x1b[1mcodex\x1b[0m\r\n新答\r\n{over_osc}\r\n[进程退出 code=0]\r\n");
        for sample in [sample1, sample2.as_str()] {
            let expected = run_chunks(&[sample]);
            crate::orchestrator::text::for_each_cut(sample, |chunks| {
                assert_eq!(run_chunks(chunks), expected, "chunks mismatch (len={})", chunks.len());
            });
        }
    }
}
