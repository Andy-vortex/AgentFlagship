#![cfg(windows)]

use std::fs::{self, File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, FILETIME, GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateHardLinkW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileTime, MOVEFILE_REPLACE_EXISTING, MoveFileExW, SetFileTime,
};
use windows_sys::Win32::System::JobObjects::{
    JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
};

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("af-contain-acc-lflockr").join(format!(
        "{tag}-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

fn get_file_times(file: &File) -> (FILETIME, FILETIME, FILETIME) {
    let mut created = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut accessed = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut written = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let ok = unsafe { GetFileTime(file.as_raw_handle(), &raw mut created, &raw mut accessed, &raw mut written) };
    assert_ne!(ok, 0, "GetFileTime failed: {}", std::io::Error::last_os_error());
    (created, accessed, written)
}

fn set_file_times(file: &File, created: &FILETIME, accessed: &FILETIME, written: &FILETIME) {
    let ok = unsafe { SetFileTime(file.as_raw_handle(), created, accessed, written) };
    assert_ne!(ok, 0, "SetFileTime failed: {}", std::io::Error::last_os_error());
}

#[test]
fn acc_q1_ntfs_identity_spoofing_attempts() {
    let dir = tmp_dir("q1-spoof");
    let lock = dir.join("index.lock");
    let payload = b"same-lock-bytes-1234567890";
    fs::write(&lock, payload).unwrap();

    let (orig_id, times) = {
        let f = File::open(&lock).unwrap();
        let id = contain::volume::file_identity_of(&f).unwrap();
        let t = get_file_times(&f);
        (id, t)
    };
    eprintln!("[Q1] original file_identity_of = {orig_id}");

    // 1. Delete + recreate with identical bytes + exact restored CreationTime/LastAccessTime/LastWriteTime
    fs::remove_file(&lock).unwrap();
    fs::write(&lock, payload).unwrap();
    {
        let f = OpenOptions::new().write(true).open(&lock).unwrap();
        set_file_times(&f, &times.0, &times.1, &times.2);
    }
    let id_after_settime = contain::volume::file_identity_of(&File::open(&lock).unwrap()).unwrap();
    eprintln!("[Q1] recreate + SetFileTime (same bytes/ctime/mtime) = {id_after_settime}");
    assert_ne!(orig_id, id_after_settime, "NTFS FileIdInfo must differ even when bytes and all FILETIMEs are forged");

    // 2. Rename-over (MoveFileExW MOVEFILE_REPLACE_EXISTING) with identical bytes + forged timestamps
    let other = dir.join("other.lock");
    fs::write(&other, payload).unwrap();
    {
        let f = OpenOptions::new().write(true).open(&other).unwrap();
        set_file_times(&f, &times.0, &times.1, &times.2);
    }
    let from = wide_null(&other);
    let to = wide_null(&lock);
    let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING) };
    assert_ne!(ok, 0, "MoveFileExW failed: {}", std::io::Error::last_os_error());
    let id_after_rename = contain::volume::file_identity_of(&File::open(&lock).unwrap()).unwrap();
    eprintln!("[Q1] MoveFileExW replace + forged times = {id_after_rename}");
    assert_ne!(orig_id, id_after_rename);

    // 3. Tight delete+recreate loop (200 iterations) to test NTFS file ID reuse
    let mut collisions = 0usize;
    let mut mft_index_reuses = 0usize;
    let orig_num: u128 = orig_id.split('-').next().unwrap().parse().unwrap();
    let orig_mft = orig_num & 0x0000_FFFF_FFFF_FFFF;
    let orig_seq = (orig_num >> 48) & 0xFFFF;
    for _ in 0..200 {
        fs::remove_file(&lock).unwrap();
        fs::write(&lock, payload).unwrap();
        let f = File::open(&lock).unwrap();
        let id = contain::volume::file_identity_of(&f).unwrap();
        let num: u128 = id.split('-').next().unwrap().parse().unwrap();
        if (num & 0x0000_FFFF_FFFF_FFFF) == orig_mft {
            mft_index_reuses += 1;
        }
        if num == orig_num || id == orig_id {
            collisions += 1;
        }
    }
    eprintln!(
        "[Q1] 200x delete+recreate: orig_mft={orig_mft:#x} orig_seq={orig_seq}, mft_index_reuses={mft_index_reuses}, full_id_collisions={collisions}"
    );
    assert_eq!(collisions, 0, "NTFS 128-bit FileIdInfo (MFT record + sequence) must never collide");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn acc_q2_hardlink_volume_behavior() {
    let dir = tmp_dir("q2-hardlink");
    let other = dir.join("precious.txt");
    let lock = dir.join("index.lock");
    fs::write(&other, b"precious-content").unwrap();

    let link_w = wide_null(&lock);
    let target_w = wide_null(&other);
    let ok = unsafe { CreateHardLinkW(link_w.as_ptr(), target_w.as_ptr(), ptr::null_mut()) };
    assert_ne!(ok, 0, "CreateHardLinkW failed: {}", std::io::Error::last_os_error());

    let id_other = contain::volume::file_identity_of(&File::open(&other).unwrap()).unwrap();
    let id_lock = contain::volume::file_identity_of(&File::open(&lock).unwrap()).unwrap();
    eprintln!("[Q2] hardlink id_other={id_other} id_lock={id_lock}");
    assert_eq!(id_other, id_lock, "hardlink shares identical file_id");

    // While `other` is held open, `open_exclusive_read(&lock)` MUST fail (Windows sharing applies to FCB).
    let hold_other = File::open(&other).unwrap();
    let excl = contain::volume::open_exclusive_read(&lock);
    eprintln!("[Q2] open_exclusive_read(lock) while other is open: {excl:?}");
    assert!(excl.is_err(), "open_exclusive_read must fail when another hardlink name is open");
    drop(hold_other);

    // When `other` is closed, `hold(&lock)` + `remove()` removes ONLY `index.lock`; `precious.txt` survives!
    let held = contain::volume::hold(&lock).unwrap().unwrap();
    held.remove().unwrap();
    drop(held);
    assert!(!lock.exists(), "index.lock name must be removed");
    assert!(other.is_file(), "hardlinked sibling precious.txt must still exist");
    assert_eq!(fs::read(&other).unwrap(), b"precious-content", "precious.txt content must be intact");
    eprintln!("[Q2] after held.remove(): lock.exists()={}, other.exists()={}, content intact", lock.exists(), other.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn acc_q3_windows_handle_modes_and_immediate_unlink() {
    let dir = tmp_dir("q3-handles");
    let cases: &[(&str, u32, u32)] = &[
        ("readonly_share_all", GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE),
        ("readonly_share_read_only", GENERIC_READ, FILE_SHARE_READ),
        ("write_share_all", GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE),
        ("write_share_read_only", GENERIC_WRITE, FILE_SHARE_READ),
        ("readonly_share_read_and_delete", GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE),
    ];

    for (name, access, share) in cases {
        let lock = dir.join(format!("{name}.lock"));
        fs::write(&lock, b"lock-bytes").unwrap();

        let other = OpenOptions::new().access_mode(*access).share_mode(*share).open(&lock).unwrap();

        // 1. Recognition (A7): open_exclusive_read
        let recog = contain::volume::open_exclusive_read(&lock);
        // 2. Cleanup (B2): hold + remove
        let hold_res = contain::volume::hold(&lock);
        let (cleanup_ok, exists_after_drop, can_recreate_while_other_open) = match hold_res {
            Ok(Some(held)) => {
                let rm = held.remove();
                drop(held);
                let exists = fs::symlink_metadata(&lock).is_ok();
                let recreate = OpenOptions::new().create_new(true).write(true).open(&lock);
                let recreate_ok = recreate.is_ok();
                drop(recreate);
                (rm.map(|()| "Ok"), exists, Some(recreate_ok))
            }
            Ok(None) => (Err(std::io::Error::other("hold returned None")), true, None),
            Err(e) => (Err(e), true, None),
        };

        eprintln!(
            "[Q3] case={name}: recog(open_exclusive_read)={:?}, cleanup(hold+remove)={:?}, exists_while_other_open={exists_after_drop}, can_git_recreate_immediately={can_recreate_while_other_open:?}",
            recog.as_ref().map(|_| "Ok"),
            cleanup_ok
        );

        // Recognition A7 MUST fail for ALL 5 handle modes!
        assert!(recog.is_err(), "A7 open_exclusive_read must fail for {name}");
        let expect_cleanup_ok = matches!(*name, "readonly_share_all" | "readonly_share_read_and_delete");
        if expect_cleanup_ok {
            assert!(cleanup_ok.is_ok(), "Q3 ({name}): hold+remove must succeed when other handle shares read+delete: {cleanup_ok:?}");
            assert!(!exists_after_drop, "Q3 ({name}): POSIX unlink must remove directory entry immediately");
            assert_eq!(can_recreate_while_other_open, Some(true), "Q3 ({name}): new git must be able to create_new immediately");
        } else {
            assert!(cleanup_ok.is_err(), "Q3 ({name}): hold+remove must fail when other handle writes or forbids delete");
            assert!(exists_after_drop, "Q3 ({name}): lock must remain untouched when hold fails");
            assert_eq!(can_recreate_while_other_open, None);
        }

        drop(other);
        let _ = fs::remove_file(&lock);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn acc_q6_windows_job_breakaway_and_nested_job() {
    // Verify `contain::windows::Job::new()` forbids CREATE_BREAKAWAY_FROM_JOB and nested breakaway.
    // Note: we test by putting a child into Job, OR testing from current process in a child?
    // Even simpler: if we don't put current test process in a kill-on-close Job (which would kill the test!),
    // we spawn a tiny cmd/node? Wait: we can spawn `std::env::current_exe()`? No, we only use `Job::new()` +
    // testing `SetInformationJobObject` / `CreateProcessW` in a helper or verify via child!
    // Actually, let's check if the current process is already in a Job, and spawn a short-lived child
    // (`cmd.exe /c exit 0` is fine? No, let's use `git --version` or test directly with `Job::new()`).
    // Even better: test `Job::new()` limit flags and test `CreateProcessW` with `CREATE_BREAKAWAY_FROM_JOB`
    // inside a child process using `std::env::current_exe()` with a guard env var!
    if std::env::var_os("ACC_Q6_GRANDCHILD").is_some() {
        std::thread::sleep(Duration::from_secs(30));
        return;
    }
    if std::env::var_os("ACC_Q6_CHILD").is_some() {
        // We are inside the Job created by the parent test!
        // 1. Try CreateProcessW with CREATE_BREAKAWAY_FROM_JOB
        let exe = std::env::current_exe().unwrap();
        let mut cmd: Vec<u16> = format!("\"{}\" acc_q6_windows_job_breakaway_and_nested_job --exact", exe.display())
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe { std::env::set_var("ACC_Q6_GRANDCHILD", "1") };
        let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut pi = PROCESS_INFORMATION::default();
        let ok = unsafe {
            CreateProcessW(
                ptr::null(),
                cmd.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW,
                ptr::null(),
                ptr::null(),
                &si,
                &mut pi,
            )
        };
        if ok != 0 {
            unsafe {
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
            }
            panic!("BREAKAWAY SUCCEEDED! This should have been blocked by Job!");
        }
        let err1 = std::io::Error::last_os_error();
        assert_eq!(err1.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32), "expected ERROR_ACCESS_DENIED, got {err1:?}");

        // 2. Try creating a nested Job with JOB_OBJECT_LIMIT_BREAKAWAY_OK, assigning self, and breaking away
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        // Even with a nested Job that sets BREAKAWAY_OK, CreateProcessW with CREATE_BREAKAWAY_FROM_JOB
        // is still blocked by the parent Job (which has no BREAKAWAY_OK), or remains in the parent Job!
        let nested_handle = unsafe { windows_sys::Win32::System::JobObjects::CreateJobObjectW(ptr::null(), ptr::null()) };
        assert!(!nested_handle.is_null());
        let set_ok = unsafe {
            SetInformationJobObject(
                nested_handle,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        assert_ne!(set_ok, 0);
        let assign_ok = unsafe {
            windows_sys::Win32::System::JobObjects::AssignProcessToJobObject(
                nested_handle,
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
            )
        };
        assert_ne!(assign_ok, 0, "nested AssignProcessToJobObject failed: {}", std::io::Error::last_os_error());
        let ok2 = unsafe {
            CreateProcessW(
                ptr::null(),
                cmd.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW,
                ptr::null(),
                ptr::null(),
                &si,
                &mut pi,
            )
        };
        unsafe { CloseHandle(nested_handle) };
        if ok2 != 0 {
            // Windows 8+ nested job semantics: breaking away from a child job that allows breakaway
            // succeeds for the child job, but the grandchild MUST remain inside the parent job!
            // Print the grandchild PID so the parent verifies `job.contains(&grandchild) == true`
            // and `job.terminate()` kills it.
            println!("GRANDCHILD_PID={}", pi.dwProcessId);
            unsafe {
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
            }
        } else {
            let err2 = std::io::Error::last_os_error();
            println!("NESTED_BREAKAWAY_DENIED={err2:?}");
        }
        return;
    }

    // Parent: start child suspended, put into contain::windows::Job::new(), resume, wait!
    use std::os::windows::io::AsHandle;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

    let job = contain::windows::Job::new().unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["acc_q6_windows_job_breakaway_and_nested_job", "--exact", "--nocapture"])
        .env("ACC_Q6_CHILD", "1")
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let proc = contain::windows::Process::duplicate(child.as_handle()).unwrap();
    job.adopt_suspended(&proc).unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "child failed: stdout={stdout} stderr={stderr}");
    if let Some(pid_str) = stdout.lines().find_map(|l| l.strip_prefix("GRANDCHILD_PID=")) {
        let gpid: u32 = pid_str.trim().parse().unwrap();
        let active_before = job.active_processes().unwrap();
        eprintln!("[Q6] Nested-Job breakaway spawned grandchild pid={gpid}; parent job active_processes_before_terminate={active_before}");
        assert!(active_before >= 1, "grandchild escaped parent job!");
        job.terminate(1).unwrap();
        assert!(job.wait_empty(Duration::from_secs(5)).unwrap(), "parent job must kill grandchild too");
        eprintln!(
            "[Q6] parent job.terminate() killed nested-Job-breakaway grandchild; active_processes={}",
            job.active_processes().unwrap()
        );
    } else {
        assert!(job.wait_empty(Duration::from_secs(5)).unwrap());
        eprintln!("[Q6] Windows Job blocked both direct and nested breakaway: {stdout}");
    }
}
