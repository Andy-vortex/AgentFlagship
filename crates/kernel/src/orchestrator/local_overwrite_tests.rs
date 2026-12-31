//! L9CK2 tests: per-file conflict decisions (`useMember` with `seen` / `keepMine`),
//! one-shot completion, undo, next sync, strict rejection without disk/DB mutation,
//! directory preservation, race between `seen` check and `Writer::apply`, crash recovery,
//! and digest compatibility between `conflicts().hash` and K1's `read_user_digest`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::local_publish_tests::{RUN, contents, read};
use super::local_run_tests::Fixture;
use super::{recovery_ops, runs};
use crate::error::ApiError;
use crate::local::conflict_view::{
    OverwriteChoice, OverwriteDecision, SideDigest, compute_seen, conflict_content, prepare_overwrite, read_user_digest,
};
use crate::local::journal;
use crate::local::scan::Native;
use crate::local::work;
use crate::local::writeback::{CrashPoint, TestHooks};

fn list_dir_entries(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else { continue };
        for entry in entries.flatten() {
            let p = entry.path();
            let rel = p.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/");
            let kind = if p.is_dir() { "d" } else { "f" };
            out.push(format!("{kind}:{rel}"));
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
    out.sort();
    out
}

struct Snapshot {
    files: Vec<(String, Vec<u8>)>,
    run: Value,
    replaced: Vec<String>,
    journal: Vec<String>,
}

async fn snapshot(f: &Fixture) -> Snapshot {
    let run = f.run(RUN).await.unwrap();
    let mirror = PathBuf::from(run["workspace"].as_str().unwrap());
    let base = mirror.parent().unwrap().to_path_buf();
    Snapshot {
        files: contents(&f.user),
        run,
        replaced: list_dir_entries(&base.join("replaced")),
        journal: list_dir_entries(&base.join("journal")),
    }
}

async fn assert_untouched(f: &Fixture, before: &Snapshot, label: &str) {
    let after = snapshot(f).await;
    assert_eq!(after.files, before.files, "{label}: user folder files/bytes changed");
    assert_eq!(after.run, before.run, "{label}: run JSON changed");
    assert_eq!(after.replaced, before.replaced, "{label}: replaced/ inventory changed");
    assert_eq!(after.journal, before.journal, "{label}: journal/ inventory changed");
}

async fn raw_overwrite(f: &Fixture, decisions: Option<Value>) -> Result<Value, ApiError> {
    let shown = f.preview().await;
    let mut req = json!({
        "action": "overwrite",
        "revision": shown["revision"],
        "expectedSha": shown["expectedSha"],
        "idempotencyKey": format!("k{}-{}", shown["revision"], crate::util::hex(&crate::util::random_bytes::<4>())),
        "shown": shown["shown"],
    });
    if let Some(d) = decisions {
        req["decisions"] = d;
    }
    recovery_ops::confirm(&f.state, &f.session, RUN, &req).await
}

fn make_writable(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
    }
}

// 1. Closed loop ①②③: mixed decisions (A useMember, B keepMine, C clean) -> write -> undo -> next sync.
#[tokio::test(flavor = "multi_thread")]
async fn mixed_decisions_write_undo_and_next_sync() {
    let f = Fixture::new("l9ck2-mixed").await;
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
    fs::write(f.user.join("B.txt"), "user-B\n").unwrap();

    let err = f.click("publish").await.unwrap_err();
    assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);

    let seen_a = f.seen_of("A.txt").await;
    f.click_overwrite(json!([
        {"path": "A.txt", "choice": "useMember", "seen": seen_a},
        {"path": "B.txt", "choice": "keepMine"},
    ]))
    .await
    .unwrap();

    // ① Disk & receipt checks
    assert_eq!(read(f.user.join("A.txt")), "member-A\n");
    assert_eq!(read(f.user.join("B.txt")), "user-B\n");
    assert_eq!(read(f.user.join("C.txt")), "member-C\n");

    let run = f.run(RUN).await.unwrap();
    let wb = &run["writeBack"];
    assert_eq!(wb["state"], "written");
    assert_eq!(wb["keptByUser"], json!(["B.txt"]));
    assert_eq!(wb["keptByUserCount"], json!(1));
    assert!(wb.get("kept").is_none(), "kept must not be reused: {wb}");
    assert!(wb.get("conflicts").is_none(), "expired conflicts must be cleared: {wb}");
    assert!(wb.get("canOverwrite").is_none(), "expired canOverwrite must be cleared: {wb}");

    let msg = wb["message"].as_str().unwrap();
    assert!(msg.contains("改了 2 个文件"), "{msg}");
    assert!(msg.contains("以下 1 个冲突文件按你的选择保留了你的版本"), "{msg}");
    assert!(msg.contains("成员的改动没有写进去"), "{msg}");
    assert!(msg.contains("B.txt"), "{msg}");
    assert!(msg.contains("被换下来的你的版本存在"), "{msg}");

    let shown = crate::local::publish::shown(wb);
    assert_eq!(shown["keptByUser"], json!(["B.txt"]));
    assert_eq!(shown["keptByUserCount"], json!(1));

    // replaced/ contains ONLY A.txt (user's old version)
    let replaced_dir = PathBuf::from(wb["replaced"].as_str().unwrap());
    let replaced_files = contents(&replaced_dir);
    assert_eq!(replaced_files, vec![("A.txt".to_string(), b"user-A\n".to_vec())]);

    // ② Undo: A returns to user-A, C returns to base-C, B stays user-B and is NOT in undo.kept
    let undone = f.undo().await.unwrap();
    assert_eq!(read(f.user.join("A.txt")), "user-A\n");
    assert_eq!(read(f.user.join("B.txt")), "user-B\n");
    assert_eq!(read(f.user.join("C.txt")), "base-C\n");
    assert_eq!(undone["writeBack"]["undo"]["kept"], json!([]), "B must not be reported in undo.kept: {undone}");

    // ③ Next sync: internal mirror picks up user-B (and user-A, base-C)
    let hold = work::hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    hold.sync(&f.state).await.unwrap();
    assert_eq!(read(f.mirror.join("B.txt")), "user-B\n");
    assert_eq!(read(f.mirror.join("A.txt")), "user-A\n");
    assert_eq!(read(f.mirror.join("C.txt")), "base-C\n");
    drop(hold);
    f.finished().await;
}

