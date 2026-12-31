//! Text helpers with the TypeScript kernel's semantics: lengths and cuts count UTF-16 code units
//! like JavaScript's `length`/`slice`, and the cleaning functions of cli-output-cleaner.ts
//! (`stripAnsiAndControl`, `stripModelThinkingTags`, `stripLeadingReasoningPreamble`,
//! `StreamingThinkingFilter`). A JavaScript cut can split a surrogate pair; here a cut never
//! splits a character, it stops before it (listed in open-questions.md).

use std::sync::LazyLock;

use regex::Regex;

/// Compiles a pattern that is a constant of this crate.
pub fn re(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid built-in pattern {pattern}: {e}"))
}

/// `text.length` in JavaScript.
pub fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Byte index after the first `units` UTF-16 units (never inside a character).
fn byte_index_at_units(text: &str, units: usize) -> usize {
    let mut used = 0;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if used + width > units {
            return index;
        }
        used += width;
    }
    text.len()
}

/// `text.slice(0, units)`.
pub fn js_head(text: &str, units: usize) -> &str {
    &text[..byte_index_at_units(text, units)]
}

/// `text.slice(-units)` (the whole text when it is shorter).
pub fn js_tail(text: &str, units: usize) -> &str {
    let total = js_len(text);
    if units >= total {
        return text;
    }
    let skip = total - units;
    let mut used = 0;
    for (index, ch) in text.char_indices() {
        if used >= skip {
            return &text[index..];
        }
        used += ch.len_utf16();
    }
    ""
}

/// `text.slice(units)`.
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
pub fn js_from(text: &str, units: usize) -> &str {
    &text[byte_index_at_units(text, units)..]
}

/// UTF-16 position of a byte index.
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
pub fn js_pos(text: &str, byte_index: usize) -> usize {
    js_len(&text[..byte_index.min(text.len())])
}

/// `text.trim()`: JavaScript trims Unicode white space and line terminators plus U+FEFF.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
pub fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

