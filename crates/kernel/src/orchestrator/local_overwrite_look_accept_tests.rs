//! Independent acceptance tests for L9CK2R (Items 5, 7, 8, 9):
//! - Item 5 (D): leftover `-look` dirs (marked, unmarked, locked) followed by `publish` & `overwrite`
//! - Item 7 (E): user-facing messages when `look_only` fails (IO error, busy/dir locked, cancelled)
//! - Item 8 (F): 60 conflicts (1 initial -> 59 added -> full 60) + special names (case, NFC/NFD, spaces, trailing dot)
//! - Item 9: no ping-pong replay + edit-3rd-file variant + revert-A-to-base/member variants.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::local_publish_tests::{RUN, read};
use super::local_run_tests::Fixture;
use crate::local::publish::{self, Landing};
use crate::local::writeback::TestHooks;

fn conflict_paths(run: &Value) -> Vec<String> {
    run["writeBack"]["conflicts"].as_array().unwrap().iter().map(|r| r["path"].as_str().unwrap().to_string()).collect()
}

fn journal_root_of(run: &Value) -> PathBuf {
    PathBuf::from(run["workspace"].as_str().unwrap()).parent().unwrap().join("journal")
}

// Item 5 (D): Three kinds of leftover `-look` dirs (marked, unmarked with pre/0, locked with share_mode(0))
// followed by both `publish` and `overwrite`. None may block or mislead the user with BadRequest.
#[tokio::test(flavor = "multi_thread")]
async fn item5_d_leftover_look_dirs_then_publish_and_overwrite() {
    #[derive(Clone, Copy, Debug)]
    enum LeftoverKind {
        Marked,
        UnmarkedWithPre,
        MarkedLocked,
    }

    for kind in [LeftoverKind::Marked, LeftoverKind::UnmarkedWithPre, LeftoverKind::MarkedLocked] {
        // Subcase 1: leftover -> `publish`
        {
            let f = Fixture::new(&format!("acc-d-pub-{kind:?}")).await;
            fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
            f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;

            let run0 = f.run(RUN).await.unwrap();
            let jroot = journal_root_of(&run0);
            let look_dir = jroot.join("wb-stale-1234567890ab-look");
            fs::create_dir_all(look_dir.join("pre")).unwrap();
            fs::write(look_dir.join("pre/0"), b"stale-pre-bytes").unwrap();
            if matches!(kind, LeftoverKind::Marked | LeftoverKind::MarkedLocked) {
                fs::write(look_dir.join("journal.discarded"), b"").unwrap();
            }

            #[cfg(windows)]
            let _lock = if matches!(kind, LeftoverKind::MarkedLocked) {
                use std::os::windows::fs::OpenOptionsExt;
                Some(fs::OpenOptions::new().read(true).write(true).share_mode(0).open(look_dir.join("pre/0")).unwrap())
            } else {
                None
            };

            let res = f.click("publish").await;
            let run_after = f.run(RUN).await.unwrap();
            let msg = run_after["writeBack"]["message"].as_str().unwrap_or("");
            eprintln!("ITEM5_PUB {kind:?}: res={:?} state={} msg={msg}", res.as_ref().map(|_| "Ok"), run_after["writeBack"]["state"]);
            assert!(res.is_ok(), "publish must succeed despite leftover {kind:?}: {res:?}");
            assert_eq!(read(f.user.join("A.txt")), "member-A\n");
            assert!(!run_after["writeBack"].to_string().contains("-look"));
            if matches!(kind, LeftoverKind::Marked) {
                assert!(!look_dir.exists(), "marked leftover must be cleaned by publish settle");
            }
            #[cfg(windows)]
            drop(_lock);
            let _ = fs::remove_dir_all(&look_dir);
            f.finished().await;
        }

        // Subcase 2: leftover -> `overwrite`
        {
            let f = Fixture::new(&format!("acc-d-ovw-{kind:?}")).await;
            fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
            f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;

            fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
            assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
            let seen_a = f.seen_of("A.txt").await;

            let run0 = f.run(RUN).await.unwrap();
            let jroot = journal_root_of(&run0);
            let look_dir = jroot.join("wb-stale-abcdef012345-look");
            fs::create_dir_all(look_dir.join("pre")).unwrap();
            fs::write(look_dir.join("pre/0"), b"stale-pre-bytes").unwrap();
            if matches!(kind, LeftoverKind::Marked | LeftoverKind::MarkedLocked) {
                fs::write(look_dir.join("journal.discarded"), b"").unwrap();
            }

            #[cfg(windows)]
            let _lock = if matches!(kind, LeftoverKind::MarkedLocked) {
                use std::os::windows::fs::OpenOptionsExt;
                Some(fs::OpenOptions::new().read(true).write(true).share_mode(0).open(look_dir.join("pre/0")).unwrap())
            } else {
                None
            };

            let res = f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await;
            let run_after = f.run(RUN).await.unwrap();
            let msg = run_after["writeBack"]["message"].as_str().unwrap_or("");
            eprintln!("ITEM5_OVW {kind:?}: res={:?} state={} msg={msg}", res.as_ref().map(|_| "Ok"), run_after["writeBack"]["state"]);
            assert!(res.is_ok(), "overwrite must succeed despite leftover {kind:?}: {res:?}");
            assert_eq!(read(f.user.join("A.txt")), "member-A\n");
            assert!(!run_after["writeBack"].to_string().contains("-look"));
            if matches!(kind, LeftoverKind::Marked) {
                assert!(!look_dir.exists(), "marked leftover must be cleaned by overwrite settle");
            }
            #[cfg(windows)]
            drop(_lock);
            let _ = fs::remove_dir_all(&look_dir);
            f.finished().await;
        }
    }
}

