//! K1v V10 (design `stage1-process-containment.md` 9.1, 2.3): the libproc calls the macOS side
//! would use, through the `libc` crate: `proc_listallpids`, `proc_pidinfo(PROC_PIDTBSDINFO)` for
//! ppid, pgid, uid and start time, `proc_pidinfo(PROC_PIDVNODEPATHINFO)` for the current
//! directory (`pvi_cdir`), and `getsid(pid)` for the session.
#![cfg(target_os = "macos")]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::ffi::CStr;
use std::fs;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

mod support;
use support::unix::Ends;

fn all_pids() -> io::Result<Vec<libc::pid_t>> {
    // SAFETY: a null buffer asks for the current number of pids.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut pids = vec![0 as libc::pid_t; n as usize + 256];
    let bytes = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    // SAFETY: the buffer is writable for `bytes` bytes.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if got <= 0 {
        return Err(io::Error::last_os_error());
    }
    pids.truncate(got as usize);
    Ok(pids)
}

fn bsdinfo(pid: libc::pid_t) -> io::Result<libc::proc_bsdinfo> {
    // SAFETY: an all-zero proc_bsdinfo is valid output storage.
    let mut info: libc::proc_bsdinfo = unsafe { zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is `info`, writable for `size` bytes.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if got != size {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn cwd_of(pid: libc::pid_t) -> io::Result<PathBuf> {
    // SAFETY: an all-zero proc_vnodepathinfo is valid output storage.
    let mut info: libc::proc_vnodepathinfo = unsafe { zeroed() };
    let size = size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    // SAFETY: the buffer is `info`, writable for `size` bytes.
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size) };
    if got != size {
        return Err(io::Error::last_os_error());
    }
    // `vip_path` is MAXPATHLEN c_chars split into 32 x 32 by the libc crate.
    let flat: Vec<u8> = info.pvi_cdir.vip_path.iter().flatten().map(|&c| c as u8).collect();
    let path = CStr::from_bytes_until_nul(&flat).map_err(io::Error::other)?;
    Ok(PathBuf::from(path.to_string_lossy().into_owned()))
}

fn getsid(pid: libc::pid_t) -> io::Result<libc::pid_t> {
    // SAFETY: plain call.
    let sid = unsafe { libc::getsid(pid) };
    if sid == -1 { Err(io::Error::last_os_error()) } else { Ok(sid) }
}

fn sleeper(cwd: &std::path::Path, new_session: bool) -> Child {
    let mut cmd = Command::new("/bin/sleep");
    cmd.arg("30").current_dir(cwd).stdin(Stdio::null());
    if new_session {
        // SAFETY: setsid is async-signal-safe and the closure touches nothing else.
        unsafe {
            cmd.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
    } else {
        cmd.process_group(0);
    }
    cmd.spawn().unwrap()
}

fn finish(mut child: Child) {
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn bsdinfo_cwd_and_session_of_a_child() {
    let dir = std::env::temp_dir().join(format!("contain-v10-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let real_dir = fs::canonicalize(&dir).unwrap();
    // SAFETY: plain calls without arguments.
    let (me, uid) = unsafe { (libc::getpid(), libc::getuid()) };
    let mine = bsdinfo(me).expect("own bsdinfo");

    let child = sleeper(&dir, false);
    let _ends = Ends::of(child.id());
    let pid = child.id() as libc::pid_t;
    assert!(all_pids().unwrap().contains(&pid), "proc_listallpids lists the child");

    let info = bsdinfo(pid).expect("PROC_PIDTBSDINFO of a child");
    eprintln!(
        "V10 child {pid}: ppid {} pgid {} uid {} start {}.{:06} (ours {}.{:06})",
        info.pbi_ppid,
        info.pbi_pgid,
        info.pbi_uid,
        info.pbi_start_tvsec,
        info.pbi_start_tvusec,
        mine.pbi_start_tvsec,
        mine.pbi_start_tvusec
    );
    assert_eq!(info.pbi_pid, pid as u32);
    assert_eq!(info.pbi_ppid, me as u32);
    assert_eq!(info.pbi_pgid, pid as u32, "process_group(0) made it a group leader");
    assert_eq!(info.pbi_uid, uid);
    assert!((info.pbi_start_tvsec, info.pbi_start_tvusec) >= (mine.pbi_start_tvsec, mine.pbi_start_tvusec));

    let cwd = cwd_of(pid).expect("PROC_PIDVNODEPATHINFO of a child");
    eprintln!("V10 child cwd (pvi_cdir): {}", cwd.display());
    assert_eq!(cwd, real_dir);

    assert_eq!(getsid(pid).unwrap(), getsid(me).unwrap(), "same session as us");
    finish(child);

    let detached = sleeper(&dir, true);
    let _detached_ends = Ends::of(detached.id());
    let dpid = detached.id() as libc::pid_t;
    let sid = getsid(dpid);
    eprintln!("V10 setsid child {dpid}: getsid -> {sid:?}; bsdinfo pgid {:?}", bsdinfo(dpid).map(|i| i.pbi_pgid));
    assert_eq!(sid.expect("getsid of a process in another session"), dpid);
    assert_eq!(cwd_of(dpid).unwrap(), real_dir);
    finish(detached);

    // Another user's process (launchd): observation only, the design reports such processes.
    eprintln!("V10 pid 1: bsdinfo ok={} cwd -> {:?}", bsdinfo(1).is_ok(), cwd_of(1));
    fs::remove_dir_all(&dir).unwrap();
}
