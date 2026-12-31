//! The control protocol between the kernel and a Linux shim (design 2.2, 2.2.1): one JSON object
//! per line, at most [`MAX_MESSAGE`] bytes per line including the newline. The shim side reads and
//! writes it with blocking IO; the kernel side may use these types with any IO.
//!
//! Order: the shim connects and sends [`ShimMessage::Hello`]; the kernel answers
//! [`KernelMessage::Go`] (or [`KernelMessage::Refused`] and closes); only then does the shim start
//! the CLI. Afterwards the shim reports [`ShimMessage::Exited`] once when the CLI exits and answers
//! each request in order: `list` with `members`, `signal`/`kill-tree` with `signalled`, `exit` with
//! `bye` (then it leaves).

use std::io::{self, BufRead, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::identity::{Identity, Pid};

/// The protocol version a shim announces in `hello`. The kernel refuses any other version: shim
/// and kernel are the same binary, so a mismatch means a stale binary is running. Version 1 had
/// no `version` field (it reads as 1) and a `bye` without `drained`/`remaining`.
pub const PROTOCOL_VERSION: u32 = 2;

fn version_one() -> u32 {
    1
}

fn drained_unknown() -> bool {
    false
}

/// Upper bound of one line, newline included (2.2.1: "消息不超过 64 KiB").
pub const MAX_MESSAGE: usize = 64 * 1024;

/// A signal for every member of a shim's subtree. The shim maps it: `Polite` → `SIGTERM`,
/// `Forced` → `SIGKILL`, `Pause` → `SIGSTOP`, `Resume` → `SIGCONT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TreeSignal {
    Polite,
    Forced,
    Pause,
    Resume,
}

/// Shim → kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ShimMessage {
    /// First message: the key from [`super::SHIM_KEY_ENV`] (hex), the shim's own pid and
    /// [`PROTOCOL_VERSION`].
    Hello {
        key: String,
        pid: Pid,
        #[serde(default = "version_one")]
        version: u32,
    },
    /// The CLI exited (sent once). `code` when it exited, `signal` when a signal ended it.
    Exited { code: Option<i32>, signal: Option<i32> },
    /// Answer to `list`: the live members of the shim's subtree, shim excluded. `complete` is
    /// false when some of the process table could not be read or the list was cut to fit
    /// [`MAX_MESSAGE`]; the kernel then must not treat an empty list as "confirmed".
    Members { members: Vec<Identity>, complete: bool },
    /// Answer to `signal` and `kill-tree`: how many members were signalled after their identity
    /// was checked, and how many could not be (permission, or an identity that changed).
    Signalled { signalled: u32, failed: u32 },
    /// Answer to `exit`, sent right before the shim exits with `code`. `drained` is true only when
    /// the shim saw its subtree empty (and the process table whole) before leaving; otherwise
    /// `remaining` is the number of members still alive after [`super::SHIM_DRAIN_LIMIT`] (at
    /// least 1 when that could not be told), and the kernel must treat the tree as **not** confirmed dead. `unseen`: nobody
    /// was seen at the end, and it could not be confirmed that nobody is there; `remaining` counts nobody then.
    Bye {
        code: i32,
        #[serde(default = "drained_unknown")]
        drained: bool,
        #[serde(default)]
        remaining: u32,
        #[serde(default)]
        unseen: bool,
    },
}

/// Kernel → shim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum KernelMessage {
    /// Authentication passed; the shim may start the CLI.
    Go,
    /// Authentication failed; the kernel closes the connection after this.
    Refused { reason: String },
    /// List the subtree.
    List,
    /// Signal every member of the subtree.
    Signal { signal: TreeSignal },
    /// Kill the subtree (`SIGKILL` through pidfd after an identity check, 2.2).
    KillTree,
    /// Kill the subtree, wait for it to be empty (at most [`super::SHIM_DRAIN_LIMIT`]), answer
    /// `bye` and exit with the CLI's code (128 + signal when a signal ended it).
    Exit,
}

impl ShimMessage {
    /// `left`: how many were seen at the end of a drain, `None` when the subtree is confirmed to be empty.
    pub fn bye(code: i32, left: Option<usize>) -> Self {
        let remaining = left.map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX).max(1));
        ShimMessage::Bye { code, drained: left.is_none(), remaining, unseen: left == Some(0) }
    }

    /// A `members` answer that fits [`MAX_MESSAGE`]: members past the limit are dropped and
    /// `complete` turns false.
    pub fn members_capped(mut members: Vec<Identity>, complete: bool) -> Self {
        // Generous upper bound of one member's JSON: {"pid":4294967295,"start":18446744073709551615},
        const PER_MEMBER: usize = 50;
        let room = (MAX_MESSAGE - 128) / PER_MEMBER;
        let cut = members.len() > room;
        members.truncate(room);
        ShimMessage::Members { members, complete: complete && !cut }
    }
}

/// Writes one message as a line and flushes.
pub fn write_message<T: Serialize>(out: &mut impl Write, message: &T) -> io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
    line.push(b'\n');
    if line.len() > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "control message too long"));
    }
    out.write_all(&line)?;
    out.flush()
}