// Item 7 (E): Capture exact user-facing messages when `look_only` fails on:
// (a) read IO error during `copy_hashed` (file grows while being read in `look_only`)
// (b) file busy / `-look` dir busy
// (c) cancelled (`publish::land` with `stopped = || true`).
#[tokio::test(flavor = "multi_thread")]
async fn item7_e_look_failure_user_messages_truthfulness() {
    // (a) Read IO error during `look_only` (`copy_hashed` hits `source grew while copying` -> WritebackError::Io { at: Some("A.txt") }).
    {
        let f = Fixture::new("acc-e-read-io").await;
        // 8 MiB file so `copy_hashed` takes multiple read chunks and reliably sees growth.
        let big = vec![b'x'; 8 * 1024 * 1024];
        fs::write(f.user.join("A.txt"), &big).unwrap();
        fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
        f.delivered(|cand| {
            fs::write(cand.join("A.txt"), "member-A\n").unwrap();
            fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        })
        .await;

        let mut user_a = big;
        user_a[0] = b'y';
        fs::write(f.user.join("A.txt"), &user_a).unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let a_path = f.user.join("A.txt");
        let started = Arc::new(AtomicBool::new(false));
        let started_hook = started.clone();

        // Trigger background appender right as `apply` finishes its conflict cleanup and hands off to `full_conflicts` (`look_only`).
        f.faults(TestHooks {
            fail_cleanup_stage: Some(Arc::new(move |jdir| {
                if !jdir.file_name().is_some_and(|n| n.to_string_lossy().ends_with("-look")) && !started_hook.swap(true, Ordering::SeqCst) {
                    let p = a_path.clone();
                    let s = stop_bg.clone();
                    std::thread::spawn(move || {
                        use std::io::Write;
                        while !s.load(Ordering::Relaxed) {
                            if let Ok(mut file) = fs::OpenOptions::new().append(true).open(&p) {
                                let _ = file.write_all(b"grow");
                            }
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    });
                }
                None
            })),
            ..TestHooks::default()
        });

        let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err();
        stop.store(true, Ordering::SeqCst);
        f.faults(TestHooks::default());

        let run = f.run(RUN).await.unwrap();
        let wb = &run["writeBack"];
        let msg = wb["message"].as_str().unwrap_or("");
        eprintln!("ITEM7_READ_IO_INVALID_DATA_E2E: code={:?} state={} msg={msg}", err.code, wb["state"]);
        assert_eq!(wb["state"], "failed");
        assert!(!wb.to_string().contains("-look"));
        for forbidden in ["临时文件", "新建", "处理“", "改名或删除"] {
            assert!(!msg.contains(forbidden), "Blocker E: look_only message must not contain `{forbidden}`: {msg}");
        }
        assert!(msg.contains("没有写回，你的文件夹保持原样。"), "{msg}");
        assert!(msg.contains("读“A.txt”时，磁盘报错："), "{msg}");
        assert!(msg.contains("请在恢复区点“写回文件夹”再试。"), "{msg}");
        f.finished().await;
    }

    // (a2) Direct `publish_look` failure matrix: `Io{at:Some}` (`InvalidData`, `PermissionDenied`, `NotFound`),
    // `Io{at:None}`, and `Unfinished{error:Some}` — assert none mention actions `look_only` never performs.
    {
        use crate::local::publish::publish_look::look_failure_record_for_test;
        use crate::local::writeback::WritebackError;
        use std::io;

        let root = crate::util::test_dir("acc-e-matrix-root");
        let base = crate::util::test_dir("acc-e-matrix-base");
        fs::write(root.join("A.txt"), "user-A\n").unwrap();

        let cases: [(&str, WritebackError, &[&str], &[&str]); 5] = [
            (
                "Io{at:Some,InvalidData}",
                WritebackError::Io {
                    context: "capture pre-image".into(),
                    at: Some("A.txt".into()),
                    error: io::Error::new(io::ErrorKind::InvalidData, "source grew while copying"),
                },
                &["没有写回，你的文件夹保持原样。", "读“A.txt”时，磁盘报错：", "请在恢复区点“写回文件夹”再试。"],
                &["临时文件", "新建", "处理“", "改名或删除"],
            ),
            (
                "Io{at:Some,PermissionDenied}",
                WritebackError::Io {
                    context: "stat target".into(),
                    at: Some("A.txt".into()),
                    error: io::Error::new(io::ErrorKind::PermissionDenied, "access denied"),
                },
                &["没有写回，你的文件夹保持原样。", "系统不让程序读取“A.txt”", "请在恢复区点“写回文件夹”再试。"],
                &["临时文件", "新建", "处理“", "改名或删除", "被占用"],
            ),
            (
                "Io{at:Some,NotFound}",
                WritebackError::Io {
                    context: "capture pre-image".into(),
                    at: Some("A.txt".into()),
                    error: io::Error::new(io::ErrorKind::NotFound, "file disappeared"),
                },
                &["没有写回，你的文件夹保持原样。", "读“A.txt”时，磁盘报错：", "请在恢复区点“写回文件夹”再试。"],
                &["临时文件", "新建", "处理“", "改名或删除"],
            ),
            (
                "Io{at:None}",
                WritebackError::Io { context: "create journal dir".into(), at: None, error: io::Error::other("disk full") },
                &["没有写回，你的文件夹保持原样。", "程序数据所在的磁盘报错：", "请在恢复区点“写回文件夹”再试。"],
                &["临时文件", "新建", "处理“", "改名或删除"],
            ),
            (
                "Unfinished{error:Some}",
                WritebackError::Unfinished {
                    conflicts: Vec::new(),
                    cause: Some("cleanup failed".into()),
                    not_restored: Vec::new(),
                    error: Some(io::Error::new(io::ErrorKind::PermissionDenied, "cleanup denied")),
                    refused: None,
                },
                &["没有写回，你的文件夹保持原样。", "程序数据所在的磁盘报错：", "请在恢复区点“写回文件夹”再试。"],
                &["临时文件", "新建", "处理“", "改名或删除"],
            ),
        ];

        for (label, err, must_have, forbidden) in cases {
            let rec = look_failure_record_for_test(&root, &base, "wb-e-matrix", err);
            let msg = rec["message"].as_str().unwrap_or("");
            eprintln!("ITEM7_MATRIX {label}: state={} msg={msg}", rec["state"]);
            assert_eq!(rec["state"], "failed", "{label}: {rec}");
            assert!(!rec.to_string().contains("-look"), "{label} leaked -look: {rec}");
            for want in must_have {
                assert!(msg.contains(want), "{label}: expected `{want}` in: {msg}");
            }
            for bad in forbidden {
                assert!(!msg.contains(bad), "{label}: forbidden `{bad}` appeared in: {msg}");
            }
        }
    }

    // (b) Unreadable file during `look_only`:
    // - Windows: exclusive open (`share_mode(0)`) -> `busy` + busy list.
    // - Unix: `chmod 000` (PermissionDenied / EACCES) -> `failed` + `denied` list + truthful read-only message.
    {
        let f = Fixture::new("acc-e-busy").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
        f.delivered(|cand| {
            fs::write(cand.join("A.txt"), "member-A\n").unwrap();
            fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        })
        .await;
        fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _hold_a = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(f.user.join("A.txt")).unwrap();
            let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err();
            let run = f.run(RUN).await.unwrap();
            let wb = &run["writeBack"];
            let msg = wb["message"].as_str().unwrap_or("");
            eprintln!("ITEM7_BUSY_FILE: code={:?} state={} msg={msg}", err.code, wb["state"]);
            assert_eq!(wb["state"], "busy");
            assert_eq!(wb["busy"], json!(["A.txt"]));
            assert!(msg.contains("没有写回，你的文件夹保持原样。"), "{msg}");
            assert!(msg.contains("写回文件夹"), "{msg}");
            for forbidden in ["临时文件", "新建", "处理“", "改名或删除"] {
                assert!(!msg.contains(forbidden), "busy look_only message must not contain `{forbidden}`: {msg}");
            }
            assert!(!wb.to_string().contains("-look"));
            drop(_hold_a);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p = f.user.join("A.txt");
            let orig = fs::metadata(&p).unwrap().permissions();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
            if fs::File::open(&p).is_err() {
                let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err();
                let run = f.run(RUN).await.unwrap();
                let wb = &run["writeBack"];
                let msg = wb["message"].as_str().unwrap_or("");
                eprintln!("ITEM7_DENIED_FILE: code={:?} state={} msg={msg}", err.code, wb["state"]);
                assert_ne!(err.code, Some("WRITEBACK_CONFLICT"), "{msg}");
                assert_eq!(wb["state"], "failed");
                assert_eq!(wb["denied"], json!(["A.txt"]));
                assert!(msg.contains("没有写回，你的文件夹保持原样。"), "{msg}");
                assert!(msg.contains("系统不让程序读取“A.txt”"), "{msg}");
                assert!(msg.contains("写回文件夹"), "{msg}");
                for forbidden in ["临时文件", "新建", "处理“", "改名或删除"] {
                    assert!(!msg.contains(forbidden), "denied look_only message must not contain `{forbidden}`: {msg}");
                }
                assert!(!wb.to_string().contains("-look"));
            }
            fs::set_permissions(&p, orig).unwrap();
        }
        f.finished().await;
    }

    // (c) Cancelled (`publish::land` with `stopped = || true`).
    {
        let f = Fixture::new("acc-e-cancelled").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
        let run = f.run(RUN).await.unwrap();
        let base = super::git_run::Base {
            workspace: run["workspace"].as_str().unwrap().to_string(),
            repository: run["repository"].as_str().unwrap().to_string(),
            original_branch: run["originalBranch"].as_str().unwrap().to_string(),
            original_sha: run["originalSha"].as_str().unwrap().to_string(),
        };
        let integration = super::git_run::RunIntegration::reconnect(
            &base,
            Path::new(run["candidatePath"].as_str().unwrap()),
            run["candidateBranch"].as_str().unwrap(),
            run["candidateSha"].as_str().unwrap(),
        )
        .await
        .unwrap();
        let landing = publish::land(&f.state, &integration, &run, None, || true).await;
        let Landing::Waiting(record) = landing else { panic!("expected Waiting on cancelled") };
        eprintln!("ITEM7_CANCELLED: state={} msg={}", record["state"], record["message"]);
        assert_eq!(record["state"], "stopped");
        assert!(record["message"].as_str().unwrap().contains("本轮已取消") && record["message"].as_str().unwrap().contains("保持原样"));
        assert!(!record.to_string().contains("-look"));
        f.finished().await;
    }
}