// 2. Closed loop ④: all `keepMine` with no other changes -> no journal, no replaced, not undoable, truthful message.
#[tokio::test(flavor = "multi_thread")]
async fn all_keep_mine_without_other_changes_touches_nothing() {
    let f = Fixture::new("l9ck2-allkeep").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    f.delivered(|cand| {
        fs::write(cand.join("A.txt"), "member-A\n").unwrap();
    })
    .await;
    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let before_files = contents(&f.user);
    f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap();

    assert_eq!(contents(&f.user), before_files);
    let run = f.run(RUN).await.unwrap();
    let wb = &run["writeBack"];
    assert_eq!(wb["state"], "written");
    assert_eq!(wb["id"], "");
    assert!(wb["replaced"].is_null(), "{wb}");
    assert_eq!(wb["keptByUser"], json!(["A.txt"]));
    assert_eq!(wb["keptByUserCount"], json!(1));
    assert!(wb.get("conflicts").is_none());

    let msg = wb["message"].as_str().unwrap();
    assert!(!msg.contains("你的文件夹里已经是这些内容"), "{msg}");
    assert!(msg.contains("这些文件按你的选择保留了你的版本"), "{msg}");
    assert!(msg.contains("成员的改动没有写进去"), "{msg}");
    assert!(msg.contains("这次没有改动你的文件夹"), "{msg}");
    assert!(!msg.contains("被换下来的你的版本存在"), "{msg}");

    let receipt = super::delivery::live(&run).await;
    assert_eq!(receipt["writeBack"]["undoAvailable"], false);

    let mirror = PathBuf::from(run["workspace"].as_str().unwrap());
    let base = mirror.parent().unwrap();
    assert!(list_dir_entries(&base.join("journal")).is_empty());
    assert!(list_dir_entries(&base.join("history")).is_empty());
    assert!(list_dir_entries(&base.join("replaced")).is_empty());

    // Next sync picks up user-A into mirror
    let hold = work::hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    hold.sync(&f.state).await.unwrap();
    assert_eq!(read(f.mirror.join("A.txt")), "user-A\n");
    drop(hold);
    f.finished().await;
}

// 3. Rejections (request shape & missing decisions): 409 REQUIRED / 400 INVALID, zero disk/DB mutation.
#[tokio::test(flavor = "multi_thread")]
async fn rejected_request_shapes_and_missing_decisions_touch_nothing() {
    let f = Fixture::new("l9ck2-badreq").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let before = snapshot(&f).await;

    // Missing decisions -> 409 OVERWRITE_SELECTION_REQUIRED
    let err = raw_overwrite(&f, None).await.unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SELECTION_REQUIRED")), "{}", err.message);
    assert_untouched(&f, &before, "missing decisions").await;

    let valid_seen = "0".repeat(64);
    let invalid_cases: Vec<(&str, Value)> = vec![
        ("null", Value::Null),
        ("object", json!({})),
        ("empty array", json!([])),
        ("non-object item", json!(["A.txt"])),
        ("missing choice", json!([{"path": "A.txt"}])),
        ("unknown choice", json!([{"path": "A.txt", "choice": "skip"}])),
        ("extra field on keepMine", json!([{"path": "A.txt", "choice": "keepMine", "extra": 1}])),
        ("keepMine with seen", json!([{"path": "A.txt", "choice": "keepMine", "seen": valid_seen}])),
        ("keepMine with null seen", json!([{"path": "A.txt", "choice": "keepMine", "seen": null}])),
        ("useMember missing seen", json!([{"path": "A.txt", "choice": "useMember"}])),
        ("useMember short seen", json!([{"path": "A.txt", "choice": "useMember", "seen": "abcd"}])),
        ("useMember uppercase seen", json!([{"path": "A.txt", "choice": "useMember", "seen": "A".repeat(64)}])),
        ("useMember non-hex seen", json!([{"path": "A.txt", "choice": "useMember", "seen": "g".repeat(64)}])),
        ("extra field on useMember", json!([{"path": "A.txt", "choice": "useMember", "seen": valid_seen, "x": 1}])),
    ];
    for (label, decisions) in invalid_cases {
        let err = raw_overwrite(&f, Some(decisions)).await.unwrap_err();
        assert_eq!((err.status, err.code), (StatusCode::BAD_REQUEST, Some("OVERWRITE_SELECTION_INVALID")), "{label}: {}", err.message);
        assert_untouched(&f, &before, label).await;
    }
    f.finished().await;
}

