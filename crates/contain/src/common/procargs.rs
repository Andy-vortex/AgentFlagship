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

use std::io;

use super::token::Token;

/// Whether the buffer goes on after the arguments. With System Integrity Protection on, macOS
/// answers successfully for its own programs but cuts the buffer off right there (xnu
/// `sysctl_procargsx`, `omit_env_vars`). A whole buffer always goes on: even with an empty
/// environment Apple's strings follow.
///
/// Counts exactly like the system does when it cuts: the exec path with all NULs after it is the
/// first string (an empty `argv[0]` disappears in that padding), then `argc` more.
fn goes_on_after_the_arguments(buf: &[u8]) -> bool {
    let Some((argc, strings)) = buf.split_first_chunk::<4>() else { return false };
    let string = |from: &[u8]| from.iter().position(|&b| b == 0).map_or(from.len(), |nul| nul + 1);
    let mut rest = &strings[string(strings)..];
    rest = &rest[rest.iter().take_while(|&&b| b == 0).count()..];
    for _ in 0..i32::from_ne_bytes(*argc).max(0) {
        rest = &rest[string(rest)..];
    }
    !rest.is_empty()
}

/// The containment token in the environment; `None` when there is an environment and it holds none.
/// An environment the system left out is an error (`PermissionDenied`), like one it refuses to
/// give: that the token is not there then means nothing.
pub fn token_in(buf: &[u8]) -> io::Result<Option<Token>> {
    let Some((_, strings)) = procargs_strings(buf) else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "process arguments cut off"));
    };
    if let Some(token) = Token::find_in_environ(strings.iter().map(Vec::as_slice)) {
        return Ok(Some(token));
    }
    if !goes_on_after_the_arguments(buf) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the system withholds the environment of this program"));
    }
    Ok(None)
}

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

    #[test]
    fn an_environment_left_out_is_an_error_and_not_an_environment_without_the_token() {
        // What macOS gives for its own `/bin/sleep 30` with System Integrity Protection on.
        for withheld in [
            buffer(2, b"/bin/sleep\0\0\0\0/bin/sleep\x0030\0"),
            buffer(3, b"/bin/sleep\0\0\0\0/bin/sleep\0\x0030\0"), // an empty argument in between
            buffer(1, b"/bin/cat\0\0/bin/cat\0"),
            buffer(0, b"/bin/cat\0\0"),
            // An empty argv[0]: the system counts one string too few and lets one variable through.
            buffer(2, b"/bin/sleep\0\0\0\0\x0030\0A=1\0"),
        ] {
            let err = token_in(&withheld).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{withheld:?}");
        }
        assert_eq!(token_in(&[1, 0]).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn an_environment_that_was_given_is_read_also_when_it_is_empty() {
        let given = buffer(2, b"/bin/sleep\0\0\0\0/bin/sleep\x0030\0A=1\0\0ptr_munge=\0");
        assert_eq!(token_in(&given).unwrap(), None);
        let empty = buffer(2, b"/bin/sleep\0\0\0\0/bin/sleep\x0030\0\0ptr_munge=\0");
        assert_eq!(token_in(&empty).unwrap(), None);
    }

    #[test]
    fn a_token_that_is_there_counts_even_if_the_rest_was_left_out() {
        // The one variable an empty argv[0] lets through.
        let token = Token::generate().unwrap();
        let mut rest = b"/bin/sleep\0\0\0\0\x0030\0".to_vec();
        rest.extend_from_slice(token.env_entry().as_bytes());
        rest.push(0);
        assert_eq!(token_in(&buffer(2, &rest)).unwrap(), Some(token));
    }
}
