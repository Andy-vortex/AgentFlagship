//! Live parsing of worker output (the stream parsers of `executeCliWorker`, ops-workers.ts).
//!
//! Each attempt of a worker thread gets the parser its CLI calls for (`parse::Stream`):
//! - a structured CLI (Claude, OpenCode, the stream-json CLIs): the terminal shows the parser's
//!   terminal text instead of the raw output (`PTY_DATA` only; the thread log keeps the raw
//!   output, parity `differs`), its token figures go to the usage meter, and its final text is
//!   the attempt's answer;
//! - Codex: the raw output is shown, the last `codex` section is the answer;
//! - any other CLI: every output line but the kernel's own banners, without think blocks, is the
//!   answer (the last 32 000 characters), except Aider, whose receipt goes through Aider's own
//!   extractor (see `generic_lines`).
//!
//! The answer deltas are not pushed into a feedback message: `pushRunStreamDelta` returns at once
//! for a managed run, and every run the TypeScript kernel starts is managed (ops-scheduling.ts
//! `createManagedRunBatch`), as is every Rust run.
//!
//! Terminal output arrives on the terminal's reader thread. The exit can come after `worker.rs`
//! asked for the answer: whichever comes first ends the stream (`finalizeCliOutputs`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};

use serde_json::json;

use super::parse::{Feed, ParsedTokens, Stream};
use super::text::{StreamLineBuffer, ThinkingFilter, js_tail, js_trim};
use super::worker_tap::Worker;
use crate::pty::PtyExit;
use crate::server::{AppState, Shared};

/// `runtime.assistantOutput` keeps the last 32 000 characters.
const ANSWER_CHARS: usize = 32_000;

/// Answer text an API worker set (`set_assistant_text`).
static ANSWERS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
/// The current attempt of each tapped thread.
static ATTEMPTS: LazyLock<Mutex<HashMap<String, Attempt>>> = LazyLock::new(Mutex::default);
/// Threads whose answer was taken before their process's exit event arrived: that exit belongs to
/// the finished attempt and is ignored.
static STALE_EXITS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The unparsed CLIs' line filter (`genericLineBuffer` and `genericThinkingFilter`).
#[derive(Default)]
struct Lines {
    buffer: StreamLineBuffer,
    filter: ThinkingFilter,
}

enum Reader {
    Parsed(Stream),
    Lines(Lines),
    /// Aider: the answer comes from the log (`extractAiderResponse`).
    Nothing,
}

struct Attempt {
    reader: Reader,
    /// `runtime.assistantOutput`.
    answer: String,
    finished: bool,
    exited: bool,
    worker: Worker,
    state: Weak<AppState>,
}

/// What the end of a stream leaves to do outside the lock.
struct Ending {
    terminal: String,
    tokens: Option<ParsedTokens>,
    structured: bool,
}

/// Which reader a CLI's output gets. Aider deviates from the TypeScript kernel on purpose: there
/// its output goes through the generic line filter, the answer channel is then never empty, and
/// `extractAiderResponse` is never reached for a worker, so the receipt shows Aider's banner and
/// edit blocks. Here Aider keeps no answer text and its receipt uses the Aider extractor.
fn reader_for(agent_id: &str) -> Reader {
    match Stream::for_agent(agent_id) {
        Some(stream) => Reader::Parsed(stream),
        None if agent_id.eq_ignore_ascii_case("aider") => Reader::Nothing,
        None => Reader::Lines(Lines::default()),
    }
}

fn keep_tail(answer: &mut String) {
    if answer.len() > ANSWER_CHARS {
        *answer = js_tail(answer, ANSWER_CHARS).to_string();
    }
}

impl Lines {
    /// The kept lines of one piece of output (`onData` of the generic CLIs).
    fn feed(&mut self, raw: &str) -> String {
        let lines = self.buffer.push(raw);
        self.keep_lines(lines)
    }

    /// The end of the output: any completed lines released on EOF, plus the last unfinished line
    /// unless it looks like a banner.
    fn flush(&mut self) -> String {
        let (lines, tail) = self.buffer.finish();
        let mut kept = self.keep_lines(lines);
        let tail = js_trim(&tail);
        if !tail.is_empty() && !tail.starts_with('[') {
            kept.push_str(tail);
        }
        kept.push_str(&self.filter.flush());
        kept
    }