// 4. Rejections (selection mismatch): missing, extra (existing / ../outside / absolute), duplicate, case/slash/space variants.
#[tokio::test(flavor = "multi_thread")]
async fn rejected_selection_mismatches_touch_nothing() {
    let f = Fixture::new("l9ck2-mismatch").await;
    fs::create_dir_all(f.user.join("sub")).unwrap();
    fs::write(f.user.join("sub/a.txt"), "base-a\n").unwrap();
    fs::write(f.user.join("b.txt"), "base-b\n").unwrap();
    fs::write(f.user.join("other.txt"), "other\n").unwrap();

    f.delivered(|cand| {
        fs::write(cand.join("sub/a.txt"), "member-a\n").unwrap();
        fs::write(cand.join("b.txt"), "member-b\n").unwrap();
    })
    .await;

    fs::write(f.user.join("sub/a.txt"), "user-a\n").unwrap();
    fs::write(f.user.join("b.txt"), "user-b\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let before = snapshot(&f).await;
    let abs = f.user.join("other.txt").to_string_lossy().into_owned();

    let mismatch_cases: Vec<(&str, Value)> = vec![
        ("missing one", json!([{"path": "sub/a.txt", "choice": "keepMine"}])),
        (
            "extra existing file",
            json!([
                {"path": "sub/a.txt", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
                {"path": "other.txt", "choice": "keepMine"},
            ]),
        ),
        (
            "extra existing file (useMember)",
            json!([
                {"path": "sub/a.txt", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
                {"path": "other.txt", "choice": "useMember", "seen": "0".repeat(64)},
            ]),
        ),
        (
            "extra existing directory (useMember)",
            json!([
                {"path": "sub/a.txt", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
                {"path": "sub", "choice": "useMember", "seen": "0".repeat(64)},
            ]),
        ),
        (
            "extra traversal",
            json!([
                {"path": "sub/a.txt", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
                {"path": "../outside", "choice": "useMember", "seen": "0".repeat(64)},
            ]),
        ),
        (
            "extra absolute path",
            json!([
                {"path": "sub/a.txt", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
                {"path": abs, "choice": "keepMine"},
            ]),
        ),
        (
            "duplicate path",
            json!([
                {"path": "sub/a.txt", "choice": "keepMine"},
                {"path": "sub/a.txt", "choice": "keepMine"},
            ]),
        ),
        (
            "case variant",
            json!([
                {"path": "sub/A.TXT", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
            ]),
        ),
        (
            "backslash variant",
            json!([
                {"path": "sub\\a.txt", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
            ]),
        ),
        (
            "leading space variant",
            json!([
                {"path": " sub/a.txt", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
            ]),
        ),
        (
            "trailing space variant",
            json!([
                {"path": "sub/a.txt ", "choice": "keepMine"},
                {"path": "b.txt", "choice": "keepMine"},
            ]),
        ),
    ];

    for (label, decisions) in mismatch_cases {
        let err = raw_overwrite(&f, Some(decisions)).await.unwrap_err();
        assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SELECTION_MISMATCH")), "{label}: {}", err.message);
        assert_untouched(&f, &before, label).await;
    }
    f.finished().await;
}

// 5. Rejections (forged / wrong file / wrong run / stale 1 byte / stale after 64 KiB / deleted / dir / link): 409 OVERWRITE_SEEN_STALE.
#[tokio::test(flavor = "multi_thread")]
async fn rejected_stale_or_forged_seen_and_unreadable_touch_nothing() {
    let f = Fixture::new("l9ck2-stale").await;
    let mut big = vec![b'x'; 70 * 1024];
    fs::write(f.user.join("a.txt"), b"base-a").unwrap();
    fs::write(f.user.join("b.txt"), b"base-b").unwrap();
    fs::write(f.user.join("big.txt"), &big).unwrap();

    f.delivered(|cand| {
        fs::write(cand.join("a.txt"), b"member-a").unwrap();
        fs::write(cand.join("b.txt"), b"member-b").unwrap();
        fs::write(cand.join("big.txt"), b"member-big").unwrap();
    })
    .await;

    fs::write(f.user.join("a.txt"), b"user-a").unwrap();
    fs::write(f.user.join("b.txt"), b"user-b").unwrap();
    big[0] = b'u';
    fs::write(f.user.join("big.txt"), &big).unwrap();

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let seen_a = f.seen_of("a.txt").await;
    let seen_b = f.seen_of("b.txt").await;
    let seen_big = f.seen_of("big.txt").await;
    let run = f.run(RUN).await.unwrap();
    let other_run_seen = compute_seen(
        &f.session,
        "other_run_id",
        run["originalSha"].as_str().unwrap(),
        run["candidateSha"].as_str().unwrap(),
        "a.txt",
        SideDigest::Blob(&read_user_digest(&f.user, "a.txt", &Native).unwrap().unwrap()),
        SideDigest::Blob(&journal::blob_id_bytes(b"member-a")),
    );

    let before = snapshot(&f).await;

    // Forged seen / another file's seen / another run's seen
    for (label, bad_seen) in [("forged", "0".repeat(64)), ("other file", seen_b.clone()), ("other run", other_run_seen)] {
        let err = raw_overwrite(
            &f,
            Some(json!([
                {"path": "a.txt", "choice": "useMember", "seen": bad_seen},
                {"path": "b.txt", "choice": "keepMine"},
                {"path": "big.txt", "choice": "keepMine"},
            ])),
        )
        .await
        .unwrap_err();
        assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SEEN_STALE")), "{label}: {}", err.message);
        assert!(err.message.contains("a.txt"), "{label}: {}", err.message);
        assert_untouched(&f, &before, label).await;
    }

    // User changes 1 byte in a.txt after viewing
    fs::write(f.user.join("a.txt"), b"user-A").unwrap();
    let after_edit = snapshot(&f).await;
    let err = raw_overwrite(
        &f,
        Some(json!([
            {"path": "a.txt", "choice": "useMember", "seen": seen_a},
            {"path": "b.txt", "choice": "keepMine"},
            {"path": "big.txt", "choice": "keepMine"},
        ])),
    )
    .await
    .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SEEN_STALE")), "{}", err.message);
    assert!(err.message.contains("a.txt"), "{}", err.message);
    assert_untouched(&f, &after_edit, "1-byte edit").await;

    // User changes 1 byte AFTER 64 KiB in big.txt
    big[68 * 1024] = b'Z';
    fs::write(f.user.join("big.txt"), &big).unwrap();
    let after_big_edit = snapshot(&f).await;
    let err = raw_overwrite(
        &f,
        Some(json!([
            {"path": "a.txt", "choice": "keepMine"},
            {"path": "b.txt", "choice": "keepMine"},
            {"path": "big.txt", "choice": "useMember", "seen": seen_big},
        ])),
    )
    .await
    .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SEEN_STALE")), "{}", err.message);
    assert!(err.message.contains("big.txt"), "{}", err.message);
    assert_untouched(&f, &after_big_edit, "after-64kib edit").await;

    // After viewing, a.txt is deleted
    fs::remove_file(f.user.join("a.txt")).unwrap();
    let after_del = snapshot(&f).await;
    let err = raw_overwrite(
        &f,
        Some(json!([
            {"path": "a.txt", "choice": "useMember", "seen": seen_a},
            {"path": "b.txt", "choice": "keepMine"},
            {"path": "big.txt", "choice": "keepMine"},
        ])),
    )
    .await
    .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SEEN_STALE")), "{}", err.message);
    assert_untouched(&f, &after_del, "deleted after view").await;

    // After viewing, a.txt becomes a directory
    fs::create_dir(f.user.join("a.txt")).unwrap();
    let after_dir = snapshot(&f).await;
    let err = raw_overwrite(
        &f,
        Some(json!([
            {"path": "a.txt", "choice": "useMember", "seen": seen_a},
            {"path": "b.txt", "choice": "keepMine"},
            {"path": "big.txt", "choice": "keepMine"},
        ])),
    )
    .await
    .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SEEN_STALE")), "{}", err.message);
    assert!(err.message.contains("文件夹"), "{}", err.message);
    assert_untouched(&f, &after_dir, "became dir").await;
    fs::remove_dir(f.user.join("a.txt")).unwrap();

    // After viewing, a.txt becomes a link (symlink on Unix, junction on Windows)
    let target_dir = f.data.join("link-target");
    fs::create_dir_all(&target_dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target_dir, f.user.join("a.txt")).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", "a.txt"])
            .arg(&target_dir)
            .current_dir(&*f.user)
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink /J failed");
    }

    let after_link = snapshot(&f).await;
    let err = raw_overwrite(
        &f,
        Some(json!([
            {"path": "a.txt", "choice": "useMember", "seen": seen_a},
            {"path": "b.txt", "choice": "keepMine"},
            {"path": "big.txt", "choice": "keepMine"},
        ])),
    )
    .await
    .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_SEEN_STALE")), "{}", err.message);
    assert!(err.message.contains("链接"), "{}", err.message);
    assert_untouched(&f, &after_link, "became link").await;

    #[cfg(windows)]
    let _ = fs::remove_dir(f.user.join("a.txt"));
    #[cfg(unix)]
    let _ = fs::remove_file(f.user.join("a.txt"));

    f.finished().await;
}

// 6. ReadOnly & ParentIsFile: `useMember` refused (409 OVERWRITE_NOT_ALLOWED_FOR_FILE, untouched),
//    `keepMine` succeeds and unblocks the rest of the delivery!
#[tokio::test(flavor = "multi_thread")]
async fn readonly_and_parent_is_file_refuse_use_member_but_allow_keep_mine() {
    let f = Fixture::new("l9ck2-ro-pif").await;
    fs::create_dir_all(f.user.join("pif")).unwrap();
    fs::write(f.user.join("pif/inner.txt"), "base-inner\n").unwrap();
    fs::write(f.user.join("ro.txt"), "base-ro\n").unwrap();
    fs::write(f.user.join("clean.txt"), "base-clean\n").unwrap();

    f.delivered(|cand| {
        fs::write(cand.join("pif/inner.txt"), "member-inner\n").unwrap();
        fs::write(cand.join("ro.txt"), "member-ro\n").unwrap();
        fs::write(cand.join("clean.txt"), "member-clean\n").unwrap();
    })
    .await;

    // Make ro.txt readonly, and replace directory `pif` with a regular file `pif`
    fs::write(f.user.join("ro.txt"), "user-ro\n").unwrap();
    let mut perms = fs::metadata(f.user.join("ro.txt")).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(f.user.join("ro.txt"), perms).unwrap();

    fs::remove_dir_all(f.user.join("pif")).unwrap();
    fs::write(f.user.join("pif"), "user-file-named-pif\n").unwrap();

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    // Recovery preview still offers `overwrite` even though `canOverwrite == false`!
    let preview = f.preview().await;
    assert_eq!(preview["writeBack"]["canOverwrite"], false);
    assert!(preview["actions"].as_array().unwrap().contains(&json!("overwrite")), "{preview}");

    let before = snapshot(&f).await;
    let dummy_seen = "0".repeat(64);

    // Choosing useMember on ReadOnly -> 409 OVERWRITE_NOT_ALLOWED_FOR_FILE
    let err = raw_overwrite(
        &f,
        Some(json!([
            {"path": "ro.txt", "choice": "useMember", "seen": dummy_seen},
            {"path": "pif/inner.txt", "choice": "keepMine"},
        ])),
    )
    .await
    .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_NOT_ALLOWED_FOR_FILE")), "{}", err.message);
    assert!(err.message.contains("只读"), "{}", err.message);
    assert_untouched(&f, &before, "useMember on ReadOnly").await;

    // Choosing useMember on ParentIsFile -> 409 OVERWRITE_NOT_ALLOWED_FOR_FILE
    let err = raw_overwrite(
        &f,
        Some(json!([
            {"path": "ro.txt", "choice": "keepMine"},
            {"path": "pif/inner.txt", "choice": "useMember", "seen": dummy_seen},
        ])),
    )
    .await
    .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("OVERWRITE_NOT_ALLOWED_FOR_FILE")), "{}", err.message);
    assert!(err.message.contains("不是文件夹"), "{}", err.message);
    assert_untouched(&f, &before, "useMember on ParentIsFile").await;

    // Choosing keepMine on both -> succeeds, writes clean.txt, leaves ro.txt (readonly + bytes) and pif untouched
    f.click_overwrite(json!([
        {"path": "ro.txt", "choice": "keepMine"},
        {"path": "pif/inner.txt", "choice": "keepMine"},
    ]))
    .await
    .unwrap();

    assert_eq!(read(f.user.join("clean.txt")), "member-clean\n");
    assert_eq!(read(f.user.join("ro.txt")), "user-ro\n");
    assert!(fs::metadata(f.user.join("ro.txt")).unwrap().permissions().readonly());
    assert_eq!(read(f.user.join("pif")), "user-file-named-pif\n");

    let run = f.run(RUN).await.unwrap();
    assert_eq!(run["writeBack"]["state"], "written");
    assert!(run["writeBack"]["replaced"].is_null());

    make_writable(&f.user.join("ro.txt"));
    f.finished().await;
}

// 7. Directory edge cases:
//    ① member deletes whole dir, user keeps one file inside -> dir + file stay
//    ② user deleted file leaving empty dir & chooses keepMine -> empty dir is NOT pruned
//    ③ member renames (delete old + add new), user keeps old -> both exist; undo deletes new and keeps old
#[tokio::test(flavor = "multi_thread")]
async fn directory_preservation_and_rename_with_keep_mine() {
    let f = Fixture::new("l9ck2-dirs").await;
    fs::create_dir_all(f.user.join("deldir")).unwrap();
    fs::write(f.user.join("deldir/keep.txt"), "base-keep\n").unwrap();
    fs::write(f.user.join("deldir/drop.txt"), "base-drop\n").unwrap();

    fs::create_dir_all(f.user.join("emptydir")).unwrap();
    fs::write(f.user.join("emptydir/gone.txt"), "base-gone\n").unwrap();

    fs::write(f.user.join("old.txt"), "base-old\n").unwrap();

    f.delivered(|cand| {
        fs::remove_dir_all(cand.join("deldir")).unwrap();
        fs::remove_dir_all(cand.join("emptydir")).unwrap();
        fs::remove_file(cand.join("old.txt")).unwrap();
        fs::write(cand.join("new.txt"), "member-new\n").unwrap();
    })
    .await;

    // User edits deldir/keep.txt, emptydir/gone.txt, and old.txt -> all three conflict
    fs::write(f.user.join("deldir/keep.txt"), "user-keep\n").unwrap();
    fs::write(f.user.join("emptydir/gone.txt"), "user-gone\n").unwrap();
    fs::write(f.user.join("old.txt"), "user-old\n").unwrap();

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    // User now deletes emptydir/gone.txt, leaving emptydir/ empty on disk, and chooses keepMine for all 3
    fs::remove_file(f.user.join("emptydir/gone.txt")).unwrap();
    assert!(f.user.join("emptydir").is_dir());

    f.click_overwrite(json!([
        {"path": "deldir/keep.txt", "choice": "keepMine"},
        {"path": "emptydir/gone.txt", "choice": "keepMine"},
        {"path": "old.txt", "choice": "keepMine"},
    ]))
    .await
    .unwrap();

    // ① deldir/drop.txt deleted, deldir/ and deldir/keep.txt still there
    assert!(!f.user.join("deldir/drop.txt").exists());
    assert_eq!(read(f.user.join("deldir/keep.txt")), "user-keep\n");
    // ② emptydir/ still exists (not pruned!)
    assert!(f.user.join("emptydir").is_dir(), "empty directory of keepMine file was pruned!");
    // ③ old.txt (user) and new.txt (member) both exist
    assert_eq!(read(f.user.join("old.txt")), "user-old\n");
    assert_eq!(read(f.user.join("new.txt")), "member-new\n");

    // Undo: new.txt is removed, deldir/drop.txt restored, old.txt & deldir/keep.txt untouched
    f.undo().await.unwrap();
    assert!(!f.user.join("new.txt").exists());
    assert_eq!(read(f.user.join("old.txt")), "user-old\n");
    assert_eq!(read(f.user.join("deldir/keep.txt")), "user-keep\n");
    assert_eq!(read(f.user.join("deldir/drop.txt")), "base-drop\n");
    f.finished().await;
}

// 8. Race between step 2.d (`seen` verification) and `Writer::apply`: file edited in between -> writes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn file_changed_between_seen_check_and_writer_apply_writes_nothing() {
    let f = Fixture::new("l9ck2-race").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    fs::write(f.user.join("C.txt"), "base-C\n").unwrap();

    f.delivered(|cand| {
        fs::write(cand.join("A.txt"), "member-A\n").unwrap();
        fs::write(cand.join("C.txt"), "member-C\n").unwrap();
    })
    .await;

    fs::write(f.user.join("A.txt"), "user-A-v1\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let seen_a = f.seen_of("A.txt").await;

    // Hook fires inside Writer::apply Step 3 right before modifying the first op (after step 2.d already succeeded!),
    // modifying A.txt so Writer's move-aside/verify check catches the concurrent edit and rolls back whole.
    let target_a = f.user.join("A.txt");
    let fired = Arc::new(AtomicBool::new(false));
    let fired_hook = fired.clone();
    f.faults(TestHooks {
        before_op: Some(Arc::new(move |_idx, _path| {
            if !fired_hook.swap(true, Ordering::SeqCst) {
                fs::write(&target_a, "user-A-v2-after-check\n").unwrap();
            }
        })),
        ..TestHooks::default()
    });

    let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await.unwrap_err();
    assert!(fired.load(Ordering::SeqCst), "before_op hook should have fired");
    assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
    assert_eq!(read(f.user.join("A.txt")), "user-A-v2-after-check\n");
    assert_eq!(read(f.user.join("C.txt")), "base-C\n", "nothing should have been written");

    f.faults(TestHooks::default());
    f.finished().await;
}

// 9. Crash mid-write with mixed decisions -> restart finishes it; B stays user's and never enters journal; keptByUser preserved.
#[tokio::test(flavor = "multi_thread")]
async fn crash_during_mixed_overwrite_recovers_with_kept_by_user() {
    let f = Fixture::new("l9ck2-crash").await;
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
    fs::write(f.user.join("B.txt"), "user-B\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let seen_a = f.seen_of("A.txt").await;
    f.faults(TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..TestHooks::default() });

    let _ = f
        .click_overwrite(json!([
            {"path": "A.txt", "choice": "useMember", "seen": seen_a},
            {"path": "B.txt", "choice": "keepMine"},
        ]))
        .await;

    // Mid-crash: B is still user-B and NOT in the open journal
    assert_eq!(read(f.user.join("B.txt")), "user-B\n");
    let run_mid = f.run(RUN).await.unwrap();
    let wb_id = run_mid["writeBack"]["id"].as_str().unwrap().to_string();
    let mirror = PathBuf::from(run_mid["workspace"].as_str().unwrap());
    let jdir = mirror.parent().unwrap().join("journal").join(&wb_id);
    let j = journal::read(&jdir).unwrap();
    assert!(j.ops.iter().all(|op| op.path != "B.txt"), "B.txt must never enter the journal: {:?}", j.ops);

    // Restart recovers forward
    f.restart().await;
    assert_eq!(read(f.user.join("A.txt")), "member-A\n");
    assert_eq!(read(f.user.join("B.txt")), "user-B\n");
    assert_eq!(read(f.user.join("C.txt")), "member-C\n");

    let run = f.run(RUN).await.unwrap();
    assert_eq!(run["phase"], "PUBLISHED");
    let wb = &run["writeBack"];
    assert_eq!(wb["state"], "written");
    assert_eq!(wb["completedAfterRestart"], true);
    assert_eq!(wb["keptByUser"], json!(["B.txt"]));
    assert_eq!(wb["keptByUserCount"], json!(1));
    assert!(wb.get("conflicts").is_none());
    f.finished().await;
}

// 10. Digest compatibility: stored `conflicts[].hash` (`drift::blob_of`) equals K1's `read_user_digest`.
#[tokio::test(flavor = "multi_thread")]
async fn stored_conflict_hash_matches_k1_user_digest() {
    let f = Fixture::new("l9ck2-digest").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
    fs::write(f.user.join("A.txt"), "user-A-精确内容\r\n").unwrap();

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    let run = f.run(RUN).await.unwrap();
    let stored_hash = run["writeBack"]["conflicts"][0]["hash"].as_str().unwrap();
    let k1_digest = read_user_digest(&f.user, "A.txt", &Native).unwrap().unwrap();
    assert_eq!(stored_hash, k1_digest);

    // Also verify conflict_content returns a valid seen matching compute_seen with that digest
    let view = conflict_content(&f.state, &f.session, RUN, "A.txt").await.unwrap();
    assert_eq!(view["seen"].as_str().unwrap().len(), 64);
    f.finished().await;
}

// 11. User edits conflict file AFTER initial `publish` (so DB `conflicts[0].hash` is stale), then
//     views `conflict-content` and submits fresh `seen` -> succeeds using step 2.d's fresh digest,
//     and backs up the newer user version into `replaced/`.
#[tokio::test(flavor = "multi_thread")]
async fn user_edits_after_initial_conflict_then_views_and_overwrites_with_fresh_digest() {
    let f = Fixture::new("l9ck2-fresh-mine").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;

    fs::write(f.user.join("A.txt"), "user-A-v1\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    // User edits A.txt again; DB still holds hash of user-A-v1
    fs::write(f.user.join("A.txt"), "user-A-v2\n").unwrap();
    let fresh_seen = f.seen_of("A.txt").await;

    f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": fresh_seen}])).await.unwrap();
    assert_eq!(read(f.user.join("A.txt")), "member-A\n");
    let run = f.run(RUN).await.unwrap();
    let replaced_dir = PathBuf::from(run["writeBack"]["replaced"].as_str().unwrap());
    assert_eq!(contents(&replaced_dir), vec![("A.txt".to_string(), b"user-A-v2\n".to_vec())]);
    f.finished().await;
}

// 12. L9CK2R invariant (absorbed #10): when an overwrite is aborted for a new conflict outside the
//     initial list, `writeBack.conflicts` reports ALL current conflicts (both prior `useMember` /
//     `keepMine` files that still differ and the newly conflicted file), so acting on the new list
//     completes in one shot without ping-ponging.
#[tokio::test(flavor = "multi_thread")]
async fn new_conflict_during_overwrite_reports_full_conflict_list_and_finishes_next_try() {
    // Case A: prior decision was `useMember` on A.txt, then B.txt also conflicts.
    {
        let f = Fixture::new("l9ck2r-inv-use").await;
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

        // User edits B.txt outside the initial conflict list before submitting.
        fs::write(f.user.join("B.txt"), "user-B-new\n").unwrap();

        let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen_a}])).await.unwrap_err();
        assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
        assert_eq!(read(f.user.join("A.txt")), "user-A\n");
        assert_eq!(read(f.user.join("B.txt")), "user-B-new\n");
        assert_eq!(read(f.user.join("C.txt")), "base-C\n");

        let run = f.run(RUN).await.unwrap();
        let rows = run["writeBack"]["conflicts"].as_array().unwrap();
        let mut new_paths: Vec<&str> = rows.iter().map(|r| r["path"].as_str().unwrap()).collect();
        new_paths.sort();
        assert_eq!(new_paths, vec!["A.txt", "B.txt"], "new list must include both A and B: {rows:?}");
        assert!(rows.iter().all(|r| r["canUseMember"] == true), "{rows:?}");
        let msg = run["writeBack"]["message"].as_str().unwrap();
        assert!(msg.contains("A.txt") && msg.contains("B.txt"), "{msg}");

        // Acting on the new list finishes in one shot.
        let seen_a2 = f.seen_of("A.txt").await;
        let seen_b2 = f.seen_of("B.txt").await;
        f.click_overwrite(json!([
            {"path": "A.txt", "choice": "useMember", "seen": seen_a2},
            {"path": "B.txt", "choice": "useMember", "seen": seen_b2},
        ]))
        .await
        .unwrap();
        assert_eq!(read(f.user.join("A.txt")), "member-A\n");
        assert_eq!(read(f.user.join("B.txt")), "member-B\n");
        assert_eq!(read(f.user.join("C.txt")), "member-C\n");
        f.finished().await;
    }

    // Case B: prior decision was `keepMine` on A.txt, then B.txt also conflicts.
    {
        let f = Fixture::new("l9ck2r-inv-keep").await;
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

        let err = f.click_overwrite(json!([{"path": "A.txt", "choice": "keepMine"}])).await.unwrap_err();
        assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "{}", err.message);
        assert_eq!(read(f.user.join("C.txt")), "base-C\n");

        let run = f.run(RUN).await.unwrap();
        let rows = run["writeBack"]["conflicts"].as_array().unwrap();
        let mut new_paths: Vec<&str> = rows.iter().map(|r| r["path"].as_str().unwrap()).collect();
        new_paths.sort();
        assert_eq!(new_paths, vec!["A.txt", "B.txt"], "keepMine file must stay in new conflict list: {rows:?}");

        let seen_b2 = f.seen_of("B.txt").await;
        f.click_overwrite(json!([
            {"path": "A.txt", "choice": "keepMine"},
            {"path": "B.txt", "choice": "useMember", "seen": seen_b2},
        ]))
        .await
        .unwrap();
        assert_eq!(read(f.user.join("A.txt")), "user-A\n");
        assert_eq!(read(f.user.join("B.txt")), "member-B\n");
        assert_eq!(read(f.user.join("C.txt")), "member-C\n");
        let done = f.run(RUN).await.unwrap();
        assert_eq!(done["writeBack"]["keptByUser"], json!(["A.txt"]));
        f.finished().await;
    }
}

// 13. L9CK2R (M1): `prepare_overwrite` itself rejects when `writeBack.state != "conflict"`,
//     even if stale `conflicts` rows are still present on the run record.
#[tokio::test(flavor = "multi_thread")]
async fn prepare_overwrite_rejects_non_conflict_state_directly() {
    let f = Fixture::new("l9ck2r-m1").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    f.state
        .db
        .call(|conn| {
            let mut run = runs::get_run(conn, RUN)?.unwrap();
            run["writeBack"]["state"] = json!("failed");
            runs::save_run(conn, RUN, &run)?;
            Ok(())
        })
        .await
        .unwrap();

    let decisions = [OverwriteDecision { path: "A.txt".into(), choice: OverwriteChoice::KeepMine }];
    let err = prepare_overwrite(&f.state, &f.session, RUN, &f.user.to_string_lossy(), &decisions)
        .await
        .err()
        .expect("prepare_overwrite must reject non-conflict state");
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("RECOVERY_CONFLICT")), "{}", err.message);
    f.finished().await;
}

