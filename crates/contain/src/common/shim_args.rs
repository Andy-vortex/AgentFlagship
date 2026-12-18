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

/// How the CLI behind a POSIX shim is connected. The mode word on the command line is `pty` for
/// [`ShimStdio::Terminal`] and `pipe` for [`ShimStdio::Pipes`].
///
/// A separate type from [`ShimMode`] (which only knows `pty`) so that code matching on
/// `ShimMode` keeps compiling; the Windows shim keeps using [`ShimArgs::parse`] and refuses
/// `pipe` (on Windows the process layer is contained by Jobs, no shim).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShimStdio {
    /// The shim is the session leader on a pseudoterminal (the executor terminal, design 2.2).
    Terminal,
    /// The shim was started with ordinary pipes (the process layer: planning, review, checks).
    /// After starting the CLI the shim points its own standard descriptors at `/dev/null`, so the
    /// caller sees end of file on the pipes when the CLI's tree closes them, not when the shim
    /// leaves. The caller must start the shim as the leader of a new process group
    /// (`process_group(0)`); the shim refuses to start the CLI otherwise.
    Pipes,
}

impl ShimStdio {
    pub fn as_str(self) -> &'static str {
        match self {
            ShimStdio::Terminal => ShimMode::Pty.as_str(),
            ShimStdio::Pipes => "pipe",
        }
    }
}

/// A POSIX shim command line: [`ShimArgs`] plus how the CLI's standard descriptors are connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShimLine {
    pub stdio: ShimStdio,
    pub token: Token,
    pub program: OsString,
    pub args: Vec<OsString>,
}

impl ShimLine {
    /// Like [`ShimArgs::parse`], also accepting the mode word `pipe`.
    pub fn parse(argv: &[OsString]) -> Option<Result<ShimLine, String>> {
        let (first, rest) = argv.split_first()?;
        if first != SHIM_FLAG {
            return None;
        }
        let pipes = rest.first().is_some_and(|m| m == ShimStdio::Pipes.as_str());
        let mut owned = rest.to_vec();
        if pipes {
            owned[0] = ShimMode::Pty.as_str().into();
        }
        Some(ShimArgs::parse_rest(&owned).map(|a| ShimLine {
            stdio: if pipes { ShimStdio::Pipes } else { ShimStdio::Terminal },
            token: a.token,
            program: a.program,
            args: a.args,
        }))
    }

    /// The arguments to start the kernel binary with (everything after the program name).
    pub fn to_args(&self) -> Vec<OsString> {
        let mut out: Vec<OsString> =
            vec![SHIM_FLAG.into(), self.stdio.as_str().into(), self.token.to_hex().into(), "--".into(), self.program.clone()];
        out.extend(self.args.iter().cloned());
        out
    }
}

impl From<ShimArgs> for ShimLine {
    fn from(a: ShimArgs) -> Self {
        let ShimMode::Pty = a.mode;
        ShimLine { stdio: ShimStdio::Terminal, token: a.token, program: a.program, args: a.args }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_pipe_mode_is_a_shim_line_but_not_shim_args() {
        let token = Token::generate().unwrap();
        let line = ShimLine { stdio: ShimStdio::Pipes, token, program: "codex".into(), args: os(&["exec", "x"]) };
        let argv = line.to_args();
        assert_eq!(argv[1], "pipe");
        assert_eq!(ShimLine::parse(&argv), Some(Ok(line)));
        assert!(matches!(ShimArgs::parse(&argv), Some(Err(_))), "the Windows parser refuses pipe");
        let pty = ShimArgs { mode: ShimMode::Pty, token, program: "sh".into(), args: vec![] };
        assert_eq!(ShimLine::parse(&pty.to_args()), Some(Ok(ShimLine::from(pty))));
        assert_eq!(ShimLine::parse(&os(&["--x"])), None);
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