static OSC: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)"));
static CSI: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b\[[0-9;?]*[a-zA-Z]"));

/// `stripAnsiAndControl`: ANSI OSC and CSI sequences removed, line ends made LF.
pub fn strip_ansi_and_control(raw: &str) -> String {
    let text = OSC.replace_all(raw, "");
    let text = CSI.replace_all(&text, "");
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Text waiting for its line feed. Only the newly arrived piece is searched, so a long line that
/// arrives in many pieces costs time in proportion to its length, not its length squared.
#[cfg(test)]
#[derive(Default)]
pub struct LineBuffer {
    text: String,
    /// Counts every byte searched for `'\n'` or split into lines. If `push`'s internals ever
    /// change, keep this counter honest so it reflects every byte actually scanned or split.
    scanned: usize,
}

#[cfg(test)]
impl LineBuffer {
    /// Appends `piece` and returns the lines it completed, without their line feeds; the
    /// unfinished rest stays. Same result as splitting the whole buffered text on '\n' and
    /// keeping the last part.
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        self.scanned += piece.len();
        let Some(last) = piece.rfind('\n') else {
            self.text.push_str(piece);
            return Vec::new();
        };
        self.text.push_str(&piece[..last]);
        let done = std::mem::replace(&mut self.text, piece[last + 1..].to_string());
        self.scanned += done.len();
        done.split('\n').map(str::to_string).collect()
    }

    /// The unfinished rest, leaving the buffer empty.
    pub fn take_rest(&mut self) -> String {
        std::mem::take(&mut self.text)
    }

    pub fn scanned(&self) -> usize {
        self.scanned
    }
}

/// Maximum bytes held back while waiting for an incomplete ANSI escape sequence (CSI or OSC) to
/// finish. 4 KiB (one memory page) easily covers any real terminal SGR/cursor CSI or window
/// title/hyperlink OSC while preventing an unterminated OSC from growing memory without bound;
/// once exceeded, the held bytes are released verbatim as plain text.
pub const MAX_PENDING_ESCAPE_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum EscapeState {
    #[default]
    Normal,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

/// Stateful streaming cleaner + line splitter: strips ANSI OSC/CSI sequences, normalizes `\r\n`
/// and lone `\r` to line breaks, and splits into complete lines regardless of how the input is
/// chunked. Incomplete escape sequences (up to [`MAX_PENDING_ESCAPE_BYTES`]) and trailing `\r` are
/// held until the next chunk resolves them or [`Self::finish`] ends the stream.
#[derive(Default)]
pub struct StreamLineBuffer {
    state: EscapeState,
    pending: String,
    pending_cr: bool,
    line: String,
    #[cfg(test)]
    scanned: usize,
    #[cfg(test)]
    max_pending: usize,
}

impl StreamLineBuffer {
    pub fn push(&mut self, piece: &str) -> Vec<String> {
        #[cfg(test)]
        {
            self.scanned += piece.len();
        }
        let mut lines = Vec::new();
        let bytes = piece.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match self.state {
                EscapeState::Normal => {
                    let start = i;
                    while i < bytes.len() && bytes[i] != 0x1b {
                        i += 1;
                    }
                    if i > start {
                        self.emit_clean(&piece[start..i], &mut lines);
                    }
                    if i < bytes.len() {
                        self.pending.push('\x1b');
                        #[cfg(test)]
                        self.record_pending();
                        self.state = EscapeState::Esc;
                        i += 1;
                    }
                }
                EscapeState::Esc => match bytes[i] {
                    b'[' => {
                        self.pending.push('[');
                        #[cfg(test)]
                        self.record_pending();
                        self.state = EscapeState::Csi;
                        i += 1;
                    }
                    b']' => {
                        self.pending.push(']');
                        #[cfg(test)]
                        self.record_pending();
                        self.state = EscapeState::Osc;
                        i += 1;
                    }
                    0x1b => {
                        self.flush_pending(&mut lines);
                        self.pending.push('\x1b');
                        #[cfg(test)]
                        self.record_pending();
                        self.state = EscapeState::Esc;
                        i += 1;
                    }
                    _ => {
                        self.flush_pending(&mut lines);
                    }
                },
                EscapeState::Csi => {
                    let b = bytes[i];
                    if b.is_ascii_alphabetic() {
                        self.pending.clear();
                        self.state = EscapeState::Normal;
                        i += 1;
                    } else if matches!(b, b'0'..=b'9' | b';' | b'?') {
                        if self.pending.len() + 1 > MAX_PENDING_ESCAPE_BYTES {
                            self.flush_pending(&mut lines);
                        } else {
                            self.pending.push(b as char);
                            #[cfg(test)]
                            self.record_pending();
                            i += 1;
                        }
                    } else {
                        self.flush_pending(&mut lines);
                    }
                }
                EscapeState::Osc => {
                    let b = bytes[i];
                    if b == 0x07 {
                        self.pending.clear();
                        self.state = EscapeState::Normal;
                        i += 1;
                    } else if b == 0x1b {
                        if self.pending.len() + 1 > MAX_PENDING_ESCAPE_BYTES {
                            self.flush_pending(&mut lines);
                        } else {
                            self.pending.push('\x1b');
                            #[cfg(test)]
                            self.record_pending();
                            self.state = EscapeState::OscEsc;
                            i += 1;
                        }
                    } else {
                        let start = i;
                        while i < bytes.len() && bytes[i] != 0x07 && bytes[i] != 0x1b {
                            i += 1;
                        }
                        let seg = &piece[start..i];
                        if self.pending.len() + seg.len() <= MAX_PENDING_ESCAPE_BYTES {
                            self.pending.push_str(seg);
                            #[cfg(test)]
                            self.record_pending();
                        } else {
                            let room = MAX_PENDING_ESCAPE_BYTES.saturating_sub(self.pending.len());
                            let mut fit = room.min(seg.len());
                            while fit > 0 && !seg.is_char_boundary(fit) {
                                fit -= 1;
                            }
                            self.pending.push_str(&seg[..fit]);
                            #[cfg(test)]
                            self.record_pending();
                            self.flush_pending(&mut lines);
                            i = start + fit;
                        }
                    }
                }
                EscapeState::OscEsc => {
                    if bytes[i] == b'\\' {
                        self.pending.clear();
                        self.state = EscapeState::Normal;
                        i += 1;
                    } else {
                        let esc_pos = self.pending.len() - 1;
                        let prefix = self.pending[..esc_pos].to_string();
                        self.pending.clear();
                        self.pending.push('\x1b');
                        self.state = EscapeState::Esc;
                        #[cfg(test)]
                        {
                            self.scanned += prefix.len();
                        }
                        self.emit_clean(&prefix, &mut lines);
                    }
                }
            }
        }
        lines
    }

    /// Ends the stream: releases any held incomplete escape sequence verbatim, turns a trailing
    /// `\r` into a line break, and returns `(completed_lines, unfinished_rest)`.
    pub fn finish(&mut self) -> (Vec<String>, String) {
        let mut lines = Vec::new();
        self.flush_pending(&mut lines);
        if self.pending_cr {
            self.pending_cr = false;
            lines.push(std::mem::take(&mut self.line));
        }
        (lines, std::mem::take(&mut self.line))
    }

    fn flush_pending(&mut self, lines: &mut Vec<String>) {
        if !self.pending.is_empty() {
            let held = std::mem::take(&mut self.pending);
            #[cfg(test)]
            {
                self.scanned += held.len();
            }
            self.emit_clean(&held, lines);
        }
        self.state = EscapeState::Normal;
    }

    fn emit_clean(&mut self, text: &str, lines: &mut Vec<String>) {
        if text.is_empty() {
            return;
        }
        let bytes = text.as_bytes();
        let mut i = 0;
        if self.pending_cr {
            self.pending_cr = false;
            lines.push(std::mem::take(&mut self.line));
            if bytes[0] == b'\n' {
                i = 1;
            }
        }
        let mut run_start = i;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    self.line.push_str(&text[run_start..i]);
                    lines.push(std::mem::take(&mut self.line));
                    i += 1;
                    run_start = i;
                }
                b'\r' => {
                    self.line.push_str(&text[run_start..i]);
                    if i + 1 < bytes.len() {
                        lines.push(std::mem::take(&mut self.line));
                        i += if bytes[i + 1] == b'\n' { 2 } else { 1 };
                        run_start = i;
                    } else {
                        self.pending_cr = true;
                        i += 1;
                        run_start = i;
                    }
                }
                _ => i += 1,
            }
        }
        if run_start < bytes.len() {
            self.line.push_str(&text[run_start..]);
        }
    }

    #[cfg(test)]
    fn record_pending(&mut self) {
        if self.pending.len() > self.max_pending {
            self.max_pending = self.pending.len();
        }
    }

    #[cfg(test)]
    pub fn scanned(&self) -> usize {
        self.scanned
    }

    #[cfg(test)]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    #[cfg(test)]
    pub fn max_pending_seen(&self) -> usize {
        self.max_pending
    }
}