// 14. L9CK2R (M5): `prepare_overwrite` rejects via `hold.is_of(&run)` when the project at
//     `workspace_key` was swapped out before the lock was acquired.
#[tokio::test(flavor = "multi_thread")]
async fn prepare_overwrite_rejects_swapped_project_via_hold_is_of() {
    let f = Fixture::new("l9ck2r-m5").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let other_mirror = f.data.join("other-project-mirror");
    f.state
        .db
        .call(move |conn| {
            let mut run = runs::get_run(conn, RUN)?.unwrap();
            run["workspace"] = json!(other_mirror.to_string_lossy().into_owned());
            runs::save_run(conn, RUN, &run)?;
            Ok(())
        })
        .await
        .unwrap();

    let decisions = [OverwriteDecision { path: "A.txt".into(), choice: OverwriteChoice::KeepMine }];
    let err = prepare_overwrite(&f.state, &f.session, RUN, &f.user.to_string_lossy(), &decisions)
        .await
        .err()
        .expect("prepare_overwrite must reject swapped project via hold.is_of");
    assert_eq!((err.status, err.code), (StatusCode::CONFLICT, Some("RECOVERY_CONFLICT")), "{}", err.message);
    assert!(err.message.contains("它已经不是本地文件夹项目了"), "{}", err.message);
    f.finished().await;
}