    fn keep_lines(&mut self, lines: Vec<String>) -> String {
        let mut kept = String::new();
        for line in lines {
            let t = js_trim(&line);
            if ["[AgentOffice]", "[思考调度]", "[成本路由]", "$ "].iter().any(|p| t.starts_with(p)) {
                continue;
            }
            kept.push_str(&self.filter.feed(&format!("{line}\n")));
        }
        kept
    }
}

impl Attempt {
    fn new(state: &Shared, worker: &Worker) -> Self {
        Attempt {
            reader: reader_for(&worker.agent_id),
            answer: String::new(),
            finished: false,
            exited: false,
            worker: worker.clone(),
            state: Arc::downgrade(state),
        }
    }

    /// One piece of output: what the terminal shows instead (structured CLIs) and what the meter
    /// gets.
    fn feed(&mut self, data: &str) -> Option<Feed> {
        match &mut self.reader {
            Reader::Parsed(stream) => {
                let feed = stream.feed(data);
                stream.structured().then_some(feed)
            }
            Reader::Lines(lines) => {
                let kept = lines.feed(data);
                if !kept.is_empty() {
                    self.answer.push_str(&kept);
                    keep_tail(&mut self.answer);
                }
                None
            }
            Reader::Nothing => None,
        }
    }

    /// `finalizeCliOutputs`: once per attempt.
    fn finish(&mut self) -> Option<Ending> {
        if self.finished {
            return None;
        }
        self.finished = true;
        match &mut self.reader {
            Reader::Parsed(stream) => {
                let flushed = stream.flush();
                let text = stream.final_text();
                if !text.is_empty() {
                    self.answer = js_tail(&text, ANSWER_CHARS).to_string();
                }
                Some(Ending { terminal: flushed.terminal, tokens: stream.aggregated(), structured: stream.structured() })
            }
            Reader::Lines(lines) => {
                let rest = lines.flush();
                if !js_trim(&rest).is_empty() {
                    self.answer.push_str(&rest);
                    keep_tail(&mut self.answer);
                }
                None
            }
            Reader::Nothing => None,
        }
    }
}

/// The side effects of the end of a stream: the flushed terminal text and the totals.
fn ended(state: &Shared, worker: &Worker, ending: Ending) {
    if !ending.structured {
        return;
    }
    if !ending.terminal.is_empty() {
        state.hub.broadcast(&json!({"type": "PTY_DATA", "threadId": worker.thread_id, "sessionId": worker.session_id,
            "data": ending.terminal, "timestamp": crate::util::now_ms()}));
    }
    super::usage::parsed_output(state, worker, &ending.terminal, ending.tokens, true);
}

/// One piece of a worker's terminal output. `Some(text)` replaces the text broadcast as
/// `PTY_DATA`; the thread's log keeps the raw output. Runs on the terminal's reader thread.
pub fn on_worker_chunk(state: &Shared, worker: &Worker, data: &str) -> Option<String> {
    let feed = {
        let mut attempts = lock(&ATTEMPTS);
        let attempt = attempts.entry(worker.thread_id.clone()).or_insert_with(|| Attempt::new(state, worker));
        if attempt.finished {
            return None;
        }
        attempt.feed(data)?
    };
    if !feed.terminal.is_empty() || feed.tokens.is_some() {
        super::usage::parsed_output(state, worker, &feed.terminal, feed.tokens, false);
    }
    Some(feed.terminal)
}

/// The worker's process exited. May come after `worker.rs` asked for the answer.
pub fn on_worker_exit(state: &Shared, worker: &Worker, _exit: &PtyExit) {
    if lock(&STALE_EXITS).remove(&worker.thread_id) {
        return;
    }
    let ending = {
        let mut attempts = lock(&ATTEMPTS);
        let Some(attempt) = attempts.get_mut(&worker.thread_id) else { return };
        attempt.exited = true;
        attempt.finish()
    };
    if let Some(ending) = ending {
        ended(state, worker, ending);
    }
}

