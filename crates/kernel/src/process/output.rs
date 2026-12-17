//! Child output: a streaming UTF-8 decoder that tolerates multi-byte characters split across
//! reads, a byte-bounded capture (like `runProcess` in packages/kernel/src/supervisor/run-review.ts:
//! keep the first N bytes, report `truncated`, never let decoding grow past N), and a
//! character-bounded tail for terminal scrollback.

/// Decodes a byte stream piece by piece. Invalid bytes become U+FFFD; an incomplete sequence at
/// the end of one piece waits for the next.
#[derive(Default)]
pub struct Utf8Stream {
    pending: Vec<u8>,
}

/// Length of the longest prefix of `bytes` that is either valid or definitely invalid; the rest
/// (at most 3 bytes) is the start of a character that may still complete.
fn complete_prefix(bytes: &[u8]) -> usize {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(error) => match error.error_len() {
            // Unexpected end: the tail may complete with the next piece.
            None => error.valid_up_to(),
            Some(_) => {
                let after = error.valid_up_to() + error.error_len().unwrap_or(1);
                after + complete_prefix(&bytes[after..])
            }
        },
    }
}

impl Utf8Stream {
    pub fn push(&mut self, piece: &[u8]) -> String {
        self.pending.extend_from_slice(piece);
        let ready = complete_prefix(&self.pending);
        let text = String::from_utf8_lossy(&self.pending[..ready]).into_owned();
        self.pending.drain(..ready);
        text
    }

    /// Whatever is left at the end of the stream (an unfinished character becomes U+FFFD).
    pub fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }
}

/// Keeps the first `limit` bytes of everything pushed.
pub struct Capture {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
}

impl Capture {
    pub fn new(limit: usize) -> Capture {
        Capture { bytes: Vec::new(), limit, truncated: false }
    }

    pub fn push(&mut self, piece: &[u8]) {
        let room = self.limit.saturating_sub(self.bytes.len());
        if piece.len() > room {
            self.truncated = true;
        }
        self.bytes.extend_from_slice(&piece[..piece.len().min(room)]);
    }

    /// The text and whether anything was cut. A cut character at the end is dropped; invalid
    /// bytes become U+FFFD, and if that makes the text longer than the limit it is cut again at a
    /// character boundary.
    pub fn finish(self) -> (String, bool) {
        let mut truncated = self.truncated;
        let usable = if truncated { complete_prefix(&self.bytes) } else { self.bytes.len() };
        let mut text = String::from_utf8_lossy(&self.bytes[..usable]).into_owned();
        if text.len() > self.limit {
            let mut end = self.limit;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            truncated = true;
        }
        (text, truncated)
    }
}

/// The last `max_chars` characters of a growing text (terminal scrollback).
pub struct Tail {
    text: String,
    chars: usize,
    max_chars: usize,
}

impl Tail {
    pub fn new(max_chars: usize) -> Tail {
        Tail { text: String::new(), chars: 0, max_chars }
    }

    pub fn push(&mut self, piece: &str) {
        self.text.push_str(piece);
        self.chars += piece.chars().count();
        if self.chars > self.max_chars {
            let drop = self.chars - self.max_chars;
            let cut = self.text.char_indices().nth(drop).map(|(i, _)| i).unwrap_or(self.text.len());
            self.text.drain(..cut);
            self.chars = self.max_chars;
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_characters_are_joined() {
        let text = "终端输出 ✓ 😀 done";
        let bytes = text.as_bytes();
        for split in 0..=bytes.len() {
            let mut stream = Utf8Stream::default();
            let mut out = stream.push(&bytes[..split]);
            out += &stream.push(&bytes[split..]);
            out += &stream.finish();
            assert_eq!(out, text, "split at {split}");
        }
        // One byte at a time.
        let mut stream = Utf8Stream::default();
        let out: String = bytes.iter().map(|b| stream.push(&[*b])).collect();
        assert_eq!(out, text);
    }

    #[test]
    fn invalid_bytes_become_replacement_characters() {
        let mut stream = Utf8Stream::default();
        assert_eq!(stream.push(b"a\xffb"), "a\u{fffd}b");
        assert_eq!(stream.push(b"\xe4\xb8"), "");
        assert_eq!(stream.push(b"x"), "\u{fffd}x");
        assert_eq!(stream.push(b"\xe4"), "");
        assert_eq!(stream.finish(), "\u{fffd}");
    }

    #[test]
    fn capture_never_exceeds_its_limit() {
        let mut capture = Capture::new(8);
        capture.push("一二".as_bytes());
        capture.push("三四".as_bytes());
        let (text, truncated) = capture.finish();
        assert_eq!(text, "一二");
        assert!(truncated);

        let mut capture = Capture::new(4);
        capture.push(b"\xff\xff\xff\xff");
        let (text, truncated) = capture.finish();
        assert!(text.len() <= 4, "{text:?}");
        assert!(truncated, "replacement characters made the text longer, so it was cut");

        let mut capture = Capture::new(100);
        capture.push(b"ok\n");
        assert_eq!(capture.finish(), ("ok\n".to_string(), false));
    }

    #[test]
    fn tail_keeps_the_last_characters() {
        let mut tail = Tail::new(5);
        tail.push("abc");
        tail.push("一二三四");
        assert_eq!(tail.text(), "c一二三四");
        tail.push("");
        assert_eq!(tail.text(), "c一二三四");
    }
}
