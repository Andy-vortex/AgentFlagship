//! Command-line length budgets and pre-flight checks (O3-F1, O3-F2a).
//!
//! Pure functions, compiled and unit-tested on every platform.
//!
//! ## What each system limits
//!
//! On Windows, `CreateProcessW` enforces a fixed UTF-16 code-unit cap on `lpCommandLine`
//! (32,767 units including the terminating NUL). On Linux one argument may have 128 KiB
//! ([`LINUX_ARG_MAX_BYTES`]), which a prompt reaches first, so that is checked before the start.
//! The caps on all arguments together (Linux: by the stack limit; macOS: `ARG_MAX`) count the
//! environment too and vary; they are not pre-checked but recognised as `E2BIG` from the system.
//!
//! ## Why the worker terminal path uses the `CreateProcessW` limit (not `cmd.exe`)
//!
//! On Windows, npm-installed CLIs often expose a `.cmd` wrapper. In the worker terminal path
//! (`pty.rs:390-397`), `process::launch_for` (`process/mod.rs:607-611`) delegates to
//! `resolve::launch_for` (`process/resolve.rs:193-216`): a standard npm `.cmd` shim is resolved
//! into `Launch::Node { node, script }` and started directly as `node <script> ...`, while any
//! other `.cmd`/`.bat` (`Launch::Batch`) is refused outright at `pty.rs:394-396` and never
//! launched through `cmd.exe /c`. Thus every worker terminal spawn goes through `CreateProcessW`
//! directly (or via the containment shim exe).

//! ## `std::process::Command` vs `portable-pty` quoting on Windows
//!
//! Empirically verified (`tests::std_command_line_units_match_the_os`):
//! - Rust's `std::process::Command` quotes arguments identically to `portable-pty`, **except**
//!   that `std::process::Command` always wraps `argv[0]` (the program name) in a pair of double
//!   quotes (`+2` UTF-16 code units when the program path itself has no spaces or quotes; `+0`
//!   when the program path already requires quoting under `portable-pty` rules).
//! - Therefore `process/mod.rs` (`start_child`, which builds `std::process::Command`) uses
//!   [`check_windows_std`] / [`windows_std_command_line_units`], while `pty.rs` (`CommandBuilder`)
//!   keeps [`check_windows`] / [`windows_command_line_units`].
//! - Inside the Windows containment shim (`crates/contain/src/shim_windows.rs:78-79`), the second
//!   spawn uses `std::process::Command`, but its command line is a strict suffix of the first
//!   (`portable-pty`) command line after stripping the shim prefix
//!   `<kernel.exe> --contain-shim pty <32-hex> -- ` (`shim_args.rs:86-90`). The shim prefix alone
//!   is at least `1 + 1 + 14 + 1 + 3 + 1 + 32 + 1 + 2 + 1 = 57` UTF-16 code units (even excluding
//!   `<kernel.exe>`, the fixed tokens + spaces are 55 units), which is strictly greater than 2.
//!   Thus checking the first (shim) command line with [`check_windows`] already covers the second
//!   (`std::process::Command`) spawn.

/// Windows `CreateProcessW` `lpCommandLine` maximum length (UTF-16 code units, including the
/// terminating NUL).
///
/// Source: Microsoft Learn "CreateProcessW function (processthreadsapi.h)", `lpCommandLine`;
/// unverified against online docs locally, pinned empirically by
/// `tests::windows_os_limit_is_32767_units`.
pub const WINDOWS_COMMAND_LINE_MAX: usize = 32_767;

/// Kernel pre-flight budget on Windows: 767 UTF-16 code units below [`WINDOWS_COMMAND_LINE_MAX`].
///
/// Headroom rationale:
/// 1. `portable-pty` 0.9.0 (`src/cmdbuilder.rs:676`) calls `search_path` when the program is not
///    an absolute path, which may expand the executable path handed to `CreateProcessW`. Both
///    production paths already pass absolute paths (the kernel exe for the containment shim, or
///    the resolved path from `pty.rs:390-397`), and the headroom guards against edge cases.
/// 2. The second spawn inside the Windows containment shim (`crates/contain/src/shim_windows.rs:78-79`)
///    uses Rust's `std::process::Command`, which always wraps `argv[0]` in quotes (+2 units vs
///    `portable-pty` when `argv[0]` has no spaces/quotes), while quoting arguments identically
///    (verified empirically by `tests::std_command_line_units_match_the_os`).
/// 3. The second spawn's command line is a strict suffix of the first: the first is
///    `<kernel.exe> --contain-shim pty <32-hex> -- <program> <args...>`
///    (`containment.rs:487-493`, `crates/contain/src/common/shim_args.rs:86-90`), whose stripped
///    prefix is at least 57 UTF-16 code units (> 2). Taking the longer of the two therefore equals
///    checking the first (shim) command line when a shim is present, or the direct command line
///    otherwise (pinned by `tests::shim_line_is_the_longer_one`).
pub const WINDOWS_COMMAND_LINE_BUDGET: usize = 32_000;