/// The CSI part only (`estimateTokenCount` and the env-failure check use just that).
pub fn strip_csi(raw: &str) -> String {
    CSI.replace_all(raw, "").into_owned()
}

static THINK_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<think>.*?</think>"));
static THINKING_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<thinking>.*?</thinking>"));
static THOUGHT_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<thought>.*?</thought>"));
static OPEN_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<(?:think|thinking|thought)>.*$"));
static THREE_LINES: LazyLock<Regex> = LazyLock::new(|| re(r"\n{3,}"));

/// `stripModelThinkingTags`: removes think blocks (and an unclosed one at the end), folds blank
/// lines and trims.
pub fn strip_model_thinking_tags(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let cleaned = THINK_BLOCK.replace_all(text, "");
    let cleaned = THINKING_BLOCK.replace_all(&cleaned, "");
    let cleaned = THOUGHT_BLOCK.replace_all(&cleaned, "");
    let cleaned = OPEN_TAIL.replace_all(&cleaned, "");
    js_trim(&THREE_LINES.replace_all(&cleaned, "\n\n")).to_string()
}

/// `/\n{3,}/g` → two line feeds.
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
pub fn fold_blank_lines(text: &str) -> String {
    THREE_LINES.replace_all(text, "\n\n").into_owned()
}

#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
fn cjk_count(text: &str) -> usize {
    text.chars().filter(|c| ('\u{4e00}'..='\u{9fa5}').contains(c)).count()
}