/// Whether the terminal's exit event of the thread's attempt has been handled (or nothing is
/// parsed for it): all its output has then passed through [`on_worker_chunk`].
pub fn exit_seen(thread_id: &str) -> bool {
    lock(&ATTEMPTS).get(thread_id).is_none_or(|a| a.exited || a.finished)
}

/// Ends the attempt's stream now (`finalizeCliOutputs` in `onExit`), before its exit is metered:
/// the totals the stream read reach the usage meter first. The answer stays for
/// [`assistant_text`]; the exit event that follows finds the stream ended and does nothing.
pub fn end_stream(state: &Shared, thread_id: &str) {
    let ending = {
        let mut attempts = lock(&ATTEMPTS);
        let Some(attempt) = attempts.get_mut(thread_id) else { return };
        attempt.finish().map(|ending| (ending, attempt.worker.clone()))
    };
    if let Some((ending, worker)) = ending {
        ended(state, &worker, ending);
    }
}

/// The thread's output is no longer tapped (`worker_tap::unregister`).
pub fn released(_state: &Shared, worker: &Worker) {
    lock(&ATTEMPTS).remove(&worker.thread_id);
    lock(&STALE_EXITS).remove(&worker.thread_id);
}

/// Sets the answer text of a thread's attempt (an API worker's answer).
#[allow(dead_code)]
pub fn set_assistant_text(thread_id: &str, text: &str) {
    lock(&ANSWERS).insert(thread_id.to_string(), text.to_string());
}

