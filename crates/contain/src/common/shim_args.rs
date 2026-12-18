//! The hidden shim command line (design 2.0):
//! `agentflagship-kernel --contain-shim <mode> <token> -- <program> <args…>`.
//!
//! The kernel builds it with [`ShimArgs::to_args`] when it starts a shim; `main` hands its own
//! arguments to [`ShimArgs::parse`] first thing and, on `Some`, runs the platform shim instead of
//! the kernel. Arguments are `OsString`s throughout so the CLI's own arguments pass unchanged.

use std::ffi::{OsStr, OsString};

use super::token::Token;

/// The first argument that turns the kernel binary into a shim.
pub const SHIM_FLAG: &str = "--contain-shim";

/// Shim exit code when it could not set up containment (not in a Job within 10 s on Windows; no
/// connection or no `go` from the kernel on Linux) and therefore never started the CLI (2.1,
/// 2.2.1). Also used for an unusable shim command line.
pub const SHIM_SETUP_FAILED: i32 = 125;

/// Linux shim exit code after it saw the kernel's control connection end (end of file or error),
/// killed its subtree and left (2.2.1, "Linux 上的 kill-on-close").
pub const SHIM_KERNEL_GONE: i32 = 137;

/// What the shim stands in front of. Only terminals use a shim (2.0); the mode keeps the command
/// line open for later uses without changing its shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShimMode {
    /// The executor CLI on a pseudoterminal.
    Pty,
}

impl ShimMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ShimMode::Pty => "pty",
        }
    }

    pub fn parse(text: &OsStr) -> Option<Self> {
        match text.to_str()? {
            "pty" => Some(ShimMode::Pty),
            _ => None,
        }
    }
}

/// A parsed shim command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShimArgs {
    pub mode: ShimMode,
    /// The attempt's token; the shim puts it into the CLI's environment as
    /// [`super::TOKEN_ENV`] (it normally is there already).
    pub token: Token,
    pub program: OsString,
    pub args: Vec<OsString>,
}

impl ShimArgs {
    /// `None` when `argv` (the process arguments without the program name) is not a shim command
    /// line, that is, its first element is not [`SHIM_FLAG`]. `Some(Err(reason))` when it is one
    /// but malformed; the shim then exits with [`SHIM_SETUP_FAILED`].
    pub fn parse(argv: &[OsString]) -> Option<Result<ShimArgs, String>> {
        let (first, rest) = argv.split_first()?;
        if first != SHIM_FLAG {
            return None;
        }
        Some(Self::parse_rest(rest))
    }

    fn parse_rest(rest: &[OsString]) -> Result<ShimArgs, String> {
        let [mode, token, sep, program, args @ ..] = rest else {
            return Err(format!("usage: {SHIM_FLAG} <mode> <token> -- <program> [args...]"));
        };
        let mode = ShimMode::parse(mode).ok_or_else(|| format!("unknown shim mode {mode:?}"))?;
        let token = token.to_str().and_then(Token::parse).ok_or("malformed token")?;
        if sep != "--" {
            return Err(format!("expected -- before the program, found {sep:?}"));
        }
        if program.is_empty() {
            return Err("empty program".into());
        }
        Ok(ShimArgs { mode, token, program: program.clone(), args: args.to_vec() })
    }

    /// The arguments to start the kernel binary with (everything after the program name).
    pub fn to_args(&self) -> Vec<OsString> {
        let mut out: Vec<OsString> =
            vec![SHIM_FLAG.into(), self.mode.as_str().into(), self.token.to_hex().into(), "--".into(), self.program.clone()];
        out.extend(self.args.iter().cloned());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_shim_command_line_round_trips_with_the_clis_own_arguments() {
        let token = Token::generate().unwrap();
        let args = ShimArgs { mode: ShimMode::Pty, token, program: "claude".into(), args: os(&["--", "-p", "--contain-shim", "x y"]) };
        let line = args.to_args();
        assert_eq!(line[0], SHIM_FLAG);
        assert_eq!(ShimArgs::parse(&line), Some(Ok(args)));
    }

    #[test]
    fn other_command_lines_are_not_shims_and_bad_ones_are_errors() {
        assert_eq!(ShimArgs::parse(&[]), None);
        assert_eq!(ShimArgs::parse(&os(&["--mcp-stdio"])), None);
        assert_eq!(ShimArgs::parse(&os(&["serve", SHIM_FLAG])), None, "only the first argument counts");
        let token = Token::generate().unwrap().to_hex();
        for bad in [
            os(&[SHIM_FLAG]),
            os(&[SHIM_FLAG, "pty", &token, "--"]),
            os(&[SHIM_FLAG, "tty", &token, "--", "sh"]),
            os(&[SHIM_FLAG, "pty", "nothex", "--", "sh"]),
            os(&[SHIM_FLAG, "pty", &token, "sh", "x"]),
            os(&[SHIM_FLAG, "pty", &token, "--", ""]),
        ] {
            assert!(matches!(ShimArgs::parse(&bad), Some(Err(_))), "{bad:?}");
        }
    }
}