/// The longest argument Linux takes, in bytes without its terminating NUL: `MAX_ARG_STRLEN` of
/// `include/uapi/linux/binfmts.h` is 32 pages including the NUL (`fs/exec.c`, `valid_arg_len`).
/// Counted with 4 KiB pages, the smallest there are; pinned against the running system by
/// `tests::linux_os_limit_of_one_argument`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const LINUX_ARG_MAX_BYTES: usize = 32 * 4096 - 1;

/// A command line the system does not take. Windows: the whole line in UTF-16 units against
/// [`WINDOWS_COMMAND_LINE_BUDGET`]. Linux: the longest argument in bytes against
/// [`LINUX_ARG_MAX_BYTES`]. A `limit` of 0: the system refused it and nothing was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong {
    pub units: usize,
    pub limit: usize,
}

impl TooLong {
    /// What was measured, in words.
    pub fn measured(&self) -> String {
        match self.limit {
            0 => "系统拒绝启动：命令行太长".into(),
            WINDOWS_COMMAND_LINE_BUDGET => format!("命令行长度 {} / 上限 {}（UTF-16 码元）", self.units, self.limit),
            _ => format!("最长的一个参数 {} / 上限 {}（字节）", self.units, self.limit),
        }
    }
}

/// Returns `Err(TooLong)` when one of the arguments (given by their lengths in bytes) is longer than
/// Linux takes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_linux(arg_bytes: impl IntoIterator<Item = usize>) -> Result<(), TooLong> {
    match arg_bytes.into_iter().max() {
        Some(units) if units > LINUX_ARG_MAX_BYTES => Err(TooLong { units, limit: LINUX_ARG_MAX_BYTES }),
        _ => Ok(()),
    }
}

/// UTF-16 code-unit length of a single argument when unconditionally wrapped in double quotes
/// (used for `argv[0]` by Rust's `std::process::Command` on Windows).
fn windows_quoted_units_always(arg: &str) -> usize {
    let units: Vec<u16> = arg.encode_utf16().collect();
    let mut count = 1; // opening '"'
    let mut i = 0;
    while i < units.len() {
        let mut num_backslashes = 0;
        while i < units.len() && units[i] == '\\' as u16 {
            i += 1;
            num_backslashes += 1;
        }
        if i == units.len() {
            count += num_backslashes * 2;
            break;
        } else if units[i] == '"' as u16 {
            count += num_backslashes * 2 + 1 + 1;
        } else {
            count += num_backslashes + 1;
        }
        i += 1;
    }
    count += 1; // closing '"'
    count
}

/// UTF-16 code-unit length of a single argument after quoting/escaping by the exact rules of
/// `portable-pty` 0.9.0 `CommandBuilder::append_quoted` (`src/cmdbuilder.rs:702-742`).
pub fn windows_quoted_units(arg: &str) -> usize {
    let units: Vec<u16> = arg.encode_utf16().collect();
    if !units.is_empty()
        && !units.iter().any(|&c| c == ' ' as u16 || c == '\t' as u16 || c == '\n' as u16 || c == '\x0b' as u16 || c == '"' as u16)
    {
        return units.len();
    }
    windows_quoted_units_always(arg)
}

/// UTF-16 code-unit length of the full command line built from `program` and `args` (program
/// quoted by the same rule, single ASCII space between arguments, plus the terminating NUL),
/// matching `portable-pty` 0.9.0 `CommandBuilder::cmdline` (`src/cmdbuilder.rs:668-697`).
pub fn windows_command_line_units(program: &str, args: &[&str]) -> usize {
    let mut total = windows_quoted_units(program);
    for arg in args {
        total += 1 + windows_quoted_units(arg);
    }
    total + 1 // terminating NUL
}