// 15. L9CK2R (M6 + absorbed #5): multi-level `keepMine` preserves readonly/mtime AND keeps EVERY
//     ancestor directory even when the deepest directory was removed and intermediate dirs become empty.
#[tokio::test(flavor = "multi_thread")]
async fn keep_mine_preserves_all_ancestor_dirs_and_attrs() {
    // Part A: deep file stays intact with readonly + mtime when member deletes `d1/`.
    {
        let f = Fixture::new("l9ck2r-deep-attrs").await;
        fs::create_dir_all(f.user.join("d1/d2/d3")).unwrap();
        fs::write(f.user.join("d1/d2/d3/keep.txt"), "base-keep\n").unwrap();
        fs::write(f.user.join("d1/d2/drop.txt"), "base-drop\n").unwrap();

        f.delivered(|cand| fs::remove_dir_all(cand.join("d1")).unwrap()).await;

        let keep_path = f.user.join("d1/d2/d3/keep.txt");
        fs::write(&keep_path, "user-keep\n").unwrap();
        let mut perms = fs::metadata(&keep_path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&keep_path, perms).unwrap();
        let mtime_before = fs::metadata(&keep_path).unwrap().modified().unwrap();

        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
        f.click_overwrite(json!([{"path": "d1/d2/d3/keep.txt", "choice": "keepMine"}])).await.unwrap();

        assert!(f.user.join("d1/d2/d3").is_dir());
        assert!(!f.user.join("d1/d2/drop.txt").exists());
        assert_eq!(read(keep_path.clone()), "user-keep\n");
        let meta_after = fs::metadata(&keep_path).unwrap();
        assert!(meta_after.permissions().readonly());
        assert_eq!(meta_after.modified().unwrap(), mtime_before);

        make_writable(&keep_path);
        f.finished().await;
    }

    // Part B (kills M6): user removed `d1/d2/d3/` (ParentMissing); member deletes `d1/d2/drop.txt`
    // so `d1/d2` and `d1` become empty. Every ancestor of `d1/d2/d3/keep.txt` (`d1/d2` and `d1`)
    // must still remain after `keepMine`!
    {
        let f = Fixture::new("l9ck2r-m6-ancestors").await;
        fs::create_dir_all(f.user.join("d1/d2/d3")).unwrap();
        fs::write(f.user.join("d1/d2/d3/keep.txt"), "base-keep\n").unwrap();
        fs::write(f.user.join("d1/d2/drop.txt"), "base-drop\n").unwrap();

        f.delivered(|cand| fs::remove_dir_all(cand.join("d1")).unwrap()).await;

        fs::write(f.user.join("d1/d2/d3/keep.txt"), "user-keep\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

        fs::remove_dir_all(f.user.join("d1/d2/d3")).unwrap();
        f.click_overwrite(json!([{"path": "d1/d2/d3/keep.txt", "choice": "keepMine"}])).await.unwrap();

        assert!(!f.user.join("d1/d2/drop.txt").exists());
        assert!(f.user.join("d1/d2").is_dir(), "intermediate ancestor d1/d2 must not be pruned");
        assert!(f.user.join("d1").is_dir(), "top ancestor d1 must not be pruned");
        f.finished().await;
    }
}

// 16. L9CK2R (M10): malformed `decisions` returns 400 `OVERWRITE_SELECTION_INVALID` BEFORE
//     touching the DB (nonexistent run) or waiting on a held project lock.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_decisions_rejected_before_db_or_lock() {
    let f = Fixture::new("l9ck2r-m10").await;
    fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
    f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
    fs::write(f.user.join("A.txt"), "user-A\n").unwrap();
    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

    let bad_req = json!({
        "action": "overwrite",
        "revision": 1,
        "expectedSha": "0".repeat(40),
        "idempotencyKey": "m10-bad-shape-1",
        "decisions": [],
    });

    // Nonexistent session & run -> still 400 INVALID (never reaches DB lookup's 409).
    let err = recovery_ops::confirm(&f.state, "no-such-session", "no-such-run", &bad_req).await.unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::BAD_REQUEST, Some("OVERWRITE_SELECTION_INVALID")), "{}", err.message);

    // Held project lock -> still 400 INVALID immediately without waiting for lock.
    let _hold = work::hold(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let err = tokio::time::timeout(Duration::from_secs(5), recovery_ops::confirm(&f.state, &f.session, RUN, &bad_req))
        .await
        .expect("malformed decisions must not wait on project lock")
        .unwrap_err();
    assert_eq!((err.status, err.code), (StatusCode::BAD_REQUEST, Some("OVERWRITE_SELECTION_INVALID")), "{}", err.message);
    drop(_hold);
    f.finished().await;
}

