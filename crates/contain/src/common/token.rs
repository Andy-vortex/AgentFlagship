//! The environment token that marks an attempt's processes, and the one-time key a Linux shim
//! proves itself with (design 2.0, 2.0.1, 2.2.1).

use std::fmt;
use std::io;

/// Carries the attempt's [`Token`] to the executor and every descendant (design 2.0). The only
/// kernel variable allowed into a worker environment (2.0.1), and only through the worker's patch.
pub const TOKEN_ENV: &str = "AGENT_OFFICE_CONTAIN_TOKEN";
/// The kernel's control socket address, for the Linux shim only (2.2.1). A control variable: the
/// shim removes it before starting the CLI.
pub const SHIM_ADDR_ENV: &str = "AGENT_OFFICE_SHIM_ADDR";
/// The shim's one-time [`ShimKey`] (2.2.1). A control variable: the shim removes it before starting
/// the CLI.
pub const SHIM_KEY_ENV: &str = "AGENT_OFFICE_SHIM_KEY";
/// The variables the shim removes from the CLI's environment (2.0.1).
pub const CONTROL_ENV_KEYS: [&str; 2] = [SHIM_ADDR_ENV, SHIM_KEY_ENV];

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(format!("random source: {e}")))?;
    Ok(bytes)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// A 128-bit random token, one per attempt (design 2.0). Written as 32 lowercase hex digits. It
/// grants nothing: it only lets the kernel recognise processes it sent out (2.0.1, 6).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Token([u8; 16]);

impl Token {
    /// A fresh token from the operating system's random source.
    pub fn generate() -> io::Result<Self> {
        Ok(Self(random()?))
    }

    /// Parses the 32-hex-digit form (as found in an environment); `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        from_hex(text).map(Self)
    }

    /// The 32-hex-digit form, as put into [`TOKEN_ENV`].
    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }

    /// The `NAME=value` entry this token appears as in an environment block.
    pub fn env_entry(&self) -> String {
        format!("{TOKEN_ENV}={}", self.to_hex())
    }

    /// Finds the token in raw environment entries (`NAME=value`, as read from another process).
    /// Returns the value if [`TOKEN_ENV`] is present and well formed.
    pub fn find_in_environ<'a>(entries: impl IntoIterator<Item = &'a [u8]>) -> Option<Self> {
        let prefix = format!("{TOKEN_ENV}=");
        entries.into_iter().find_map(|entry| {
            let value = entry.strip_prefix(prefix.as_bytes())?;
            std::str::from_utf8(value).ok().and_then(Self::parse)
        })
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token({})", self.to_hex())
    }
}

/// A 256-bit one-time key for one Linux shim (2.2.1), passed in [`SHIM_KEY_ENV`] as 64 lowercase
/// hex digits. `Debug` does not print it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ShimKey([u8; 32]);

impl ShimKey {
    pub fn generate() -> io::Result<Self> {
        Ok(Self(random()?))
    }

    pub fn parse(text: &str) -> Option<Self> {
        from_hex(text).map(Self)
    }

    pub fn to_hex(&self) -> String {
        to_hex(&self.0)
    }

    /// Compares without an early exit, so the time taken does not tell how many bytes matched.
    pub fn matches(&self, other: &ShimKey) -> bool {
        self.0.iter().zip(other.0.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }
}

impl fmt::Debug for ShimKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ShimKey(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_hex_and_round_trip() {
        let a = Token::generate().unwrap();
        let b = Token::generate().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.to_hex().len(), 32);
        assert_eq!(Token::parse(&a.to_hex()), Some(a));
        assert_eq!(Token::parse("ABCDEF0123456789abcdef0123456789"), None, "upper case is not the written form");
        assert_eq!(Token::parse("abc"), None);
        assert_eq!(a.env_entry(), format!("AGENT_OFFICE_CONTAIN_TOKEN={a}"));
    }

    #[test]
    fn the_token_is_found_in_raw_environment_entries() {
        let token = Token::generate().unwrap();
        let entry = token.env_entry();
        let env: Vec<&[u8]> = vec![b"PATH=/bin", entry.as_bytes(), b"HOME=/h"];
        assert_eq!(Token::find_in_environ(env), Some(token));
        let other: Vec<&[u8]> = vec![b"AGENT_OFFICE_CONTAIN_TOKEN=nothex", b"X_AGENT_OFFICE_CONTAIN_TOKEN=00"];
        assert_eq!(Token::find_in_environ(other), None);
        // A malformed earlier entry (e.g. an argv item in macOS KERN_PROCARGS2) must not shadow a
        // later well-formed environment entry.
        let shadowed: Vec<&[u8]> = vec![b"AGENT_OFFICE_CONTAIN_TOKEN=bad", b"AGENT_OFFICE_CONTAIN_TOKEN=\xff", entry.as_bytes()];
        assert_eq!(Token::find_in_environ(shadowed), Some(token));
    }

    #[test]
    fn shim_keys_compare_whole_and_hide_in_debug() {
        let k = ShimKey::generate().unwrap();
        assert_eq!(k.to_hex().len(), 64);
        let same = ShimKey::parse(&k.to_hex()).unwrap();
        assert!(k.matches(&same));
        assert!(!k.matches(&ShimKey::generate().unwrap()));
        assert_eq!(format!("{k:?}"), "ShimKey(..)");
    }
}