/// Reads one message. `Ok(None)` at a clean end of file (nothing pending). A line longer than
/// [`MAX_MESSAGE`], a partial last line or one that does not parse is `InvalidData`.
pub fn read_message<T: DeserializeOwned>(input: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = Vec::new();
    let n = BufRead::read_until(&mut Read::take(&mut *input, MAX_MESSAGE as u64), b'\n', &mut line)?;
    if n == 0 {
        return Ok(None);
    }
    decode_line(&line).map(Some)
}

/// Parses one line (with or without its newline). Used by readers that split lines themselves.
pub fn decode_line<T: DeserializeOwned>(line: &[u8]) -> io::Result<T> {
    let Some(body) = line.strip_suffix(b"\n") else {
        let why = if line.len() >= MAX_MESSAGE { "control message too long" } else { "control message cut off" };
        return Err(io::Error::new(io::ErrorKind::InvalidData, why));
    };
    serde_json::from_slice(body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::StartTime;
    use std::io::Cursor;

    #[test]
    fn messages_round_trip_one_per_line() {
        let mut buf = Vec::new();
        let sent = [
            ShimMessage::Hello { key: "ab".into(), pid: 7, version: PROTOCOL_VERSION },
            ShimMessage::Exited { code: Some(3), signal: None },
            ShimMessage::Members { members: vec![Identity::new(9, StartTime(11))], complete: true },
            ShimMessage::Signalled { signalled: 2, failed: 0 },
            ShimMessage::Bye { code: 3, drained: false, remaining: 2, unseen: false },
            ShimMessage::Bye { code: 3, drained: false, remaining: 1, unseen: true },
        ];
        for m in &sent {
            write_message(&mut buf, m).unwrap();
        }
        assert_eq!(buf.iter().filter(|&&b| b == b'\n').count(), sent.len());
        assert!(String::from_utf8_lossy(&buf).starts_with(r#"{"type":"hello","key":"ab","pid":7,"version":2}"#));
        let mut input = Cursor::new(buf);
        for m in &sent {
            assert_eq!(read_message::<ShimMessage>(&mut input).unwrap().as_ref(), Some(m));
        }
        assert_eq!(read_message::<ShimMessage>(&mut input).unwrap(), None);
    }

    #[test]
    fn version_one_messages_read_as_version_one_and_not_drained() {
        let hello: ShimMessage = decode_line(b"{\"type\":\"hello\",\"key\":\"ab\",\"pid\":7}\n").unwrap();
        assert_eq!(hello, ShimMessage::Hello { key: "ab".into(), pid: 7, version: 1 });
        let bye: ShimMessage = decode_line(b"{\"type\":\"bye\",\"code\":0}\n").unwrap();
        assert_eq!(
            bye,
            ShimMessage::Bye { code: 0, drained: false, remaining: 0, unseen: false },
            "an old bye never claims a drained tree"
        );
    }

    #[test]
    fn a_bye_tells_a_survivor_from_nobody_seen() {
        assert_eq!(ShimMessage::bye(3, None), ShimMessage::Bye { code: 3, drained: true, remaining: 0, unseen: false });
        assert_eq!(ShimMessage::bye(3, Some(2)), ShimMessage::Bye { code: 3, drained: false, remaining: 2, unseen: false });
        assert_eq!(ShimMessage::bye(3, Some(1)), ShimMessage::Bye { code: 3, drained: false, remaining: 1, unseen: false });
        assert_eq!(ShimMessage::bye(3, Some(0)), ShimMessage::Bye { code: 3, drained: false, remaining: 1, unseen: true });
    }

    #[test]
    fn kernel_messages_use_the_design_names() {
        let line = |m: &KernelMessage| serde_json::to_string(m).unwrap();
        assert_eq!(line(&KernelMessage::Go), r#"{"type":"go"}"#);
        assert_eq!(line(&KernelMessage::KillTree), r#"{"type":"kill-tree"}"#);
        assert_eq!(line(&KernelMessage::Signal { signal: TreeSignal::Pause }), r#"{"type":"signal","signal":"pause"}"#);
        assert_eq!(line(&KernelMessage::Exit), r#"{"type":"exit"}"#);
    }

    #[test]
    fn overlong_cut_off_and_garbled_lines_are_invalid_data() {
        let long = vec![b'x'; MAX_MESSAGE + 10];
        let err = read_message::<KernelMessage>(&mut Cursor::new(long)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let err = read_message::<KernelMessage>(&mut Cursor::new(br#"{"type":"go"}"#.to_vec())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "no newline at end of file");
        let err = read_message::<KernelMessage>(&mut Cursor::new(b"{\"type\":\"nope\"}\n".to_vec())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_huge_member_list_is_cut_to_fit_and_marked_incomplete() {
        let many: Vec<Identity> = (0..10_000).map(|i| Identity::new(u32::MAX - i, StartTime(u64::MAX - i as u64))).collect();
        let msg = ShimMessage::members_capped(many, true);
        let mut buf = Vec::new();
        write_message(&mut buf, &msg).expect("fits");
        assert!(matches!(msg, ShimMessage::Members { complete: false, .. }));
        let small = ShimMessage::members_capped(vec![Identity::new(1, StartTime(1))], true);
        assert!(matches!(small, ShimMessage::Members { complete: true, .. }));
    }
}