/// Takes the answer text of a thread's attempt for its receipt (`runtime.assistantOutput`);
/// empty when there is none. Ends the attempt's stream if its exit has not done so yet.
pub fn assistant_text(thread_id: &str) -> String {
    if let Some(text) = lock(&ANSWERS).remove(thread_id) {
        return text;
    }
    let Some(mut attempt) = lock(&ATTEMPTS).remove(thread_id) else { return String::new() };
    if !attempt.exited {
        lock(&STALE_EXITS).insert(thread_id.to_string());
    }
    if let Some(ending) = attempt.finish()
        && let Some(state) = attempt.state.upgrade()
    {
        ended(&state, &attempt.worker, ending);
    }
    attempt.answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_text_is_taken_once() {
        assert_eq!(assistant_text("live-none"), "");
        set_assistant_text("live-one", "answer");
        assert_eq!(assistant_text("live-one"), "answer");
        assert_eq!(assistant_text("live-one"), "");
    }

    fn attempt(agent: &str) -> Attempt {
        Attempt {
            reader: reader_for(agent),
            answer: String::new(),
            finished: false,
            exited: false,
            worker: Worker { thread_id: "t".into(), session_id: "s".into(), agent_id: agent.into(), run_id: "r".into() },
            state: Weak::new(),
        }
    }

    #[test]
    fn a_structured_cli_shows_terminal_text_and_answers_with_the_final_text() {
        let mut a = attempt("grok");
        let feed = a.feed("{\"type\":\"thought\",\"data\":\"想\"}\n{\"type\":\"text\",\"data\":\"答").unwrap();
        assert_eq!(feed.terminal, "\x1b[90m想\x1b[0m");
        let feed = a.feed("案\"}\n{\"type\":\"usage\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}\n").unwrap();
        assert_eq!(feed.terminal, "答案");
        assert_eq!(feed.tokens, Some(ParsedTokens { input: Some(3), output: Some(2), total: Some(5) }));
        let ending = a.finish().unwrap();
        assert!(ending.structured);
        assert_eq!(ending.tokens, Some(ParsedTokens { input: Some(3), output: Some(2), total: Some(5) }));
        assert_eq!(a.answer, "答案");
        assert!(a.finish().is_none(), "the stream ends once");
    }

    #[test]
    fn codex_keeps_its_raw_output_and_answers_with_the_last_section() {
        let mut a = attempt("codex");
        assert!(a.feed("user\n任务\ncodex\n第一\n").is_none());
        assert!(a.feed("codex\n最终回答\ntokens used\n12\n").is_none());
        assert!(!a.finish().expect("the codex stream ends").structured);
        assert_eq!(a.answer, "最终回答");
    }

    #[test]
    fn other_clis_answer_with_their_lines_but_not_the_kernel_banners() {
        let mut a = attempt("goose");
        assert!(a.feed("[AgentOffice] 启动\n$ goose run\n\x1b[32m第一行\x1b[0m\n<think>想</think>第二行\n").is_none());
        a.feed("最后一行没有换行");
        a.finish();
        assert_eq!(a.answer, "第一行\n第二行\n最后一行没有换行");
        let mut b = attempt("goose");
        b.feed("内容\n[进程退出 code=0]");
        b.finish();
        assert_eq!(b.answer, "内容\n", "an unfinished banner line is not kept");
        let mut long = attempt("goose");
        long.feed(&format!("{}\n", "字".repeat(ANSWER_CHARS + 10)));
        long.finish();
        assert_eq!(js_trim(&long.answer).chars().count(), ANSWER_CHARS - 1);
    }

    #[test]
    fn aider_keeps_no_answer_text() {
        let mut a = attempt("aider");
        assert!(a.feed("Aider v0.8\n回答\n").is_none());
        assert!(a.finish().is_none());
        assert_eq!(a.answer, "");
    }

    #[test]
    fn an_answer_taken_before_the_exit_marks_that_exit_stale() {
        lock(&ATTEMPTS).insert("live-stale".into(), attempt("codex"));
        if let Some(a) = lock(&ATTEMPTS).get_mut("live-stale") {
            a.feed("codex\n回答\n");
        }
        assert_eq!(assistant_text("live-stale"), "回答");
        assert!(lock(&STALE_EXITS).contains("live-stale"));
        let mut exited = attempt("codex");
        exited.exited = true;
        lock(&ATTEMPTS).insert("live-exited".into(), exited);
        assistant_text("live-exited");
        assert!(!lock(&STALE_EXITS).contains("live-exited"));
        lock(&STALE_EXITS).remove("live-stale");
    }

    #[test]
    fn lines_a_long_line_costs_linear_work() {
        const TOTAL: usize = 256 * 1024;
        const CHUNK: usize = 512;
        let piece = "x".repeat(CHUNK);
        let mut lines = Lines::default();
        for _ in 0..(TOTAL / CHUNK) {
            assert_eq!(lines.feed(&piece), "");
        }
        let kept = lines.feed("\n");
        let scanned = lines.buffer.scanned();
        assert!((TOTAL..=2 * TOTAL + CHUNK).contains(&scanned), "scanned={scanned}");
        assert_eq!(kept.len(), TOTAL + 1);
        assert!(kept.ends_with('\n'));
        assert!(kept[..TOTAL].bytes().all(|b| b == b'x'));
    }

    #[test]
    fn lines_output_is_invariant_to_chunk_boundaries() {
        let run_chunks = |chunks: &[&str]| {
            let mut lines = Lines::default();
            let mut out = String::new();
            for chunk in chunks {
                out.push_str(&lines.feed(chunk));
            }
            out.push_str(&lines.flush());
            out
        };
        let sample1 = "\x1b]0;title\x07[AgentOffice] 启动\r\n$ goose run\r\n\x1b[32m中文😀\x1b[0m\r\n\r\n\x1b]2;st\x1b\\<think>想</think>正文\r进度\n半截\x1b[12!中间\n无换行尾\x1b[3";
        let over_osc = format!("\x1b]0;{}\x07", "y".repeat(4200));
        let sample2 = format!("第一行\r\n{over_osc}\n最后\r");
        for sample in [sample1, sample2.as_str()] {
            let expected = run_chunks(&[sample]);
            crate::orchestrator::text::for_each_cut(sample, |chunks| {
                assert_eq!(run_chunks(chunks), expected, "chunks mismatch (len={})", chunks.len());
            });
        }
    }

    #[test]
    fn lines_split_crlf_does_not_insert_extra_blank_line() {
        let mut whole = Lines::default();
        let expected = format!("{}{}", whole.feed("第一行\r\n第二行\r\n"), whole.flush());
        let mut split = Lines::default();
        let actual = format!("{}{}{}", split.feed("第一行\r"), split.feed("\n第二行\r\n"), split.flush());
        assert_eq!(actual, expected);
    }
}