/// UTF-16 code-unit length of the full command line built by Rust's `std::process::Command` on
/// Windows: identical to [`windows_command_line_units`] for `args`, except `program` (`argv[0]`)
/// is always wrapped in a pair of double quotes (not double-quoted if it already needs quoting).
pub fn windows_std_command_line_units(program: &str, args: &[&str]) -> usize {
    let mut total = windows_quoted_units_always(program);
    for arg in args {
        total += 1 + windows_quoted_units(arg);
    }
    total + 1 // terminating NUL
}

/// Returns `Err(TooLong)` when `program` + `args` exceeds [`WINDOWS_COMMAND_LINE_BUDGET`] under
/// `portable-pty` quoting rules.
pub fn check_windows(program: &str, args: &[&str]) -> Result<(), TooLong> {
    let units = windows_command_line_units(program, args);
    if units > WINDOWS_COMMAND_LINE_BUDGET { Err(TooLong { units, limit: WINDOWS_COMMAND_LINE_BUDGET }) } else { Ok(()) }
}

/// Returns `Err(TooLong)` when `program` + `args` exceeds [`WINDOWS_COMMAND_LINE_BUDGET`] under
/// `std::process::Command` quoting rules.
pub fn check_windows_std(program: &str, args: &[&str]) -> Result<(), TooLong> {
    let units = windows_std_command_line_units(program, args);
    if units > WINDOWS_COMMAND_LINE_BUDGET { Err(TooLong { units, limit: WINDOWS_COMMAND_LINE_BUDGET }) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_units_match_hand_counts() {
        let cases: &[(&str, usize)] = &[
            ("abc", 3),
            ("", 2),
            ("a b", 5),
            ("a\"b", 6),
            ("a\\\"b", 8),
            ("ab\\", 3),
            ("a b\\", 7),
            ("测试", 2),
            ("测 试", 5),
            ("😀", 2),
            ("\\\"\\\"\\\"", 14),
            ("a\nb", 5),
            ("a\tb", 5),
            ("a\\ b", 6),
        ];
        for &(input, expected) in cases {
            assert_eq!(windows_quoted_units(input), expected, "input={input:?}");
        }
    }

    #[test]
    fn command_line_units_match_hand_counts() {
        assert_eq!(windows_command_line_units("C:\\x\\k.exe", &["-p", "a b"]), 20);
        assert_eq!(windows_command_line_units("C:\\Program Files\\n.exe", &["x\"y", "测 试\\"]), 40);
    }

    #[test]
    fn budget_is_inclusive() {
        let program = "C:\\x\\k.exe";
        // total = quoted(program) + 1 + quoted(arg) + 1
        let base = windows_quoted_units(program) + 2;
        let at_budget = "a".repeat(WINDOWS_COMMAND_LINE_BUDGET - base);
        assert_eq!(windows_command_line_units(program, &[at_budget.as_str()]), WINDOWS_COMMAND_LINE_BUDGET);
        assert_eq!(check_windows(program, &[at_budget.as_str()]), Ok(()));

        let over_budget = "a".repeat(WINDOWS_COMMAND_LINE_BUDGET - base + 1);
        assert_eq!(windows_command_line_units(program, &[over_budget.as_str()]), WINDOWS_COMMAND_LINE_BUDGET + 1);
        assert_eq!(
            check_windows(program, &[over_budget.as_str()]),
            Err(TooLong { units: WINDOWS_COMMAND_LINE_BUDGET + 1, limit: WINDOWS_COMMAND_LINE_BUDGET })
        );
    }

    #[test]
    fn linux_takes_one_argument_up_to_128_kib_with_its_nul() {
        assert_eq!(LINUX_ARG_MAX_BYTES, 131_071);
        assert_eq!(check_linux([3, LINUX_ARG_MAX_BYTES, 5]), Ok(()));
        let over = TooLong { units: LINUX_ARG_MAX_BYTES + 1, limit: LINUX_ARG_MAX_BYTES };
        assert_eq!(check_linux([3, LINUX_ARG_MAX_BYTES + 1, 5]), Err(over));
        // Many arguments that each fit are another limit.
        assert_eq!(check_linux([LINUX_ARG_MAX_BYTES; 4]), Ok(()));
        assert_eq!(check_linux([]), Ok(()));
    }

    #[test]
    fn a_length_is_told_in_the_unit_it_was_measured_in() {
        let told = |units, limit| TooLong { units, limit }.measured();
        assert_eq!(told(40_250, WINDOWS_COMMAND_LINE_BUDGET), "命令行长度 40250 / 上限 32000（UTF-16 码元）");
        assert_eq!(told(131_072, LINUX_ARG_MAX_BYTES), "最长的一个参数 131072 / 上限 131071（字节）");
        assert_eq!(told(0, 0), "系统拒绝启动：命令行太长");
    }

    /// The limit the check assumes is the one of the running system: at it a program starts, one byte
    /// more is `E2BIG`. (A system with larger pages takes more; the check is then early, never late.)
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_os_limit_of_one_argument() {
        let start = |bytes: usize| std::process::Command::new("true").arg("a".repeat(bytes)).status();
        assert!(start(LINUX_ARG_MAX_BYTES).expect("an argument at the limit starts").success());
        if nix_page_size() == 4096 {
            assert_eq!(start(LINUX_ARG_MAX_BYTES + 1).expect_err("one byte more does not").raw_os_error(), Some(7));
        }
    }

    #[cfg(target_os = "linux")]
    fn nix_page_size() -> usize {
        let out = std::process::Command::new("getconf").arg("PAGESIZE").output().expect("getconf");
        String::from_utf8_lossy(&out.stdout).trim().parse().expect("a number")
    }

    #[test]
    fn shim_line_is_the_longer_one() {
        use std::ffi::OsString;
        let kernel_exe = "C:\\Program Files\\AgentFlagship\\agentflagship-kernel.exe";
        let token = "0123456789abcdef0123456789abcdef";
        let program = "C:\\Program Files\\nodejs\\node.exe";
        let raw_args = ["C:\\Users\\demo\\cli.js", "-p", "hello \"world\" 测试\\"];

        let shim_args_os = contain::common::ShimArgs {
            mode: contain::common::ShimMode::Pty,
            token: contain::common::Token::parse(token).expect("valid 32-hex token"),
            program: OsString::from(program),
            args: raw_args.iter().map(OsString::from).collect(),
        }
        .to_args();
        let shim_args_str: Vec<String> = shim_args_os.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        let shim_arg_refs: Vec<&str> = shim_args_str.iter().map(String::as_str).collect();

        let shim_len = windows_command_line_units(kernel_exe, &shim_arg_refs);
        let direct_len = windows_command_line_units(program, &raw_args);
        assert!(shim_len >= direct_len, "shim_len={shim_len} must be >= direct_len={direct_len}");

        let prefix_delta = windows_quoted_units(kernel_exe)
            + windows_quoted_units("--contain-shim")
            + windows_quoted_units("pty")
            + windows_quoted_units(token)
            + windows_quoted_units("--")
            + 5;
        assert_eq!(shim_len - direct_len, prefix_delta);
    }

    #[cfg(windows)]
    #[test]
    fn windows_os_limit_is_32767_units() {
        use portable_pty::{CommandBuilder, PtySize, native_pty_system};

        let cmd_path = super::super::windows_cmd::cmd_exe(std::env::var_os("SystemRoot").as_deref());
        let cmd_str = cmd_path.to_string_lossy().into_owned();
        let overhead = windows_command_line_units(&cmd_str, &["/c", ""]);
        // Empty arg quotes as `""` (2 units); an all-'a' non-empty arg of length N is N units.
        let fixed = overhead - windows_quoted_units("");

        let spawn_len = |target_units: usize| -> Result<(), String> {
            let arg = "a".repeat(target_units - fixed);
            assert_eq!(windows_command_line_units(&cmd_str, &["/c", arg.as_str()]), target_units);
            let mut cb = CommandBuilder::new(&cmd_str);
            cb.args(["/c", arg.as_str()]);
            let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 }).unwrap();
            match pair.slave.spawn_command(cb) {
                Ok(mut child) => {
                    drop(pair.slave);
                    let _ = child.kill();
                    let _ = child.wait();
                    Ok(())
                }
                Err(e) => Err(e.to_string()),
            }
        };

        let ok_res = spawn_len(WINDOWS_COMMAND_LINE_MAX);
        assert!(ok_res.is_ok(), "expected 32,767 UTF-16 units to spawn via portable-pty, got: {ok_res:?}");

        let err_res = spawn_len(WINDOWS_COMMAND_LINE_MAX + 1);
        let err = err_res.expect_err("expected 32,768 UTF-16 units to fail CreateProcessW");
        assert!(err.contains("(os error 206)"), "expected (os error 206) at 32,768 units, got: {err}");
    }

    #[cfg(windows)]
    #[test]
    fn std_command_line_units_match_the_os() {
        use std::os::windows::process::CommandExt;
        use std::path::Path;
        use std::process::{Command, Stdio};

        let spawn_std = |exe: &Path, arg: &str| {
            let mut cmd = Command::new(exe);
            cmd.args(["/c", arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(contain::windows::CREATE_NO_WINDOW);
            match cmd.spawn() {
                Ok(mut child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Ok(())
                }
                Err(e) => Err(e),
            }
        };

        let assert_exact_boundary = |label: &str, exe: &Path, build: &dyn Fn(&str, usize) -> String, expect_equal_to_portable: bool| {
            let exe_str = exe.to_string_lossy().into_owned();
            let at_limit = build(&exe_str, WINDOWS_COMMAND_LINE_MAX);
            let std_at = windows_std_command_line_units(&exe_str, &["/c", at_limit.as_str()]);
            let pty_at = windows_command_line_units(&exe_str, &["/c", at_limit.as_str()]);
            assert_eq!(std_at, WINDOWS_COMMAND_LINE_MAX, "{label}: std units at limit");
            if expect_equal_to_portable {
                assert_eq!(std_at, pty_at, "{label}: spaced program path must have equal std and portable-pty units");
            } else {
                assert_eq!(std_at, pty_at + 2, "{label}: unspaced program path must differ by +2 units");
            }
            let ok = spawn_std(exe, &at_limit);
            assert!(ok.is_ok(), "{label}: std::process::Command at 32,767 std units must succeed: {ok:?}");

            let over_limit = build(&exe_str, WINDOWS_COMMAND_LINE_MAX + 1);
            assert_eq!(windows_std_command_line_units(&exe_str, &["/c", over_limit.as_str()]), WINDOWS_COMMAND_LINE_MAX + 1);
            let err = spawn_std(exe, &over_limit).expect_err(&format!("{label}: std::process::Command at 32,768 std units must fail"));
            assert_eq!(err.raw_os_error(), Some(206), "{label}: expected raw_os_error 206 at 32,768 std units, got: {err:?}");
        };

        let cmd_path = super::super::windows_cmd::cmd_exe(std::env::var_os("SystemRoot").as_deref());

        // Group 1: pure ASCII argument with unspaced program path.
        let build_ascii = |exe_str: &str, target: usize| -> String {
            let base = windows_std_command_line_units(exe_str, &["/c", "a"]);
            let pad = target - base;
            format!("a{}", "a".repeat(pad))
        };
        assert_exact_boundary("ascii", &cmd_path, &build_ascii, false);

        // Group 2: mixed spaces, quotes, backslashes, Chinese, and trailing backslash.
        let build_mixed = |exe_str: &str, target: usize| -> String {
            let mixed_prefix = "hello \"world\" \\\"测 试\\ ";
            let sample = format!("{mixed_prefix}a\\");
            let sample_total = windows_std_command_line_units(exe_str, &["/c", sample.as_str()]);
            assert!(target >= sample_total);
            format!("{mixed_prefix}{}a\\", "a".repeat(target - sample_total))
        };
        assert_exact_boundary("mixed", &cmd_path, &build_mixed, false);

        // Group 3: program path containing spaces (copied cmd.exe under an auto-cleaned temp dir).
        let temp_root = crate::util::test_dir("cmdline-space");
        let spaced_dir = temp_root.join("dir with space");
        std::fs::create_dir_all(&spaced_dir).unwrap();
        let spaced_cmd = spaced_dir.join("cmd.exe");
        std::fs::copy(&cmd_path, &spaced_cmd).unwrap();
        assert_exact_boundary("spaced-program", &spaced_cmd, &build_mixed, true);
    }
}