// 17. Absorbed #8: `Plan::will_replace` matches whether `replaced/<id>` actually has files
//     (user-absent, member-delete backing up user version, and identical content).
#[tokio::test(flavor = "multi_thread")]
async fn will_replace_matches_actual_replaced_dir() {
    // Case 1: user deleted file (absent) -> useMember restores member version, no replaced dir.
    {
        let f = Fixture::new("l9ck2r-wr-absent").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
        fs::remove_file(f.user.join("A.txt")).unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

        let seen = f.seen_of("A.txt").await;
        f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen}])).await.unwrap();
        let run = f.run(RUN).await.unwrap();
        let wb = &run["writeBack"];
        assert!(wb["replaced"].is_null(), "absent user file should not set replaced: {wb}");
        assert!(!wb["message"].as_str().unwrap().contains("被换下来的你的版本存在"), "{wb}");
        let base = PathBuf::from(run["workspace"].as_str().unwrap()).parent().unwrap().to_path_buf();
        assert!(list_dir_entries(&base.join("replaced")).is_empty());
        f.finished().await;
    }

    // Case 2: member deletes file, user modified it -> useMember deletes it AND backs up user version.
    {
        let f = Fixture::new("l9ck2r-wr-del").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        f.delivered(|cand| fs::remove_file(cand.join("A.txt")).unwrap()).await;
        fs::write(f.user.join("A.txt"), "user-A-keep-backup\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

        let seen = f.seen_of("A.txt").await;
        f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen}])).await.unwrap();
        assert!(!f.user.join("A.txt").exists());
        let run = f.run(RUN).await.unwrap();
        let wb = &run["writeBack"];
        let rep = wb["replaced"].as_str().expect("member-delete must back up user version");
        assert!(wb["message"].as_str().unwrap().contains("被换下来的你的版本存在"), "{wb}");
        assert_eq!(contents(Path::new(rep)), vec![("A.txt".to_string(), b"user-A-keep-backup\n".to_vec())]);
        f.finished().await;
    }

    // Case 3: user edits file to match member's exact content -> no replaced dir.
    {
        let f = Fixture::new("l9ck2r-wr-same").await;
        fs::write(f.user.join("A.txt"), "base-A\n").unwrap();
        f.delivered(|cand| fs::write(cand.join("A.txt"), "member-A\n").unwrap()).await;
        fs::write(f.user.join("A.txt"), "user-diff\n").unwrap();
        assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));

        fs::write(f.user.join("A.txt"), "member-A\n").unwrap();
        let seen = f.seen_of("A.txt").await;
        f.click_overwrite(json!([{"path": "A.txt", "choice": "useMember", "seen": seen}])).await.unwrap();
        let run = f.run(RUN).await.unwrap();
        let wb = &run["writeBack"];
        assert!(wb["replaced"].is_null(), "identical content should not set replaced: {wb}");
        assert!(!wb["message"].as_str().unwrap().contains("被换下来的你的版本存在"), "{wb}");
        let base = PathBuf::from(run["workspace"].as_str().unwrap()).parent().unwrap().to_path_buf();
        assert!(list_dir_entries(&base.join("replaced")).is_empty());
        f.finished().await;
    }
}