#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static REASONING_LEAD: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:The user\s+(?:is asking|wants|asked|referred|mentioned|has)|Looking at\s+|Let me\s+|I\s+(?:need to|should|will|'ll|am going to|can(?-u:\b)|just need|don't need)|We\s+need to\s+|First,\s+let me|Okay,\s+|Now\s+let me)",
    )
});
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static CHINESE_BODY_START: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^(?:[\x{4e00}-\x{9fa5}]|#{1,6}\s+[\x{4e00}-\x{9fa5}*]|\*\*[\x{4e00}-\x{9fa5}]|[-*]\s+(?:\*\*)?[\x{4e00}-\x{9fa5}]|\d+[.)]\s+(?:\*\*)?[\x{4e00}-\x{9fa5}])",
    )
});
/// The punctuation of `inlineTransitionRe` with its white space; the lookahead is checked by hand.
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static SENTENCE_END: LazyLock<Regex> = LazyLock::new(|| re(r"[.!?]\s*"));
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static CHINESE_AHEAD: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:[\x{4e00}-\x{9fa5}]|#{1,6}\s*[\x{4e00}-\x{9fa5}*]|\*\*[\x{4e00}-\x{9fa5}])"));
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static OPEN_QUOTE_CORNER: LazyLock<Regex> = LazyLock::new(|| re(r"「[^」]*$"));
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static OPEN_PAREN_FULL: LazyLock<Regex> = LazyLock::new(|| re(r"（[^）]*$"));

/// `stripLeadingReasoningPreamble`: drops an English reasoning lead before a Chinese answer.
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
pub fn strip_leading_reasoning_preamble(text: &str) -> String {
    let cleaned = strip_model_thinking_tags(text);
    if cleaned.is_empty() || cjk_count(&cleaned) < 15 {
        return cleaned;
    }
    let lead = js_trim_start(&cleaned);
    if !REASONING_LEAD.is_match(lead) {
        return cleaned;
    }
    let lines: Vec<&str> = lead.split('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        let line = js_trim(line);
        if line.is_empty() {
            continue;
        }
        if CHINESE_BODY_START.is_match(line) {
            let rest = lines[i..].join("\n");
            let rest = js_trim(&rest);
            if cjk_count(rest) >= 15 {
                return rest.to_string();
            }
        }
    }
    // A JavaScript global regex with a lookahead: every sentence end followed by Chinese text.
    let mut from = 0;
    while let Some(found) = SENTENCE_END.find_at(lead, from) {
        from = found.start() + found.as_str().chars().next().map_or(1, char::len_utf8);
        // `\s*` is greedy and the lookahead must hold right after it; JavaScript backtracks the
        // white space, so try every shorter run too.
        let mut ends: Vec<usize> = vec![found.end()];
        let ws = &lead[found.start() + 1..found.end()];
        let mut acc = found.start() + 1;
        let mut shorter = vec![acc];
        for ch in ws.chars() {
            acc += ch.len_utf8();
            shorter.push(acc);
        }
        shorter.pop();
        shorter.reverse();
        ends.extend(shorter);
        let Some(start) = ends.into_iter().find(|&end| CHINESE_AHEAD.is_match(&lead[end..])) else { continue };
        let prefix = &lead[..start];
        if prefix.matches('"').count() % 2 == 1 {
            continue;
        }
        if OPEN_QUOTE_CORNER.is_match(prefix) || OPEN_PAREN_FULL.is_match(prefix) {
            continue;
        }
        let rest = js_trim(&lead[start..]);
        if cjk_count(rest) >= 15 {
            return rest.to_string();
        }
    }
    cleaned
}

static THINK_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<(?:think|thinking|thought)>"));
static THINK_CLOSE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</(?:think|thinking|thought)>"));
const THINK_OPEN_TAGS: [&str; 3] = ["<think>", "<thinking>", "<thought>"];

/// `StreamingThinkingFilter`: removes think blocks from a stream whose tags may be split across
/// pieces; text outside them comes out as soon as it is safe.
#[derive(Default)]
pub struct ThinkingFilter {
    buffer: String,
    in_thinking: bool,
}

