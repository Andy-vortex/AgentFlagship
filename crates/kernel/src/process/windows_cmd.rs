//! The one way a `.cmd`/`.bat` file is started on Windows (audit item P1-10, platforms.md
//! "Starting programs"): `cmd.exe /d /v:off /s /c "<line>"` with a line built here, never from
//! user text joined by hand. Pure functions, tested on every system.
//!
//! - `/d` skips AutoRun commands from the registry, `/v:off` keeps delayed expansion (`!x!`) off,
//!   `/s /c` makes cmd strip exactly the outer pair of quotes and run the rest.
//! - The batch file and every argument are put in double quotes. Inside quotes cmd treats
//!   `& | < > ^ ( )` as text. A run of backslashes before a closing quote is doubled, so a
//!   program that parses its command line with the C runtime rules sees the same text.
//! - What cannot be made safe is refused with an error instead of guessed: `"` (cmd has no
//!   escape for it inside quotes), `%` (expanded even inside quotes), `!` (expanded if the batch
//!   file turns delayed expansion on), line breaks and other control characters (end the command).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteError {
    pub argument: String,
    pub reason: &'static str,
}

impl std::fmt::Display for QuoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "参数无法安全地交给 cmd.exe（{}）: {}", self.reason, self.argument)
    }
}

fn check(text: &str) -> Result<(), QuoteError> {
    let refuse = |reason| Err(QuoteError { argument: text.chars().take(80).collect(), reason });
    for c in text.chars() {
        match c {
            '"' => return refuse("含有双引号"),
            '%' => return refuse("含有 %"),
            '!' => return refuse("含有 !"),
            '\r' | '\n' => return refuse("含有换行"),
            c if (c as u32) < 0x20 && c != '\t' => return refuse("含有控制字符"),
            _ => {}
        }
    }
    Ok(())
}

/// One argument in double quotes, trailing backslashes doubled.
pub fn quote(text: &str) -> Result<String, QuoteError> {
    check(text)?;
    let trailing = text.chars().rev().take_while(|c| *c == '\\').count();
    let mut out = String::with_capacity(text.len() + trailing + 2);
    out.push('"');
    out.push_str(text);
    out.extend(std::iter::repeat_n('\\', trailing));
    out.push('"');
    Ok(out)
}

/// The text after `cmd.exe`: switches and the quoted command.
pub fn command_line(batch_file: &str, args: &[String]) -> Result<String, QuoteError> {
    let mut parts = vec![quote(batch_file)?];
    for arg in args {
        parts.push(quote(arg)?);
    }
    Ok(format!("/d /v:off /s /c \"{}\"", parts.join(" ")))
}

/// `%SystemRoot%\System32\cmd.exe` (not `%ComSpec%`, which the user's environment can point
/// anywhere).
pub fn cmd_exe(system_root: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    let root = system_root.filter(|r| !r.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    root.join("System32").join("cmd.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_of_quoting() {
        let ok: &[(&str, &str)] = &[
            ("", "\"\""),
            ("plain", "\"plain\""),
            ("with space", "\"with space\""),
            ("a&b|c<d>e^f(g)", "\"a&b|c<d>e^f(g)\""),
            ("C:\\dir\\", "\"C:\\dir\\\\\""),
            ("C:\\dir\\\\", "\"C:\\dir\\\\\\\\\""),
            ("mid\\dle", "\"mid\\dle\""),
            ("tab\there", "\"tab\there\""),
            ("中文 参数", "\"中文 参数\""),
            ("--flag=value", "\"--flag=value\""),
        ];
        for (input, expected) in ok {
            assert_eq!(quote(input).as_deref(), Ok(*expected), "{input}");
        }
        for bad in ["say \"hi\"", "%PATH%", "50%", "wow!", "line\nbreak", "cr\rx", "nul\0", "bell\u{7}"] {
            assert!(quote(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn whole_command_lines() {
        let args = vec!["install".to_string(), "-g".to_string(), "@scope/pkg".to_string()];
        assert_eq!(
            command_line("C:\\Program Files\\nodejs\\npm.cmd", &args).unwrap(),
            "/d /v:off /s /c \"\"C:\\Program Files\\nodejs\\npm.cmd\" \"install\" \"-g\" \"@scope/pkg\"\""
        );
        assert_eq!(command_line("C:\\a.bat", &[]).unwrap(), "/d /v:off /s /c \"\"C:\\a.bat\"\"");
        let refused = command_line("C:\\a.bat", &["ok".into(), "100%".into()]).unwrap_err();
        assert_eq!(refused.argument, "100%");
        assert!(command_line("C:\\%x%\\a.bat", &[]).is_err(), "the batch path is checked too");
    }

    #[test]
    fn cmd_comes_from_system_root() {
        let path = cmd_exe(Some(std::ffi::OsStr::new("D:\\Win")));
        assert!(path.ends_with("cmd.exe"));
        assert!(path.to_string_lossy().starts_with("D:\\Win"));
        assert!(cmd_exe(None).to_string_lossy().starts_with("C:\\Windows"));
    }
}