// Item 8 (F): 60 conflicts (1 initial -> 59 added -> look_only returns all 60, stable order/spelling,
// no duplicates, no non-conflicting files) + special names (case diff, Unicode NFC/NFD, spaces, trailing dot).
#[tokio::test(flavor = "multi_thread")]
async fn item8_f_sixty_conflicts_and_special_names() {
    // Part A: 60 conflicts starting from 1 initial conflict + 1 clean file.
    {
        let f = Fixture::new("acc-f-sixty").await;
        for i in 0..60 {
            fs::write(f.user.join(format!("f{i:02}.txt")), format!("base-{i}\n")).unwrap();
        }
        fs::write(f.user.join("clean.txt"), "base-clean\n").unwrap();
        f.delivered(|cand| {
            for i in 0..60 {
                fs::write(cand.join(format!("f{i:02}.txt")), format!("member-{i}\n")).unwrap();
            }
            fs::write(cand.join("clean.txt"), "member-clean\n").unwrap();
        })
        .await;

        // Initially only f00.txt conflicts.
        fs::write(f.user.join("f00.txt"), "user-00\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let run1 = f.run(RUN).await.unwrap();
        let rows1 = run1["writeBack"]["conflicts"].as_array().unwrap().clone();
        assert_eq!(rows1.len(), 1);
        assert_eq!(rows1[0]["path"], "f00.txt");
        let seen_00 = f.seen_of("f00.txt").await;

        // Now modify the other 59 files before submitting overwrite for f00.txt.
        for i in 1..60 {
            fs::write(f.user.join(format!("f{i:02}.txt")), format!("user-{i:02}\n")).unwrap();
        }
        let err = f.click_overwrite(json!([{"path": "f00.txt", "choice": "useMember", "seen": seen_00}])).await.unwrap_err();
        assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);

        let run2 = f.run(RUN).await.unwrap();
        let rows2 = run2["writeBack"]["conflicts"].as_array().unwrap().clone();
        assert_eq!(rows2.len(), 60, "must report all 60 conflicts");
        let paths2 = conflict_paths(&run2);
        let unique: std::collections::BTreeSet<&String> = paths2.iter().collect();
        assert_eq!(unique.len(), 60, "no duplicate paths");
        assert!(!paths2.iter().any(|p| p == "clean.txt"), "non-conflicting clean.txt must not appear");
        assert_eq!(rows2[0], rows1[0], "f00.txt row must match first refusal identically");

        // Compare order & exact rows against a fresh `publish`.
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let run3 = f.run(RUN).await.unwrap();
        let rows3 = run3["writeBack"]["conflicts"].as_array().unwrap().clone();
        assert_eq!(rows2, rows3, "look_only 60-conflict list must match clean publish order and rows identically");
        assert_eq!(read(f.user.join("clean.txt")), "base-clean\n");
        f.finished().await;
    }

    // Part B: Special names (case diff, Unicode NFC/NFD, spaces in filename).
    {
        let f = Fixture::new("acc-f-special").await;
        let nfc = "caf\u{00E9}.txt";
        let nfd = "cafe\u{0301}.txt";
        let spaced = "my doc.txt";
        fs::write(f.user.join("CaseFile.txt"), "base-case\n").unwrap();
        fs::write(f.user.join(nfc), "base-nfc\n").unwrap();
        fs::write(f.user.join(spaced), "base-spaced\n").unwrap();
        // On NTFS (Windows), NFC and NFD are distinct filenames; check if we can create NFD alongside NFC.
        let nfd_distinct =
            fs::write(f.user.join(nfd), "base-nfd\n").is_ok() && fs::read_dir(&f.user).unwrap().filter_map(|e| e.ok()).count() >= 4;

        f.delivered(|cand| {
            fs::write(cand.join("CaseFile.txt"), "member-case\n").unwrap();
            fs::write(cand.join(nfc), "member-nfc\n").unwrap();
            fs::write(cand.join(spaced), "member-spaced\n").unwrap();
            if nfd_distinct {
                fs::write(cand.join(nfd), "member-nfd\n").unwrap();
            }
        })
        .await;

        // Rename CaseFile.txt -> CASEFILE.TXT on case-insensitive volume and modify it.
        if crate::local::writeback::volume_ignores_case(&f.user) {
            fs::rename(f.user.join("CaseFile.txt"), f.user.join("CaseFile.tmp")).unwrap();
            fs::rename(f.user.join("CaseFile.tmp"), f.user.join("CASEFILE.TXT")).unwrap();
            fs::write(f.user.join("CASEFILE.TXT"), "user-case\n").unwrap();
        } else {
            fs::write(f.user.join("CaseFile.txt"), "user-case\n").unwrap();
        }
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let run1 = f.run(RUN).await.unwrap();
        let row_case_1 = run1["writeBack"]["conflicts"].as_array().unwrap()[0].clone();
        assert_eq!(row_case_1["path"], "CaseFile.txt");
        let seen_case = f.seen_of("CaseFile.txt").await;

        // Now modify NFC, spaced, and (if distinct) NFD.
        fs::write(f.user.join(nfc), "user-nfc\n").unwrap();
        fs::write(f.user.join(spaced), "user-spaced\n").unwrap();
        if nfd_distinct {
            fs::write(f.user.join(nfd), "user-nfd\n").unwrap();
        }

        let err = f.click_overwrite(json!([{"path": "CaseFile.txt", "choice": "useMember", "seen": seen_case}])).await.unwrap_err();
        assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
        let run2 = f.run(RUN).await.unwrap();
        let rows2 = run2["writeBack"]["conflicts"].as_array().unwrap();
        let paths2 = conflict_paths(&run2);
        eprintln!("ITEM8_SPECIAL (nfd_distinct={nfd_distinct}): paths={paths2:?}");
        assert!(rows2.iter().any(|r| r == &row_case_1), "CaseFile.txt row must stay identical");
        assert!(paths2.contains(&nfc.to_string()));
        assert!(paths2.contains(&spaced.to_string()));
        if nfd_distinct {
            assert!(paths2.contains(&nfd.to_string()));
            assert_eq!(paths2.len(), 4);
        } else {
            assert_eq!(paths2.len(), 3);
        }
        f.finished().await;
    }
}