impl ThinkingFilter {
    pub fn feed(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        self.buffer.push_str(chunk);
        let mut out = String::new();
        while !self.buffer.is_empty() {
            if self.in_thinking {
                if let Some(close) = THINK_CLOSE.find(&self.buffer) {
                    self.buffer = self.buffer[close.end()..].to_string();
                    self.in_thinking = false;
                    continue;
                }
                if js_len(&self.buffer) > 12 {
                    self.buffer = js_tail(&self.buffer, 12).to_string();
                }
                break;
            }
            if let Some(open) = THINK_OPEN.find(&self.buffer) {
                out.push_str(&self.buffer[..open.start()]);
                self.buffer = self.buffer[open.end()..].to_string();
                self.in_thinking = true;
                continue;
            }
            if let Some(last) = self.buffer.rfind('<') {
                let tail = &self.buffer[last..];
                if js_len(tail) < 11 {
                    let lower = tail.to_lowercase();
                    if THINK_OPEN_TAGS.iter().any(|tag| tag.starts_with(&lower)) {
                        if last > 0 {
                            out.push_str(&self.buffer[..last]);
                            self.buffer = self.buffer[last..].to_string();
                        }
                        break;
                    }
                }
            }
            out.push_str(&self.buffer);
            self.buffer.clear();
        }
        out
    }

    pub fn flush(&mut self) -> String {
        let rest = if self.in_thinking { String::new() } else { std::mem::take(&mut self.buffer) };
        self.buffer.clear();
        self.in_thinking = false;
        rest
    }
}

/// `estimateTokenCount` of model-quota-tracker.ts.
pub fn estimate_tokens(text: &str) -> i64 {
    if text.is_empty() {
        return 0;
    }
    let clean = strip_csi(text);
    if js_trim(&clean).is_empty() {
        return 0;
    }
    let mut cjk = 0usize;
    let mut total = 0usize;
    for unit in clean.encode_utf16() {
        total += 1;
        if (0x4e00..=0x9fff).contains(&unit)
            || (0x3400..=0x4dbf).contains(&unit)
            || (0x3000..=0x303f).contains(&unit)
            || (0xff00..=0xffef).contains(&unit)
        {
            cjk += 1;
        }
    }
    let non_cjk = total.saturating_sub(cjk);
    let estimate = (cjk as f64 * 1.5 + non_cjk as f64 / 4.0).round_ties_even_js();
    (estimate as i64).max(1)
}

/// JavaScript's `Math.round` (halves round up, toward +∞).
pub trait JsRound {
    fn round_ties_even_js(self) -> f64;
}

impl JsRound for f64 {
    fn round_ties_even_js(self) -> f64 {
        (self + 0.5).floor()
    }
}