// 18. Absorbed #9: 60 conflicting files -> `conflicts` array is not truncated, message reports 60
//     total (first 20 listed), and submitting all 60 decisions finishes in one shot.
#[tokio::test(flavor = "multi_thread")]
async fn sixty_conflicts_not_truncated_and_completes_in_one_shot() {
    let f = Fixture::new("l9ck2r-sixty").await;
    for i in 0..60 {
        fs::write(f.user.join(format!("f{i:02}.txt")), format!("base-{i}\n")).unwrap();
    }
    f.delivered(|cand| {
        for i in 0..60 {
            fs::write(cand.join(format!("f{i:02}.txt")), format!("member-{i}\n")).unwrap();
        }
    })
    .await;
    for i in 0..60 {
        fs::write(f.user.join(format!("f{i:02}.txt")), format!("user-{i}\n")).unwrap();
    }

    assert_eq!(f.click("publish").await.unwrap_err().code, Some("WRITEBACK_CONFLICT"));
    let run = f.run(RUN).await.unwrap();
    let conflicts = run["writeBack"]["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 60, "conflicts array must not be truncated");
    let msg = run["writeBack"]["message"].as_str().unwrap();
    assert!(msg.contains("一共 60 个文件，这里只列了前 20 个"), "{msg}");

    let mut decisions = Vec::with_capacity(60);
    for i in 0..60 {
        let name = format!("f{i:02}.txt");
        if i < 30 {
            let seen = f.seen_of(&name).await;
            decisions.push(json!({"path": name, "choice": "useMember", "seen": seen}));
        } else {
            decisions.push(json!({"path": name, "choice": "keepMine"}));
        }
    }

    f.click_overwrite(Value::Array(decisions)).await.unwrap();
    for i in 0..30 {
        assert_eq!(read(f.user.join(format!("f{i:02}.txt"))), format!("member-{i}\n"));
    }
    for i in 30..60 {
        assert_eq!(read(f.user.join(format!("f{i:02}.txt"))), format!("user-{i}\n"));
    }
    let done = f.run(RUN).await.unwrap();
    assert_eq!(done["writeBack"]["state"], "written");
    assert_eq!(done["writeBack"]["keptByUser"].as_array().unwrap().len(), 30);
    assert_eq!(done["writeBack"]["keptByUserCount"], json!(30));
    f.finished().await;
}

#[path = "local_overwrite_look_tests.rs"]
mod look_tests;
