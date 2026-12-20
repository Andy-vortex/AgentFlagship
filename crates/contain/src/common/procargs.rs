//! The layout of a macOS `sysctl(KERN_PROCARGS2)` buffer (used by `crate::macos`; kept here as a
//! pure function so every platform tests it).
//!
//! Layout: `argc` (native `i32`), the exec path, NUL padding, `argc` argument strings, the
//! environment strings, then more NUL-separated strings (Apple's "apple" strings). Telling the
//! padding apart from an **empty** `argv[0]` is not possible from the buffer alone, so counting
//! `argc` strings after skipping empty ones can shift by one and swallow the first environment
//! entry (found in review). [`procargs_strings`] therefore does not try to cut the arguments off:
//! it returns every non-empty string after the exec path, and callers look only for `NAME=`
//! entries (the containment token). An argument that is exactly `NAME=value` is then taken for an
//! environment entry; for the token that only lets a process claim to be ours, which design 6
//! already accepts.

/// `argc` and every non-empty string after the exec path; `None` when the buffer is too short to
/// hold `argc`.
pub fn procargs_strings(buf: &[u8]) -> Option<(usize, Vec<Vec<u8>>)> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?).max(0) as usize;
    let mut fields = buf[4..].split(|&b| b == 0);
    fields.next()?; // exec path
    Some((argc, fields.filter(|f| !f.is_empty()).map(<[u8]>::to_vec).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::Token;

    fn buffer(argc: i32, rest: &[u8]) -> Vec<u8> {
        let mut buf = argc.to_ne_bytes().to_vec();
        buf.extend_from_slice(rest);
        buf
    }

    /// The parser before the review: skip empty strings after the exec path, then `argc` strings.
    fn old_environment(buf: &[u8]) -> Vec<Vec<u8>> {
        let argc = i32::from_ne_bytes(buf[..4].try_into().unwrap()) as usize;
        let mut fields = buf[4..].split(|&b| b == 0);
        fields.next();
        let mut rest = fields.skip_while(|f| f.is_empty());
        rest.by_ref().take(argc).for_each(drop);
        rest.take_while(|f| !f.is_empty()).map(<[u8]>::to_vec).collect()
    }

    #[test]
    fn an_empty_argv0_hid_the_first_environment_entry_and_no_longer_does() {
        let token = Token::generate().unwrap();
        let env = token.env_entry();
        // argv = ["", "30"], environment = [token, B=2].
        let mut rest = b"/bin/sleep\0\0\0\0\0\x0030\0".to_vec();
        rest.extend_from_slice(env.as_bytes());
        rest.extend_from_slice(b"\0B=2\0\0executable_path=/bin/sleep\0");
        let buf = buffer(2, &rest);
        let old = old_environment(&buf);
        assert!(!old.iter().any(|e| e == env.as_bytes()), "the old parser lost the token: {old:?}");

        let (argc, strings) = procargs_strings(&buf).unwrap();
        assert_eq!(argc, 2);
        assert_eq!(Token::find_in_environ(strings.iter().map(Vec::as_slice)), Some(token));
    }

    #[test]
    fn an_ordinary_buffer_and_a_short_one() {
        let buf = buffer(2, b"/bin/sleep\0\0\0\0/bin/sleep\x0030\0A=1\0B=2\0\0junk\0");
        let (_, strings) = procargs_strings(&buf).unwrap();
        assert_eq!(strings, [b"/bin/sleep".to_vec(), b"30".to_vec(), b"A=1".to_vec(), b"B=2".to_vec(), b"junk".to_vec()]);
        assert_eq!(procargs_strings(&[1, 0]), None);
    }
}
