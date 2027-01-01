//! Read-only full-conflict rescan (`look_only`) tests split out from `local_overwrite_tests.rs`
//! to stay within the 1500-line `module-size` budget.

use super::*;

fn full_folder_snapshot(root: &Path) -> Vec<(String, &'static str, u64, std::time::SystemTime, Option<String>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            let meta = fs::symlink_metadata(&p).unwrap();
            let mtime = meta.modified().unwrap();
            if meta.file_type().is_symlink() {
                out.push((rel, "l", 0, mtime, None));
            } else if meta.is_dir() {
                out.push((rel, "d", 0, mtime, None));
                stack.push(p);
            } else {
                let bytes = fs::read(&p).unwrap();
                out.push((rel, "f", meta.len(), mtime, Some(journal::blob_id_bytes(&bytes))));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

// 19. L9CK2R2 #1: aborted overwrite `look` writes nothing to user folder, leaves no probe/tmp
//     files, cleans up the `-look` journal subdir, and adds nothing to `replaced/`.
#[tokio::test(flavor = "multi_thread")]
async fn aborted_overwrite_look_touches_nothing_on_disk() {
    use std::sync::atomic::AtomicUsize;

    let f = Fixture::new("l9ck2r2-no-disk").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
    fs::write(f.user.join("C.txt"), "base-C\n").unwrap();
    f.delivered(|cand| {
        fs::write(cand.join("A.txt"), "member-A\n").unwrap();
        fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        fs::write(cand.join("C.txt"), "member-C\n").unwrap();
    })
    .await;

    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    let seen_a = f.seen_of("A.txt").await;
    fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

    let run_before = f.run(RUN).await.unwrap();
    let base = PathBuf::from(run_before["workspace"].as_str().unwrap()).parent().unwrap().to_path_buf();
    let snap_before = full_folder_snapshot(&f.user);
    let replaced_before = list_dir_entries(&base.join("replaced"));

    let probe_calls = Arc::new(AtomicUsize::new(0));
    let probe_hook = probe_calls.clone();
    f.faults(TestHooks {
        before_probe_link: Some(Arc::new(move |_dir, _dst| {
            probe_hook.fetch_add(1, Ordering::SeqCst);
        })),
        ..TestHooks::default()
    });

    let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await.unwrap_err();
    f.faults(TestHooks::default());

    assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
    assert_eq!(full_folder_snapshot(&f.user), snap_before, "user folder snapshot must be identical");
    assert!(
        list_dir_entries(&f.user).iter().all(|e| !e.to_ascii_lowercase().contains(".agentoffice-")),
        "no probe or temp files may remain in user folder"
    );
    assert_eq!(probe_calls.load(Ordering::SeqCst), 1, "only apply may probe hard links; look must not probe");
    assert!(list_dir_entries(&base.join("journal")).is_empty(), "journal and -look subdir must be cleaned up");
    assert_eq!(list_dir_entries(&base.join("replaced")), replaced_before, "replaced/ must not gain entries");
    f.finished().await;
}

// 20. L9CK2R2 #2: when B conflicts and prior-decision file A is unreadable during `look`, the
//     outcome is `busy` (never reporting A as `Changed`); releasing A then reports A + B.
#[tokio::test(flavor = "multi_thread")]
async fn unreadable_prior_conflict_during_look_reports_busy_not_changed() {
    let f = Fixture::new("l9ck2r2-unreadable").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
    fs::write(f.user.join("C.txt"), "base-C\n").unwrap();
    f.delivered(|cand| {
        fs::write(cand.join("A.txt"), "member-A\n").unwrap();
        fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        fs::write(cand.join("C.txt"), "member-C\n").unwrap();
    })
    .await;

    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

    #[cfg(windows)]
    let _hold_a = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().read(true).write(true).share_mode(0).open(f.user.join("A.txt")).unwrap()
    };
    #[cfg(unix)]
    let _hold_a = {
        use std::os::unix::fs::PermissionsExt;
        let p = f.user.join("A.txt");
        let orig = fs::metadata(&p).unwrap().permissions();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&p).is_ok() {
            fs::set_permissions(&p, orig).unwrap();
            f.finished().await;
            return;
        }
        (p, orig)
    };

    let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err();
    assert_ne!(err.code, Some("WRITEBACK_CONFLICT"), "unreadable A must not be reported as conflict: {}", err.message);
    assert_ne!(err.code, Some("SHOWN_CHANGED"), "unreadable A must not be reported as SHOWN_CHANGED: {}", err.message);
    assert_eq!(read(f.user.join("C.txt")), "base-C\n");

    let run = f.run(RUN).await.unwrap();
    let wb = &run["writeBack"];
    let msg = wb["message"].as_str().unwrap_or("");
    assert!(!wb.to_string().contains("-look"), "must not leak -look: {wb}");
    assert!(wb.get("conflicts").is_none(), "must not put A as Changed in conflicts: {wb}");
    assert!(msg.contains("没有写回，你的文件夹保持原样。"), "{msg}");
    assert!(msg.contains("写回文件夹"), "{msg}");

    // Verify recovery really offers the "写回文件夹" (`publish`) action named in the message, and not `overwrite`.
    let preview = f.preview().await;
    let actions = preview["actions"].as_array().unwrap();
    assert!(actions.contains(&json!("publish")), "recovery must offer publish button: {preview}");
    assert!(!actions.contains(&json!("overwrite")), "recovery must not offer overwrite outside conflict state: {preview}");

    #[cfg(windows)]
    {
        // Exclusive open (`share_mode(0)`) produces an in-use error -> `busy` + busy list.
        assert_eq!(wb["state"], "busy", "outcome must be busy on exclusive open: {wb}");
        assert_eq!(wb["busy"], json!(["A.txt"]), "{wb}");
        drop(_hold_a);
    }
    #[cfg(unix)]
    {
        // `chmod 000` produces EACCES (PermissionDenied) -> `failed` + `denied` list + truthful read-only message.
        assert_eq!(wb["state"], "failed", "outcome must be failed on permission denied: {wb}");
        assert_eq!(wb["denied"], json!(["A.txt"]), "{wb}");
        assert!(msg.contains("系统不让程序读取“A.txt”"), "{msg}");
        for forbidden in ["改名或删除", "新建", "临时文件"] {
            assert!(!msg.contains(forbidden), "read-only look denial must not mention `{forbidden}`: {msg}");
        }
        let (p, orig) = _hold_a;
        fs::set_permissions(&p, orig).unwrap();
    }

    let err2 = f.click("publish").await.unwrap_err();
    assert_eq!(err2.code, Some("WRITEBACK_CONFLICT"), "{}", err2.message);
    let run2 = f.run(RUN).await.unwrap();
    let mut paths: Vec<&str> = run2["writeBack"]["conflicts"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
    paths.sort();
    assert_eq!(paths, vec!["A.txt", "B.txt"]);
    f.finished().await;
}

// 21. L9CK2R2 #3: member spells `Readme.md`, disk has `README.md` on a case-insensitive volume ->
//     re-looked conflict row keeps the exact same path and hash as the initial conflict.
#[tokio::test(flavor = "multi_thread")]
async fn case_spelling_diff_in_prior_conflict_matches_first_conflict_row() {
    let f = Fixture::new("l9ck2r2-spelling").await;
    if !crate::local::writeback::volume_ignores_case(&f.user) {
        f.finished().await;
        return;
    }
    fs::write(f.user.join("Readme.md"), "base-readme\n").unwrap();
    fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
    f.delivered(|cand| {
        fs::write(cand.join("Readme.md"), "member-readme\n").unwrap();
        fs::write(cand.join("B.txt"), "member-B\n").unwrap();
    })
    .await;

    fs::rename(f.user.join("Readme.md"), f.user.join("Readme.md.tmp")).unwrap();
    fs::rename(f.user.join("Readme.md.tmp"), f.user.join("README.md")).unwrap();
    fs::write(f.user.join("README.md"), "user-readme\n").unwrap();

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    let first_run = f.run(RUN).await.unwrap();
    let first_row = first_run["writeBack"]["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "Readme.md")
        .expect("Readme.md must be in initial conflicts")
        .clone();

    let seen = f.seen_of("Readme.md").await;
    fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

    let err = f.click_overwrite(json!([{"path": "Readme.md", "choice": "useMember", "seen": seen}])).await.unwrap_err();
    assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
    let second_run = f.run(RUN).await.unwrap();
    let rows = second_run["writeBack"]["conflicts"].as_array().unwrap();
    let second_row = rows.iter().find(|r| r["path"] == "Readme.md").expect("Readme.md must stay in full conflicts");
    assert_eq!(second_row["path"], first_row["path"]);
    assert_eq!(second_row["hash"], first_row["hash"]);
    assert_eq!(second_row["text"], first_row["text"]);
    assert_eq!(second_row["canUseMember"], first_row["canUseMember"]);
    assert!(rows.iter().any(|r| r["path"] == "B.txt"));
    f.finished().await;
}

// 21b. L9CK5 #1: on a case-sensitive volume, `readme.md` and `README.md` are two distinct files:
//      each gets its own conflict row and `seen` credential, decisions do not cross-apply,
//      overwrite writes only the `useMember` file while leaving `keepMine` untouched, and undo
//      restores only what was written.
#[tokio::test(flavor = "multi_thread")]
async fn case_sensitive_volume_keeps_distinct_case_files_separate_across_conflict_and_overwrite() {
    let f = Fixture::new("l9ck5-case-sensitive").await;
    if crate::local::writeback::volume_ignores_case(&f.user) {
        f.finished().await;
        return;
    }

    fs::write(f.user.join("readme.md"), "base-lower\n").unwrap();
    fs::write(f.user.join("README.md"), "base-upper\n").unwrap();
    fs::write(f.user.join("other.txt"), "base-other\n").unwrap();
    f.delivered(|cand| {
        fs::write(cand.join("readme.md"), "member-lower\n").unwrap();
        fs::write(cand.join("README.md"), "member-upper\n").unwrap();
        fs::write(cand.join("other.txt"), "member-other\n").unwrap();
    })
    .await;

    fs::write(f.user.join("readme.md"), "user-lower\n").unwrap();
    fs::write(f.user.join("README.md"), "user-upper\n").unwrap();

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    let run1 = f.run(RUN).await.unwrap();
    let mut conflict_paths: Vec<&str> =
        run1["writeBack"]["conflicts"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap()).collect();
    conflict_paths.sort();
    assert_eq!(conflict_paths, vec!["README.md", "readme.md"], "both case-distinct files must conflict separately");

    let view_lower = conflict_content(&f.state, &f.session, RUN, "readme.md").await.unwrap();
    let view_upper = conflict_content(&f.state, &f.session, RUN, "README.md").await.unwrap();
    assert_eq!(view_lower["user"]["content"], "user-lower\n");
    assert_eq!(view_lower["member"]["content"], "member-lower\n");
    assert_eq!(view_upper["user"]["content"], "user-upper\n");
    assert_eq!(view_upper["member"]["content"], "member-upper\n");
    let seen_lower = view_lower["seen"].as_str().unwrap().to_string();
    let seen_upper = view_upper["seen"].as_str().unwrap().to_string();
    assert_ne!(seen_lower, seen_upper, "distinct case paths must produce distinct seen credentials");

    // Swapping `seen` between `readme.md` and `README.md` must be rejected without touching disk.
    let swapped = f
        .click_overwrite(json!([
            {"path": "readme.md", "choice": "useMember", "seen": seen_upper},
            {"path": "README.md", "choice": "keepMine"},
        ]))
        .await
        .unwrap_err();
    assert_eq!(swapped.code, Some("OVERWRITE_SEEN_STALE"), "{}", swapped.message);
    assert_eq!(read(f.user.join("readme.md")), "user-lower\n");
    assert_eq!(read(f.user.join("README.md")), "user-upper\n");
    assert_eq!(read(f.user.join("other.txt")), "base-other\n");

    // Apply distinct decisions: `readme.md` -> useMember, `README.md` -> keepMine.
    f.click_overwrite(json!([
        {"path": "readme.md", "choice": "useMember", "seen": seen_lower},
        {"path": "README.md", "choice": "keepMine"},
    ]))
    .await
    .unwrap();

    assert_eq!(read(f.user.join("readme.md")), "member-lower\n");
    assert_eq!(read(f.user.join("README.md")), "user-upper\n");
    assert_eq!(read(f.user.join("other.txt")), "member-other\n");

    let run2 = f.run(RUN).await.unwrap();
    let wb = &run2["writeBack"];
    assert_eq!(wb["state"], "written");
    assert_eq!(wb["keptByUser"], json!(["README.md"]));
    assert_eq!(wb["keptByUserCount"], json!(1));
    let replaced_dir = PathBuf::from(wb["replaced"].as_str().unwrap());
    assert_eq!(contents(&replaced_dir), vec![("readme.md".to_string(), b"user-lower\n".to_vec())]);

    // Undo restores `readme.md` and `other.txt` without touching `README.md`.
    f.undo().await.unwrap();
    assert_eq!(read(f.user.join("readme.md")), "user-lower\n");
    assert_eq!(read(f.user.join("README.md")), "user-upper\n");
    assert_eq!(read(f.user.join("other.txt")), "base-other\n");
    f.finished().await;
}

// 22. L9CK2R3 #2: when `look_only` finishes with non-empty conflicts but its staging dir cannot be
//     removed (`fail_cleanup_stage`), the user still receives the exact full conflict list, the run
//     record contains no `-look`, and the next `settle_journals` cleans up the leftover dir.
#[tokio::test(flavor = "multi_thread")]
async fn look_cleanup_failure_with_conflicts_still_returns_full_list_and_settles_cleanly() {
    let f = Fixture::new("l9ck2r3-clean-fail-conflicts").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
    fs::write(f.user.join("C.txt"), "base-C\n").unwrap();
    f.delivered(|cand| {
        fs::write(cand.join("A.txt"), "member-A\n").unwrap();
        fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        fs::write(cand.join("C.txt"), "member-C\n").unwrap();
    })
    .await;

    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    let seen_a = f.seen_of("A.txt").await;
    fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

    let run_before = f.run(RUN).await.unwrap();
    let base = PathBuf::from(run_before["workspace"].as_str().unwrap()).parent().unwrap().to_path_buf();

    f.faults(TestHooks {
        fail_cleanup_stage: Some(Arc::new(|jdir| {
            if jdir.file_name().is_some_and(|n| n.to_string_lossy().ends_with("-look")) {
                Some(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "av scan holding pre"))
            } else {
                None
            }
        })),
        ..TestHooks::default()
    });

    let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await.unwrap_err();
    f.faults(TestHooks::default());

    assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "must still return conflicts: {}", err.message);
    let run_after = f.run(RUN).await.unwrap();
    let wb = &run_after["writeBack"];
    assert_eq!(wb["state"], "conflict", "{wb}");
    assert!(!wb.to_string().contains("-look"), "run record must not contain look_id: {wb}");

    let rows_with_fail = wb["conflicts"].as_array().unwrap().clone();
    let mut paths: Vec<&str> = rows_with_fail.iter().map(|r| r["path"].as_str().unwrap()).collect();
    paths.sort();
    assert_eq!(paths, vec!["A.txt", "B.txt"], "{wb}");

    // Leftover `-look` dir is still on disk with `journal.discarded`.
    let leftover: Vec<String> =
        fs::read_dir(base.join("journal")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(leftover.len(), 1, "expected 1 leftover -look dir: {leftover:?}");
    assert!(leftover[0].ends_with("-look"), "{leftover:?}");
    assert!(base.join("journal").join(&leftover[0]).join("journal.discarded").is_file());

    // Next publish runs `settle_journals`, which deletes the leftover `-look` dir cleanly,
    // and returns the exact same conflict rows item by item.
    let err_clean = f.click("publish").await.unwrap_err();
    assert_eq!(err_clean.code, Some("WRITEBACK_CONFLICT"), "{}", err_clean.message);
    assert!(list_dir_entries(&base.join("journal")).is_empty(), "settle_journals must clean leftover -look dir");

    let run_clean = f.run(RUN).await.unwrap();
    let rows_clean = run_clean["writeBack"]["conflicts"].as_array().unwrap();
    assert_eq!(rows_with_fail, *rows_clean, "conflict rows must match clean run item by item");
    f.finished().await;
}

// 23. L9CK2R3 #3: when `look_only` fails cleanup with empty conflicts, or fails with a disk error,
//     the record is a retryable `failed` ("没有写回…再试"), never `unfinished`, and contains no `-look`.
#[tokio::test(flavor = "multi_thread")]
async fn look_cleanup_failure_without_conflicts_or_other_error_reports_failed_not_unfinished() {
    // Subcase A: PermissionDenied during cleanup when rescan finds 0 conflicts.
    {
        let f = Fixture::new("l9ck2r3-clean-fail-empty").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
        f.delivered(|cand| {
            fs::write(cand.join("A.txt"), "member-A\n").unwrap();
            fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        })
        .await;

        fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let seen_a = f.seen_of("A.txt").await;
        fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

        let user_dir = f.user.clone();
        f.faults(TestHooks {
            fail_cleanup_stage: Some(Arc::new(move |jdir| {
                if jdir.file_name().is_some_and(|n| n.to_string_lossy().ends_with("-look")) {
                    Some(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "av scan holding pre"))
                } else {
                    // Right as `apply` cleans up after detecting B.txt conflict, revert both files
                    // so `look_only` finds 0 conflicts and then fails cleanup.
                    let _ = fs::write(user_dir.join("A.txt"), "base-A\n");
                    let _ = fs::write(user_dir.join("B.txt"), "base-B\n");
                    None
                }
            })),
            ..TestHooks::default()
        });

        let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await.unwrap_err();
        f.faults(TestHooks::default());

        assert_ne!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
        let run = f.run(RUN).await.unwrap();
        let wb = &run["writeBack"];
        assert_eq!(wb["state"], "failed", "must be failed, never unfinished: {wb}");
        let msg = wb["message"].as_str().unwrap();
        assert!(msg.contains("没有写回") && msg.contains("再试"), "{msg}");
        assert!(!wb.to_string().contains("-look"), "run record must not contain look_id: {wb}");

        // Retry publish succeeds and settles the leftover `-look` dir cleanly.
        f.click("publish").await.unwrap();
        assert_eq!(read(f.user.join("A.txt")), "member-A\n");
        assert_eq!(read(f.user.join("B.txt")), "member-B\n");
        f.finished().await;
    }

    // Subcase B: disk error during `look_only` cleanup with 0 conflicts -> `failed` with disk error reason, no `-look`.
    {
        let f = Fixture::new("l9ck2r3-clean-fail-disk").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
        f.delivered(|cand| {
            fs::write(cand.join("A.txt"), "member-A\n").unwrap();
            fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        })
        .await;

        fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let seen_a = f.seen_of("A.txt").await;
        fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

        let user_dir = f.user.clone();
        f.faults(TestHooks {
            fail_cleanup_stage: Some(Arc::new(move |jdir| {
                if jdir.file_name().is_some_and(|n| n.to_string_lossy().ends_with("-look")) {
                    Some(std::io::Error::other("disk i/o"))
                } else {
                    let _ = fs::write(user_dir.join("A.txt"), "base-A\n");
                    let _ = fs::write(user_dir.join("B.txt"), "base-B\n");
                    None
                }
            })),
            ..TestHooks::default()
        });

        let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await.unwrap_err();
        f.faults(TestHooks::default());

        assert_ne!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
        let run = f.run(RUN).await.unwrap();
        let wb = &run["writeBack"];
        assert_eq!(wb["state"], "failed", "must be failed, never unfinished: {wb}");
        let msg = wb["message"].as_str().unwrap();
        assert!(msg.contains("没有写回") && msg.contains("磁盘报错") && msg.contains("再试"), "{msg}");
        assert!(!wb.to_string().contains("-look"), "run record must not contain look_id: {wb}");
        f.finished().await;
    }
}