// Item 9: Replay Suggestion #1 (no ping-pong) + variants:
// - Variant 1: after viewing [A, B], user edits C before submitting -> list becomes [A, B, C] -> finishes in 1 shot.
// - Variant 2a: user edits B AND reverts A to base -> list becomes [B] only.
// - Variant 2b: user edits B AND changes A to member's exact content -> list becomes [B] only.
#[tokio::test(flavor = "multi_thread")]
async fn item9_no_ping_pong_and_variants() {
    // Replay + Variant 1 (edit C after viewing [A, B]).
    {
        let f = Fixture::new("acc-item9-abc").await;
        for name in ["A.txt", "B.txt", "C.txt", "D.txt"] {
            fs::write(f.user.join(name), format!("base-{name}\n")).unwrap();
        }
        f.delivered(|cand| {
            for name in ["A.txt", "B.txt", "C.txt", "D.txt"] {
                fs::write(cand.join(name), format!("member-{name}\n")).unwrap();
            }
        })
        .await;

        fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let step1 = conflict_paths(&f.run(RUN).await.unwrap());
        assert_eq!(step1, vec!["A.txt"]);

        let seen_a = f.seen_of("A.txt").await;
        fs::write(f.user.join("B.txt"), "user-B\n").unwrap();
        assert_eq!(
            f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await.unwrap_err().code,
            Some("WRITEBACK_CONFLICT")
        );
        let step2 = conflict_paths(&f.run(RUN).await.unwrap());
        assert_eq!(step2, vec!["A.txt", "B.txt"]);

        let seen_a2 = f.seen_of("A.txt").await;
        let seen_b2 = f.seen_of("B.txt").await;
        // Variant 1: edit C before submitting [A, B].
        fs::write(f.user.join("C.txt"), "user-C\n").unwrap();
        assert_eq!(
            f.click_overwrite(json!([
                {"path": "A.txt", "choice": "useMember", "seen": seen_a2},
                {"path": "B.txt", "choice": "useMember", "seen": seen_b2},
            ]))
            .await
            .unwrap_err()
            .code,
            Some("WRITEBACK_CONFLICT")
        );
        let step3 = conflict_paths(&f.run(RUN).await.unwrap());
        assert_eq!(step3, vec!["A.txt", "B.txt", "C.txt"]);

        let seen_a3 = f.seen_of("A.txt").await;
        let seen_b3 = f.seen_of("B.txt").await;
        let seen_c3 = f.seen_of("C.txt").await;
        f.click_overwrite(json!([
            {"path": "A.txt", "choice": "useMember", "seen": seen_a3},
            {"path": "B.txt", "choice": "keepMine"},
            {"path": "C.txt", "choice": "useMember", "seen": seen_c3},
        ]))
        .await
        .unwrap();
        assert_eq!(read(f.user.join("A.txt")), "member-A.txt\n");
        assert_eq!(read(f.user.join("B.txt")), "user-B\n");
        assert_eq!(read(f.user.join("C.txt")), "member-C.txt\n");
        assert_eq!(read(f.user.join("D.txt")), "member-D.txt\n");
        let _ = seen_b3;
        eprintln!("ITEM9_ABC: step1={step1:?} step2={step2:?} step3={step3:?} -> written");
        f.finished().await;
    }

    // Variant 2a: revert A to base while editing B -> list drops A, reports only [B.txt].
    {
        let f = Fixture::new("acc-item9-revert-base").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
        f.delivered(|cand| {
            fs::write(cand.join("A.txt"), "member-A\n").unwrap();
            fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        })
        .await;
        fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        assert_eq!(conflict_paths(&f.run(RUN).await.unwrap()), vec!["A.txt"]);

        // User reverts A back to base AND edits B, then submits keepMine for A.
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        fs::write(f.user.join("B.txt"), "user-B\n").unwrap();
        assert_eq!(f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let step2 = conflict_paths(&f.run(RUN).await.unwrap());
        eprintln!("ITEM9_REVERT_BASE: step2={step2:?}");
        assert_eq!(step2, vec!["B.txt"]);
        f.finished().await;
    }

    // Variant 2b: edit A to match member's exact content while editing B -> `already_there` excludes A -> [B.txt] only.
    {
        let f = Fixture::new("acc-item9-match-member").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
        f.delivered(|cand| {
            fs::write(cand.join("A.txt"), "member-A\n").unwrap();
            fs::write(cand.join("B.txt"), "member-B\n").unwrap();
        })
        .await;
        fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        assert_eq!(conflict_paths(&f.run(RUN).await.unwrap()), vec!["A.txt"]);

        fs::write(f.user.join("A.txt"), "member-A\n").unwrap();
        fs::write(f.user.join("B.txt"), "user-B\n").unwrap();
        assert_eq!(f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        let step2 = conflict_paths(&f.run(RUN).await.unwrap());
        eprintln!("ITEM9_MATCH_MEMBER: step2={step2:?}");
        assert_eq!(step2, vec!["B.txt"]);
        f.finished().await;
    }
}

// L9CK2R4 #4 (M11): if a file changes to match the member's version in the window AFTER
// `still_to_write` and BEFORE `full_conflicts`, `publish_look::full_conflicts`'s
// `!already_there(root, c)` filter must drop it so it is not falsely reported as a conflict.
#[tokio::test(flavor = "multi_thread")]
async fn m11_file_matching_member_between_still_to_write_and_full_conflicts_is_excluded() {
    let f = Fixture::new("l9ck2r4-m11-window").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    fs::write(f.user.join("B.txt"), "base-B\n").unwrap();
    f.delivered(|cand| {
        fs::write(cand.join("A.txt"), "member-A\n").unwrap();
        fs::write(cand.join("B.txt"), "member-B\n").unwrap();
    })
    .await;

    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    assert_eq!(conflict_paths(&f.run(RUN).await.unwrap()), vec!["A.txt"]);

    // Cause a fresh conflict on B.txt; during `apply`'s conflict cleanup (which happens strictly
    // after `still_to_write` and strictly before `full_conflicts`), rewrite A.txt to match member-A.
    fs::write(f.user.join("B.txt"), "user-B\n").unwrap();
    let a_path = f.user.join("A.txt");
    let rewritten = Arc::new(AtomicBool::new(false));
    let rewritten_hook = rewritten.clone();
    f.faults(TestHooks {
        fail_cleanup_stage: Some(Arc::new(move |jdir| {
            if !jdir.file_name().is_some_and(|n| n.to_string_lossy().ends_with("-look")) && !rewritten_hook.swap(true, Ordering::SeqCst) {
                fs::write(&a_path, "member-A\n").unwrap();
            }
            None
        })),
        ..TestHooks::default()
    });

    let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err();
    f.faults(TestHooks::default());
    assert!(rewritten.load(Ordering::SeqCst), "hook should have fired between still_to_write and full_conflicts");
    assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);

    let step2 = conflict_paths(&f.run(RUN).await.unwrap());
    assert_eq!(step2, vec!["B.txt"], "A.txt already matches member's version and must be filtered out: {step2:?}");
    f.finished().await;
}