#[cfg(test)]
pub(crate) fn for_each_cut(text: &str, mut check: impl FnMut(&[&str])) {
    let mut bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    bounds.push(text.len());
    // Every 2-way split point.
    for &i in &bounds {
        check(&[&text[..i], &text[i..]]);
    }
    // Sampled 3-way splits (all pairs for short texts, deterministic stride for long texts).
    let step = (bounds.len() / 24).max(1);
    for (idx, &i) in bounds.iter().enumerate().step_by(step) {
        for &j in bounds[idx..].iter().step_by(step) {
            check(&[&text[..i], &text[i..j], &text[j..]]);
        }
    }
    // One character (1 byte for ASCII) at a time.
    let singles: Vec<&str> = bounds.windows(2).map(|w| &text[w[0]..w[1]]).collect();
    check(&singles);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_and_cuts_count_utf16_units() {
        assert_eq!(js_len("a中😀"), 4);
        assert_eq!(js_head("a中😀b", 3), "a中");
        assert_eq!(js_head("a中😀b", 4), "a中😀");
        assert_eq!(js_tail("abcdef", 2), "ef");
        assert_eq!(js_tail("ab", 5), "ab");
        assert_eq!(js_from("abc中", 2), "c中");
    }

    #[test]
    fn ansi_and_think_tags_are_removed() {
        assert_eq!(strip_ansi_and_control("\x1b[31mred\x1b[0m\r\nx\ry\x1b]0;title\x07"), "red\nx\ny");
        assert_eq!(strip_model_thinking_tags("<think>a\nb</think>答案\n\n\n\n尾"), "答案\n\n尾");
        assert_eq!(strip_model_thinking_tags("正文<THINKING>未闭合"), "正文");
        assert_eq!(strip_model_thinking_tags("x<thought>1</thought>y"), "xy");
    }

    #[test]
    fn streaming_filter_handles_split_tags() {
        let mut f = ThinkingFilter::default();
        let mut out = f.feed("前文<thi");
        out += &f.feed("nk>秘密</th");
        out += &f.feed("ink>后文");
        out += &f.flush();
        assert_eq!(out, "前文后文");
        let mut g = ThinkingFilter::default();
        assert_eq!(g.feed("a < b"), "a < b");
        assert_eq!(g.feed("x<"), "x");
        assert_eq!(g.flush(), "<");
    }

    #[test]
    fn reasoning_lead_is_dropped_only_before_a_chinese_answer() {
        let text = "The user is asking about it.\n这是正式的中文回答，内容足够长，可以确认这是答案本身。";
        assert_eq!(strip_leading_reasoning_preamble(text), "这是正式的中文回答，内容足够长，可以确认这是答案本身。");
        let inline = "Let me answer.这是正式的中文回答，内容足够长，可以确认这是答案本身。";
        assert_eq!(strip_leading_reasoning_preamble(inline), "这是正式的中文回答，内容足够长，可以确认这是答案本身。");
        assert_eq!(strip_leading_reasoning_preamble("Plain English answer."), "Plain English answer.");
        let quoted = "Let me say \"x.这是正式的中文回答，内容足够长，可以确认这是答案本身。";
        assert_eq!(strip_leading_reasoning_preamble(quoted), quoted);
    }

    #[test]
    fn token_estimate_matches_the_typescript_formula() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("   "), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("中文"), 3);
        assert_eq!(estimate_tokens("中a"), 2);
        assert_eq!(estimate_tokens("\x1b[31m"), 0);
    }

    #[test]
    fn line_buffer_matches_splitting_the_whole_text() {
        let repeated = "x\n".repeat(50);
        let samples = ["", "\n", "\n\n", "a", "a\n", "\na", "ab\ncd\n\nef", "终端\n✓😀\n尾", repeated.as_str()];
        let check = |text: &str, chunks: &[&str]| {
            let mut expected: Vec<String> = text.split('\n').map(str::to_string).collect();
            let expected_rest = expected.pop().unwrap_or_default();
            let mut buf = LineBuffer::default();
            let mut got = Vec::new();
            for chunk in chunks {
                got.extend(buf.push(chunk));
            }
            assert_eq!(got, expected, "lines mismatch for {text:?} with chunks {chunks:?}");
            assert_eq!(buf.take_rest(), expected_rest, "rest mismatch for {text:?} with chunks {chunks:?}");
        };
        for &text in &samples {
            let mut bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
            bounds.push(text.len());
            for &i in &bounds {
                check(text, &[&text[..i], &text[i..]]);
            }
            for (idx, &i) in bounds.iter().enumerate() {
                for &j in &bounds[idx..] {
                    check(text, &[&text[..i], &text[i..j], &text[j..]]);
                }
            }
            let mut state: u64 = 0x5deece66d;
            let mut chunks = Vec::new();
            let mut pos = 0;
            while pos < bounds.len() - 1 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let step = ((state >> 32) as usize % 7) + 1;
                let next = (pos + step).min(bounds.len() - 1);
                chunks.push(&text[bounds[pos]..bounds[next]]);
                pos = next;
            }
            check(text, &chunks);
        }
    }

    #[test]
    fn a_long_line_is_scanned_in_linear_work() {
        const TOTAL: usize = 256 * 1024;
        const CHUNK: usize = 512;
        let piece = "x".repeat(CHUNK);
        let mut buf = LineBuffer::default();
        for _ in 0..(TOTAL / CHUNK) {
            assert!(buf.push(&piece).is_empty());
        }
        let lines = buf.push("\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].len(), TOTAL);
        assert!(lines[0].bytes().all(|b| b == b'x'));
        assert!(buf.scanned() >= TOTAL && buf.scanned() <= 2 * TOTAL + CHUNK, "scanned={}", buf.scanned());
    }

    #[test]
    fn stream_line_buffer_is_invariant_to_chunk_boundaries() {
        let run_chunks = |chunks: &[&str]| {
            let mut buf = StreamLineBuffer::default();
            let mut lines = Vec::new();
            for chunk in chunks {
                lines.extend(buf.push(chunk));
            }
            let (end_lines, rest) = buf.finish();
            lines.extend(end_lines);
            (lines, rest)
        };
        let within_limit: &[&str] = &[
            "",
            "\r",
            "\r\n",
            "\r\r\n",
            "\r\x1b[31m\n",
            "\r\x1bX\n",
            "\x1b]0;窗口标题\x07\x1b[32m{\"type\":\"text\",\"data\":\"中文😀\"}\x1b[0m\r\n\r\n\x1b]2;st\x1b\\进度1\r进度2\n尾",
            "中\x1b[12!断\x1b]abc\x1b[31m后\x1bX\x1b\x1b[33m色\x1b[0m\n行尾\x1b",
            "行1\r\n行2\x1b[3",
            "行1\n行2\x1b]unclosed",
            "行1\n行2\x1b]unclosed\x1b",
            "行1\x1b]unclosed\n行2\r\n行3",
        ];
        for &sample in within_limit {
            let expected = run_chunks(&[sample]);
            let mut lb = LineBuffer::default();
            let ref_lines = lb.push(&strip_ansi_and_control(sample));
            let ref_rest = lb.take_rest();
            assert_eq!(expected, (ref_lines, ref_rest), "mismatch vs strip_ansi_and_control for {sample:?}");
            for_each_cut(sample, |chunks| {
                assert_eq!(run_chunks(chunks), expected, "cut mismatch for {sample:?} (chunks={})", chunks.len());
            });
        }
        let over_osc = format!("前\x1b]0;{}\x07后\r\n尾", "a".repeat(MAX_PENDING_ESCAPE_BYTES + 128));
        let over_osc_cjk = format!("\x1b]0;{}中😀\x07\n行2", "a".repeat(MAX_PENDING_ESCAPE_BYTES - 5));
        let over_csi = format!("前\x1b[{}m后\n", "0".repeat(MAX_PENDING_ESCAPE_BYTES + 64));
        for sample in [&over_osc, &over_osc_cjk, &over_csi] {
            let expected = run_chunks(&[sample.as_str()]);
            for_each_cut(sample, |chunks| {
                assert_eq!(run_chunks(chunks), expected, "over-limit cut mismatch (chunks={})", chunks.len());
            });
        }
        // Over-limit OSC releases its bytes verbatim instead of dropping them.
        let (lines, rest) = run_chunks(&[over_osc.as_str()]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("前\x1b]0;"));
        assert!(lines[0].ends_with("\x07后"));
        assert_eq!(rest, "尾");
    }

    #[test]
    fn stream_line_buffer_caps_held_escape_bytes() {
        const TOTAL: usize = 1024 * 1024;
        const CHUNK: usize = 1024;
        let mut buf = StreamLineBuffer::default();
        assert!(buf.push("\x1b]0;").is_empty());
        let piece = "a".repeat(CHUNK);
        let mut lines = Vec::new();
        for _ in 0..(TOTAL / CHUNK) {
            lines.extend(buf.push(&piece));
            assert!(buf.pending_len() <= MAX_PENDING_ESCAPE_BYTES, "pending={}", buf.pending_len());
        }
        let (end_lines, rest) = buf.finish();
        lines.extend(end_lines);
        assert!(lines.is_empty());
        assert_eq!(rest.len(), 4 + TOTAL);
        assert!(rest.starts_with("\x1b]0;"));
        assert_eq!(buf.max_pending_seen(), MAX_PENDING_ESCAPE_BYTES);
    }

    #[test]
    fn stream_line_buffer_scans_a_1mb_line_in_linear_work() {
        const TOTAL: usize = 1024 * 1024;
        const CHUNK: usize = 1024;
        let piece = "x".repeat(CHUNK);
        let mut buf = StreamLineBuffer::default();
        for _ in 0..(TOTAL / CHUNK) {
            assert!(buf.push(&piece).is_empty());
        }
        let lines = buf.push("\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].len(), TOTAL);
        assert!(lines[0].bytes().all(|b| b == b'x'));
        assert!(buf.scanned() >= TOTAL && buf.scanned() <= 2 * TOTAL + CHUNK, "scanned={}", buf.scanned());
    }
}
