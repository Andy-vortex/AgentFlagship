//! Integration tests for `agentflagship-kernel --version`.
//!
//! Launches the real binary with a clean temporary home directory and verifies that `--version`
//! prints `agentflagship-kernel <version>`, exits with code 0, and creates no files in the data
//! directory or ready-file path.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_root(name: &str) -> TempRoot {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("af-version-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    TempRoot(dir)
}

#[test]
fn version_flag_prints_package_version_and_creates_no_files() {
    let root = temp_root("cli");
    let home = root.0.join("home");
    let workspace = root.0.join("workspace");
    let tmp = root.0.join("tmp");
    let ready_dir = root.0.join("ready");
    for dir in [&home, &workspace, &tmp, &ready_dir] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let ready_file = ready_dir.join("ready.json");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_agentflagship-kernel"));
    cmd.arg("--version").arg("--ready-file").arg(&ready_file).env_clear();
    for key in ["SYSTEMROOT", "SystemRoot", "WINDIR", "PATHEXT", "COMSPEC", "LANG", "LC_ALL"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("AGENT_OFFICE_WORKSPACE", &workspace)
        .env("TMPDIR", &tmp)
        .env("TEMP", &tmp)
        .env("TMP", &tmp)
        .current_dir(&root.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run agentflagship-kernel --version");

    assert_eq!(output.status.code(), Some(0), "expected exit 0; stderr:\n{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), format!("agentflagship-kernel {}\n", env!("CARGO_PKG_VERSION")));
    assert!(output.stderr.is_empty(), "unexpected stderr: {}", String::from_utf8_lossy(&output.stderr));

    let home_entries: Vec<_> = std::fs::read_dir(&home).unwrap().collect();
    assert!(home_entries.is_empty(), "home directory must stay empty, found: {home_entries:?}");
    assert!(!ready_file.exists(), "ready file must not be created when --version is passed");
    let tmp_entries: Vec<_> = std::fs::read_dir(&tmp).unwrap().collect();
    assert!(tmp_entries.is_empty(), "tmp directory must stay empty, found: {tmp_entries:?}");
}
