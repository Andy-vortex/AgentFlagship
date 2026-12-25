//! K1v V9 (design `stage1-process-containment.md` 9.1, 2.3): `sysctl(KERN_PROCARGS2)` returns the
//! environment of a same-user process, so the `AGENT_OFFICE_CONTAIN_TOKEN` of a child is readable,
//! also after the child moved to a new session with `setsid`. That holds for the system's own
//! programs only with System Integrity Protection off (CT1): with it on, the call succeeds and leaves
//! their environment out. Which of the two this Mac does is read off, printed, and asserted.
#![cfg(target_os = "macos")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io;
use std::mem::size_of;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

mod support;
use support::unix::Ends;

const TOKEN_KEY: &str = "AGENT_OFFICE_CONTAIN_TOKEN";

fn argmax() -> usize {
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    let mut value: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>();
    // SAFETY: `mib`, `value` and `len` describe valid buffers for this read-only query.
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 2, (&raw mut value).cast(), &mut len, std::ptr::null_mut(), 0) };
    assert_eq!(r, 0, "KERN_ARGMAX: {}", io::Error::last_os_error());
    value as usize
}

/// `(exec path, argv, env)` of `pid` from `KERN_PROCARGS2`.
fn procargs(pid: libc::pid_t) -> io::Result<(String, Vec<String>, Vec<String>)> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut buf = vec![0u8; argmax()];
    let mut len = buf.len();
    // SAFETY: `buf` is writable for `len` bytes; `len` receives the bytes written.
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    buf.truncate(len);
    let argc = i32::from_ne_bytes(buf[..4].try_into().unwrap()) as usize;
    let mut fields = buf[4..].split(|&b| b == 0);
    let exec = String::from_utf8_lossy(fields.next().unwrap_or_default()).into_owned();
    // Skip the NUL padding after the exec path, then argc strings, then the environment.
    let mut rest = fields.skip_while(|f| f.is_empty());
    let argv: Vec<String> = rest.by_ref().take(argc).map(|f| String::from_utf8_lossy(f).into_owned()).collect();
    let env: Vec<String> = rest.take_while(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned()).collect();
    Ok((exec, argv, env))
}

fn sleeper(token: &str, new_session: bool) -> Child {
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("30").env(TOKEN_KEY, token).stdin(Stdio::null());
    if new_session {
        // SAFETY: setsid is async-signal-safe and the closure touches nothing else.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
    }
    cmd.spawn().unwrap()
}

fn finish(mut child: Child) {
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn the_token_of_a_same_user_child_is_readable_also_after_setsid() {
    for new_session in [false, true] {
        let token = format!("k1v-{}-{new_session}", std::process::id());
        let child = sleeper(&token, new_session);
        let _ends = Ends::of(child.id());
        let pid = child.id() as libc::pid_t;
        // The environment is in place once exec has happened; retry briefly.
        let mut found = None;
        for _ in 0..50 {
            let (exec, argv, env) = procargs(pid).expect("KERN_PROCARGS2 of a same-user child");
            if exec.ends_with("sleep") {
                found = Some((exec, argv, env));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (exec, argv, env) = found.expect("the child has exec'd /bin/sleep");
        let wanted = format!("{TOKEN_KEY}={token}");
        eprintln!("V9 setsid={new_session}: exec {exec} argv {argv:?}, {} env entries, token found: {}", env.len(), env.contains(&wanted));
        assert_eq!(argv, ["/bin/sleep", "30"]);
        // An environment left out is empty; one that was given holds the token. Containment must
        // tell the two apart: only the second may answer "no token".
        let read = contain::posix::read_token(child.id());
        if env.is_empty() {
            eprintln!("V9 setsid={new_session}: this Mac withholds the environment of its own programs");
            assert_eq!(read.unwrap_err().kind(), io::ErrorKind::PermissionDenied, "withheld is not \"no token\"");
        } else {
            assert!(env.contains(&wanted), "token in the environment");
            assert_eq!(read.unwrap(), None, "read; the value is not in the form of a containment token");
        }
        finish(child);
    }
}

#[test]
fn another_users_process_is_not_readable() {
    // launchd (pid 1, root): observation of what the design treats as "report only".
    let result = procargs(1);
    eprintln!("V9 pid 1: {:?}", result.as_ref().map(|(exec, _, env)| (exec.clone(), env.len())));
    assert!(result.is_err() || result.as_ref().is_ok_and(|(_, _, env)| env.is_empty()));
}
