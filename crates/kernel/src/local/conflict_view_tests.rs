use std::fs;
use std::path::Path;

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use serde_json::{Value, json};

use super::*;
use crate::local::publish;
use crate::orchestrator::local_publish_tests::{RUN, contents};
use crate::orchestrator::local_run_tests::{Fixture, git};
use crate::orchestrator::runs;
use crate::run_routes;
use crate::util;

async fn post_raw(f: &Fixture, session_id: &str, run_id: &str, raw_body: &str) -> (StatusCode, HeaderMap, Value) {
    let resp = run_routes::conflict_content(
        State(f.state.clone()),
        AxumPath((session_id.to_string(), run_id.to_string())),
        HeaderMap::new(),
        Body::from(raw_body.to_string()),
    )
    .await;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, body)
}

async fn post_path(f: &Fixture, path: &str) -> (StatusCode, HeaderMap, Value) {
    let raw = json!({ "path": path }).to_string();
    post_raw(f, &f.session, RUN, &raw).await
}

fn assert_no_store(headers: &HeaderMap) {
    assert_eq!(headers.get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()), Some("no-store"));
}

fn assert_valid_seen(seen: &Value) -> &str {
    let s = seen.as_str().expect("expected non-null seen string");
    assert_eq!(s.len(), 64, "seen must be 64 hex chars: {s}");
    assert!(s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "seen must be lowercase hex: {s}");
    s
}

fn make_writable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
    }
    #[cfg(not(unix))]
    {
        #[allow(clippy::permissions_set_readonly_false)]
        if let Ok(mut perms) = fs::metadata(path).map(|m| m.permissions()) {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

/// Sets up a fixture with initial files, member edits, and user edits, then clicks `publish`
/// so the run lands in `writeBack.state == "conflict"`.
async fn conflict_fixture(tag: &str, initial: &[(&str, &[u8])], member_edit: impl Fn(&Path), user_edit: impl Fn(&Path)) -> Fixture {
    let user_dir = util::test_dir(&format!("{tag}-user"));
    for (rel, bytes) in initial {
        let p = user_dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&p, bytes).unwrap();
    }
    let f = Fixture::of(tag, user_dir).await;
    f.delivered(member_edit).await;
    user_edit(&f.user);
    let err = f.click("publish").await.unwrap_err();
    assert_eq!(err.code, Some("WRITEBACK_CONFLICT"), "expected conflict, got: {err:?}");
    f
}

// 1. Key lookup, request validation, status checks, and zero disk touch on 404.
#[tokio::test]
async fn key_lookup_validation_and_no_disk_touch_on_404() {
    let f = conflict_fixture(
        "l9ck1-keys",
        &[("a.txt", b"base"), ("sub/b.txt", b"base-b"), ("other.txt", b"untouched")],
        |cand| {
            fs::write(cand.join("a.txt"), b"member-a").unwrap();
            fs::write(cand.join("sub/b.txt"), b"member-b").unwrap();
        },
        |user| {
            fs::write(user.join("a.txt"), b"user-a").unwrap();
            fs::write(user.join("sub/b.txt"), b"user-b").unwrap();
        },
    )
    .await;

    // Make `other.txt` unreadable so if the endpoint ever touched disk for a 404 path it would error differently.
    let _deny_other = util::NoRight::new(&f.user.join("other.txt"));

    let abs = f.user.join("a.txt").to_string_lossy().into_owned();
    let long_64k = "x".repeat(64 * 1024);
    let bad_keys = ["other.txt", "../outside", abs.as_str(), "A.TXT", "sub\\b.txt", " a.txt", "a.txt ", "a.txt/", "", long_64k.as_str()];
    for key in bad_keys {
        let (status, headers, body) = post_path(&f, key).await;
        assert_no_store(&headers);
        assert_eq!(status, StatusCode::NOT_FOUND, "key={:?} body={body}", &key[..key.len().min(32)]);
        assert_eq!(body["code"], "CONFLICT_FILE_NOT_FOUND", "key={:?} body={body}", &key[..key.len().min(32)]);
    }

    // Bad request bodies -> 400 with code
    for raw in
        ["not-json", "null", "[]", "{}", r#"{"path": 123}"#, r#"{"path": null}"#, r#"{"path": true}"#, r#"{"path": "a.txt", "extra": 1}"#]
    {
        let (status, headers, body) = post_raw(&f, &f.session, RUN, raw).await;
        assert_no_store(&headers);
        assert_eq!(status, StatusCode::BAD_REQUEST, "raw={raw} body={body}");
        assert_eq!(body["code"], "INVALID_CONFLICT_CONTENT_REQUEST", "raw={raw} body={body}");
    }

    // Run belonging to another session -> 404
    let other_sess = f
        .state
        .db
        .call(move |conn| {
            let s = crate::repo::create_session(
                conn,
                crate::repo::NewSession {
                    title: Some("other".into()),
                    workspace_path: Some("D:/nowhere".into()),
                    supervisor_agent_id: None,
                    require_plan_approval: Some(false),
                },
                "D:/nowhere",
                "claude",
            )?;
            Ok(s["id"].as_str().unwrap().to_string())
        })
        .await
        .unwrap();
    let (status, headers, body) = post_raw(&f, &other_sess, RUN, r#"{"path":"a.txt"}"#).await;
    assert_no_store(&headers);
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "RUN_NOT_FOUND", "{body}");

    // Non-conflict states (`written`, `busy`) -> 409
    let saved_run = f.run(RUN).await.unwrap();
    for state_name in ["written", "busy"] {
        let mut modified = saved_run.clone();
        modified["writeBack"]["state"] = json!(state_name);
        f.state.db.call(move |conn| runs::save_run(conn, RUN, &modified)).await.unwrap();
        let (status, headers, body) = post_path(&f, "a.txt").await;
        assert_no_store(&headers);
        assert_eq!(status, StatusCode::CONFLICT, "state={state_name} body={body}");
        assert_eq!(body["code"], "WRITEBACK_NOT_IN_CONFLICT", "state={state_name} body={body}");
    }
}

// 2. Normal text, >64 KiB truncation (and post-64KiB byte change changes seen), UTF-8 multi-byte boundary,
//    binary (NUL), non-UTF-8 (GBK), empty file, sensitive name.
#[tokio::test]
async fn content_decoding_truncation_binary_non_utf8_empty_and_sensitive() {
    let mut big_user = vec![b'u'; PREVIEW_LIMIT + 100];
    let big_member = vec![b'm'; PREVIEW_LIMIT + 50];
    // Multi-byte UTF-8 cut: 65535 'a' bytes + '中' (3 bytes: E4 B8 AD) + 'z'
    let mut boundary_user = vec![b'a'; PREVIEW_LIMIT - 1];
    boundary_user.extend_from_slice("中z".as_bytes());

    let f = conflict_fixture(
        "l9ck1-content",
        &[("text.txt", b"base"), ("big.txt", b"base"), ("boundary.txt", b"base"), ("bin.dat", b"base"), ("gbk.txt", b"base")],
        |cand| {
            fs::write(cand.join("text.txt"), "成员正文\n").unwrap();
            fs::write(cand.join("big.txt"), &big_member).unwrap();
            fs::write(cand.join("boundary.txt"), "成员\n").unwrap();
            fs::write(cand.join("bin.dat"), b"abc\0def").unwrap();
            fs::write(cand.join("gbk.txt"), b"\xc4\xe3\xba\xc3").unwrap();
        },
        |user| {
            fs::write(user.join("text.txt"), "用户正文\n").unwrap();
            fs::write(user.join("big.txt"), &big_user).unwrap();
            fs::write(user.join("boundary.txt"), &boundary_user).unwrap();
            fs::write(user.join("bin.dat"), b"\x00\x01\x02").unwrap();
            fs::write(user.join("gbk.txt"), b"\xb2\xe2\xca\xd4").unwrap();
        },
    )
    .await;

    // Normal text
    let (st, hdr, body) = post_path(&f, "text.txt").await;
    assert_no_store(&hdr);
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["canUseMember"], true);
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["content"], "用户正文\n");
    assert_eq!(body["user"]["truncated"], false);
    assert_eq!(body["user"]["reason"], Value::Null);
    assert_eq!(body["member"]["status"], "present");
    assert_eq!(body["member"]["content"], "成员正文\n");
    assert_eq!(body["member"]["truncated"], false);
    assert_eq!(body["member"]["reason"], Value::Null);
    assert_eq!(body["seenUnavailableReason"], Value::Null);
    assert_valid_seen(&body["seen"]);
    // Must not leak raw hash
    assert!(body.get("hash").is_none());
    assert!(body["user"].get("hash").is_none());
    assert!(body["member"].get("hash").is_none());

    // >64 KiB truncation + byte change past 64 KiB changes seen
    let (st, _, body) = post_path(&f, "big.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["truncated"], true);
    assert_eq!(body["user"]["size"], (PREVIEW_LIMIT + 100) as u64);
    assert!(body["user"]["content"].as_str().unwrap().len() <= PREVIEW_LIMIT);
    assert_eq!(body["member"]["truncated"], true);
    assert_eq!(body["member"]["size"], (PREVIEW_LIMIT + 50) as u64);
    assert!(body["member"]["content"].as_str().unwrap().len() <= PREVIEW_LIMIT);
    let seen1 = assert_valid_seen(&body["seen"]).to_string();

    big_user[PREVIEW_LIMIT + 10] = b'X';
    fs::write(f.user.join("big.txt"), &big_user).unwrap();
    let (st, _, body2) = post_path(&f, "big.txt").await;
    assert_eq!(st, StatusCode::OK, "{body2}");
    let seen2 = assert_valid_seen(&body2["seen"]).to_string();
    assert_ne!(seen1, seen2, "changing a byte past 64 KiB must change seen");

    // Multi-byte UTF-8 boundary
    let (st, _, body) = post_path(&f, "boundary.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["truncated"], true);
    let content = body["user"]["content"].as_str().expect("must still be decoded as text");
    assert_eq!(content.len(), PREVIEW_LIMIT - 1);
    assert!(!content.contains('\u{FFFD}'));
    assert_eq!(body["user"]["reason"], Value::Null);
    assert_valid_seen(&body["seen"]);

    // Binary (NUL)
    let (st, _, body) = post_path(&f, "bin.dat").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["content"], Value::Null);
    assert!(body["user"]["reason"].as_str().unwrap().contains("二进制"));
    assert_eq!(body["member"]["content"], Value::Null);
    assert!(body["member"]["reason"].as_str().unwrap().contains("二进制"));
    assert_valid_seen(&body["seen"]);

    // Non-UTF-8 (GBK)
    let (st, _, body) = post_path(&f, "gbk.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["content"], Value::Null);
    assert!(body["user"]["reason"].as_str().unwrap().contains("UTF-8"));
    assert_eq!(body["member"]["content"], Value::Null);
    assert!(body["member"]["reason"].as_str().unwrap().contains("UTF-8"));
    assert_valid_seen(&body["seen"]);
}

// 2b. Sensitive file (.env) hides both contents with the required message while still issuing `seen`.
#[tokio::test]
async fn sensitive_file_hides_content_and_still_issues_seen() {
    let user_dir = util::test_dir("l9ck1-sensitive-user");
    fs::write(user_dir.join("a.txt"), b"base").unwrap();
    let f = Fixture::of("l9ck1-sensitive", user_dir).await;
    f.delivered(|cand| {
        fs::write(cand.join("a.txt"), b"member-a").unwrap();
        fs::write(cand.join(".env"), b"SECRET=member\n").unwrap();
    })
    .await;
    fs::write(f.user.join(".env"), b"SECRET=user\n").unwrap();
    // Simulate a conflict record that includes `.env` (e.g. via `allow_sensitive` when `.env` was in originalSha).
    let mut run = f.run(RUN).await.unwrap();
    run["writeBack"] = json!({
        "state": "conflict",
        "at": 1,
        "message": "conflict",
        "canOverwrite": true,
        "conflicts": [{"path": ".env", "text": "你也改了它", "canUseMember": true}]
    });
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();

    let (st, hdr, body) = post_path(&f, ".env").await;
    assert_no_store(&hdr);
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["content"], Value::Null);
    assert_eq!(body["user"]["reason"], "这类文件的内容不在这里显示，请在你的文件夹里打开看");
    assert_eq!(body["member"]["status"], "present");
    assert_eq!(body["member"]["content"], Value::Null);
    assert_eq!(body["member"]["reason"], "这类文件的内容不在这里显示，请在你的文件夹里打开看");
    assert_valid_seen(&body["seen"]);
}

// 2c. Cloud placeholder never opens file; Windows 32/33/303 & permission errors have distinct reasons.
#[test]
fn cloud_placeholder_and_os_error_reasons_are_distinct() {
    use crate::local::scan::Probe;

    struct Cloudy;
    impl Probe for Cloudy {
        fn open(&self, _: &Path) -> io::Result<()> {
            panic!("cloud placeholder must never be opened")
        }
        fn attributes(&self, _: &Path, _: &fs::Metadata) -> u32 {
            CLOUD_ATTRIBUTES
        }
    }
    impl Source for Cloudy {
        fn read(&self, _: &Path) -> io::Result<fs::File> {
            panic!("cloud placeholder must never be read")
        }
    }

    let dir = util::test_dir("l9ck1-cloud");
    fs::write(dir.join("cloud.txt"), b"should-not-open").unwrap();
    let side = read_user_side(&dir, "cloud.txt", &Cloudy);
    assert_eq!(side.status, "unreadable");
    assert!(side.digest.is_none());
    assert!(side.reason.as_deref().unwrap().contains("云端"));

    let perm = describe_io_error("a.txt", &io::Error::new(io::ErrorKind::PermissionDenied, "denied"));
    assert!(perm.contains("权限"), "{perm}");
    #[cfg(windows)]
    {
        let e32 = describe_io_error("a.txt", &io::Error::from_raw_os_error(32));
        let e33 = describe_io_error("a.txt", &io::Error::from_raw_os_error(33));
        let e303 = describe_io_error("a.txt", &io::Error::from_raw_os_error(303));
        assert!(e32.contains("32") && e32.contains("共享冲突"), "{e32}");
        assert!(e33.contains("33") && e33.contains("锁定"), "{e33}");
        assert!(e303.contains("303") && e303.contains("删除"), "{e303}");
        assert_ne!(e32, e33);
        assert_ne!(e32, e303);
        assert_ne!(e33, e303);
    }
}

// 3. Empty file, user deleted (Missing), parent missing (ParentMissing), member deleted, AlreadyExists.
#[tokio::test]
async fn absent_empty_parent_missing_member_deleted_and_already_exists() {
    let f = conflict_fixture(
        "l9ck1-sides",
        &[("empty.txt", b"base"), ("gone.txt", b"base"), ("dir/sub.txt", b"base"), ("m_del.txt", b"base")],
        |cand| {
            fs::write(cand.join("empty.txt"), b"member-nonempty").unwrap();
            fs::write(cand.join("gone.txt"), b"member-edit").unwrap();
            fs::write(cand.join("dir/sub.txt"), b"member-sub").unwrap();
            fs::remove_file(cand.join("m_del.txt")).unwrap();
            fs::write(cand.join("both_new.txt"), b"member-new").unwrap();
        },
        |user| {
            fs::write(user.join("empty.txt"), b"").unwrap();
            fs::remove_file(user.join("gone.txt")).unwrap();
            fs::remove_dir_all(user.join("dir")).unwrap();
            fs::write(user.join("m_del.txt"), b"user-kept-it").unwrap();
            fs::write(user.join("both_new.txt"), b"user-new").unwrap();
        },
    )
    .await;

    // Empty file
    let (st, _, body) = post_path(&f, "empty.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["size"], 0);
    assert_eq!(body["user"]["content"], "");
    assert_eq!(body["user"]["truncated"], false);
    assert_eq!(body["user"]["reason"], Value::Null);
    assert_valid_seen(&body["seen"]);

    // Missing (user deleted)
    let (st, _, body) = post_path(&f, "gone.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "absent");
    assert_eq!(body["user"]["content"], Value::Null);
    assert!(body["user"]["reason"].as_str().unwrap().contains("没有这个文件"));
    assert_eq!(body["member"]["status"], "present");
    assert_eq!(body["member"]["content"], "member-edit");
    assert_valid_seen(&body["seen"]);

    // ParentMissing
    let (st, _, body) = post_path(&f, "dir/sub.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "absent");
    assert_eq!(body["member"]["status"], "present");
    assert_eq!(body["member"]["content"], "member-sub");
    assert_valid_seen(&body["seen"]);

    // Member deleted
    let (st, _, body) = post_path(&f, "m_del.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["content"], "user-kept-it");
    assert_eq!(body["member"]["status"], "absent");
    assert_eq!(body["member"]["content"], Value::Null);
    assert!(body["member"]["reason"].as_str().unwrap().contains("删除"));
    assert_valid_seen(&body["seen"]);

    // AlreadyExists
    let (st, _, body) = post_path(&f, "both_new.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["content"], "user-new");
    assert_eq!(body["member"]["status"], "present");
    assert_eq!(body["member"]["content"], "member-new");
    assert_valid_seen(&body["seen"]);
}

// 4. Unreadable cases: became directory, symlink / junction, no permission (NoEntry), busy (Windows),
//    and ReadOnly / ParentIsFile (canUseMember == false, seen == null, content still readable).
#[tokio::test]
async fn unreadable_cases_and_non_overwritable_rows() {
    let f = conflict_fixture(
        "l9ck1-unread",
        &[
            ("as_dir.txt", b"base"),
            ("sub/linked.txt", b"base"),
            ("locked/a.txt", b"base"),
            ("busy.txt", b"base"),
            ("ro.txt", b"base"),
            ("p/c.txt", b"base"),
        ],
        |cand| {
            fs::write(cand.join("as_dir.txt"), b"m1").unwrap();
            fs::write(cand.join("sub/linked.txt"), b"m2").unwrap();
            fs::write(cand.join("locked/a.txt"), b"m3").unwrap();
            fs::write(cand.join("busy.txt"), b"m4").unwrap();
            fs::write(cand.join("ro.txt"), b"m5").unwrap();
            fs::write(cand.join("p/c.txt"), b"m6").unwrap();
        },
        |user| {
            fs::write(user.join("as_dir.txt"), b"u1").unwrap();
            fs::write(user.join("sub/linked.txt"), b"u2").unwrap();
            fs::write(user.join("locked/a.txt"), b"u3").unwrap();
            fs::write(user.join("busy.txt"), b"u4").unwrap();
            fs::write(user.join("ro.txt"), b"u5-readonly").unwrap();
            let mut perms = fs::metadata(user.join("ro.txt")).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(user.join("ro.txt"), perms).unwrap();
            fs::remove_dir_all(user.join("p")).unwrap();
            fs::write(user.join("p"), b"file-not-dir").unwrap();
        },
    )
    .await;

    // ReadOnly row: canUseMember == false, seen == null, content STILL readable!
    let (st, _, body) = post_path(&f, "ro.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["canUseMember"], false);
    assert_eq!(body["seen"], Value::Null);
    assert!(body["seenUnavailableReason"].as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(body["user"]["status"], "present");
    assert_eq!(body["user"]["content"], "u5-readonly");
    assert_eq!(body["member"]["content"], "m5");

    // ParentIsFile row: canUseMember == false, seen == null
    let (st, _, body) = post_path(&f, "p/c.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["canUseMember"], false);
    assert_eq!(body["seen"], Value::Null);
    assert!(body["seenUnavailableReason"].as_str().is_some_and(|s| !s.is_empty()));

    // Became directory
    fs::remove_file(f.user.join("as_dir.txt")).unwrap();
    fs::create_dir(f.user.join("as_dir.txt")).unwrap();
    let (st, _, body) = post_path(&f, "as_dir.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "unreadable");
    assert_eq!(body["seen"], Value::Null);
    assert!(body["user"]["reason"].as_str().unwrap().contains("文件夹"));

    // Behind a junction / symlink
    let outside = util::test_dir("l9ck1-outside");
    fs::write(outside.join("linked.txt"), b"outside-secret").unwrap();
    fs::remove_dir_all(f.user.join("sub")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&*outside, f.user.join("sub")).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", "sub"])
            .arg(&*outside)
            .current_dir(&*f.user)
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        assert!(out.status.success(), "mklink /J failed");
    }
    let (st, _, body) = post_path(&f, "sub/linked.txt").await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["user"]["status"], "unreadable");
    assert_eq!(body["user"]["content"], Value::Null);
    assert_eq!(body["seen"], Value::Null);
    assert!(body["user"]["reason"].as_str().unwrap().contains("链接"));

    // No permission (util::NoEntry)
    {
        let _shut = util::NoEntry::new(&f.user.join("locked"));
        let (st, _, body) = post_path(&f, "locked/a.txt").await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(body["user"]["status"], "unreadable");
        assert_eq!(body["seen"], Value::Null);
        assert!(body["user"]["reason"].as_str().unwrap().contains("权限"), "{body}");
    }

    // Busy on Windows (ERROR_SHARING_VIOLATION 32)
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _lock = fs::OpenOptions::new().read(true).share_mode(0).open(f.user.join("busy.txt")).unwrap();
        let (st, _, body) = post_path(&f, "busy.txt").await;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(body["user"]["status"], "unreadable");
        assert_eq!(body["seen"], Value::Null);
        let reason = body["user"]["reason"].as_str().unwrap();
        assert!(reason.contains("32") || reason.contains("打开"), "{reason}");
    }

    // Clear readonly so TempDir cleanup succeeds cleanly on Windows
    make_writable(&f.user.join("ro.txt"));
}

// 5. Seen credential stability, sensitivity, and length-prefix collision resistance.
#[tokio::test]
async fn seen_credential_determinism_sensitivity_and_length_prefix() {
    let f = conflict_fixture(
        "l9ck1-seen",
        &[("a.txt", b"base"), ("b.txt", b"base")],
        |cand| {
            fs::write(cand.join("a.txt"), b"member-a").unwrap();
            fs::write(cand.join("b.txt"), b"member-b").unwrap();
        },
        |user| {
            fs::write(user.join("a.txt"), b"user-a").unwrap();
            fs::write(user.join("b.txt"), b"user-b").unwrap();
        },
    )
    .await;

    let (_, _, b1) = post_path(&f, "a.txt").await;
    let (_, _, b2) = post_path(&f, "a.txt").await;
    let s1 = assert_valid_seen(&b1["seen"]).to_string();
    let s2 = assert_valid_seen(&b2["seen"]).to_string();
    assert_eq!(s1, s2, "same input twice must give identical seen");

    // Different path -> different seen
    let (_, _, bb) = post_path(&f, "b.txt").await;
    let sb = assert_valid_seen(&bb["seen"]).to_string();
    assert_ne!(s1, sb);

    // Changing 1 byte in user's file -> different seen
    fs::write(f.user.join("a.txt"), b"user-A").unwrap();
    let (_, _, b3) = post_path(&f, "a.txt").await;
    let s3 = assert_valid_seen(&b3["seen"]).to_string();
    assert_ne!(s1, s3);

    // Pure function length-prefix tests (moving characters across adjacent boundaries must not collide)
    let base = compute_seen("ab", "c", "o1", "c1", "p1", SideDigest::Blob("u1"), SideDigest::Blob("m1"));
    assert_eq!(base.len(), 64);
    assert_ne!(base, compute_seen("a", "bc", "o1", "c1", "p1", SideDigest::Blob("u1"), SideDigest::Blob("m1")));
    assert_ne!(base, compute_seen("ab", "c", "o", "1c1", "p1", SideDigest::Blob("u1"), SideDigest::Blob("m1")));
    assert_ne!(base, compute_seen("ab", "c", "o1", "c", "1p1", SideDigest::Blob("u1"), SideDigest::Blob("m1")));
    assert_ne!(
        compute_seen("s", "r", "o", "c", "p", SideDigest::Blob("absent"), SideDigest::Absent),
        compute_seen("s", "r", "o", "c", "p", SideDigest::Absent, SideDigest::Absent),
    );
    assert_ne!(
        compute_seen("s", "r1", "o", "c", "p", SideDigest::Blob("u"), SideDigest::Blob("m")),
        compute_seen("s", "r2", "o", "c", "p", SideDigest::Blob("u"), SideDigest::Blob("m")),
    );
    assert_ne!(
        compute_seen("s", "r", "o", "c", "p", SideDigest::Blob("u"), SideDigest::Blob("m1")),
        compute_seen("s", "r", "o", "c", "p", SideDigest::Blob("u"), SideDigest::Blob("m2")),
    );
    assert_ne!(
        compute_seen("s", "r", "o", "c", "p", SideDigest::Blob("u"), SideDigest::Blob("m1")),
        compute_seen("s", "r", "o", "c", "p", SideDigest::Blob("u"), SideDigest::Absent),
    );
}

// 6. Read-only invariant: user folder snapshot, mirror HEAD & refs, run JSON, and the project's
// data directory inventory (mirror worktree, replaced/, journal/, history/, temp export dirs) are unchanged.
#[tokio::test]
async fn conflict_content_is_strictly_read_only() {
    fn list_tree(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let p = entry.path();
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                if rel == "mirror/.git" || rel.starts_with("mirror/.git/") {
                    continue;
                }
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

    let f = conflict_fixture(
        "l9ck1-ro",
        &[("a.txt", b"base")],
        |cand| fs::write(cand.join("a.txt"), b"member-a").unwrap(),
        |user| fs::write(user.join("a.txt"), b"user-a").unwrap(),
    )
    .await;

    let before_files = contents(&f.user);
    let before_run = f.run(RUN).await.unwrap();
    let mirror = Path::new(before_run["workspace"].as_str().unwrap()).to_path_buf();
    let project_data_dir = mirror.parent().unwrap().to_path_buf();
    let before_data_tree = list_tree(&project_data_dir);
    let before_head = git(&mirror, &["rev-parse", "HEAD"]).await;
    let before_refs = git(&mirror, &["show-ref"]).await;

    let (st, hdr, body) = post_path(&f, "a.txt").await;
    assert_no_store(&hdr);
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_valid_seen(&body["seen"]);

    let after_files = contents(&f.user);
    let after_run = f.run(RUN).await.unwrap();
    let after_data_tree = list_tree(&project_data_dir);
    let after_head = git(&mirror, &["rev-parse", "HEAD"]).await;
    let after_refs = git(&mirror, &["show-ref"]).await;

    assert_eq!(before_files, after_files, "user folder must not change");
    assert_eq!(before_head, after_head, "mirror HEAD must not change");
    assert_eq!(before_refs, after_refs, "mirror refs must not change");
    assert_eq!(before_run, after_run, "run JSON must not change");
    assert_eq!(before_data_tree, after_data_tree, "project data directory inventory must not change");
}

// 7. Conflict row `canUseMember` in stored record, in `shown()`, and legacy fallback when absent.
#[tokio::test]
async fn conflict_rows_carry_can_use_member_and_legacy_fallback() {
    let f = conflict_fixture(
        "l9ck1-rows",
        &[("ok.txt", b"base"), ("ro.txt", b"base")],
        |cand| {
            fs::write(cand.join("ok.txt"), b"m1").unwrap();
            fs::write(cand.join("ro.txt"), b"m2").unwrap();
        },
        |user| {
            fs::write(user.join("ok.txt"), b"u1").unwrap();
            fs::write(user.join("ro.txt"), b"u2").unwrap();
            let mut perms = fs::metadata(user.join("ro.txt")).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(user.join("ro.txt"), perms).unwrap();
        },
    )
    .await;

    let run = f.run(RUN).await.unwrap();
    let wb = &run["writeBack"];
    assert_eq!(wb["canOverwrite"], false);
    let rows = wb["conflicts"].as_array().unwrap();
    let ok_row = rows.iter().find(|r| r["path"] == "ok.txt").unwrap();
    let ro_row = rows.iter().find(|r| r["path"] == "ro.txt").unwrap();
    assert_eq!(ok_row["canUseMember"], true);
    assert_eq!(ro_row["canUseMember"], false);

    // shown() keeps canUseMember and strips hash
    let shown = publish::shown(wb);
    let shown_rows = shown["conflicts"].as_array().unwrap();
    for r in shown_rows {
        assert!(r.get("hash").is_none(), "shown() must strip hash: {r}");
        assert!(r["canUseMember"].is_boolean(), "shown() must keep canUseMember: {r}");
    }

    // Legacy records without `canUseMember` fall back to `canOverwrite`
    let legacy_true = json!({"state": "conflict", "canOverwrite": true, "conflicts": [{"path": "a.txt", "text": "你也改了它"}]});
    let legacy_false = json!({"state": "conflict", "canOverwrite": false, "conflicts": [{"path": "a.txt", "text": "它是只读的"}]});
    assert!(publish::row_can_use_member(&legacy_true, &legacy_true["conflicts"][0]));
    assert!(!publish::row_can_use_member(&legacy_false, &legacy_false["conflicts"][0]));

    make_writable(&f.user.join("ro.txt"));
}

// 8. L9CUIR-3: keep kernel OVERWRITE_NOT_ALLOWED_FOR_FILE button name in lockstep with `ConflictDecide.tsx`.
#[tokio::test]
async fn overwrite_not_allowed_button_name_matches_conflict_decide_ui() {
    let ui_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/ui/src/components/ConflictDecide.tsx");
    let ui_src = fs::read_to_string(&ui_path).unwrap_or_else(|e| panic!("cannot read {}: {e}", ui_path.display()));

    let badge_re = regex::Regex::new(r#"keepMine\s*:\s*\{\s*label:\s*'([^']+)'"#).unwrap();
    let ui_badge_label =
        badge_re.captures(&ui_src).expect("ConflictDecide.tsx CHOICE_BADGE.keepMine.label pattern changed").get(1).unwrap().as_str();

    let btn_re = regex::Regex::new(r#"data-testid="conflict-keep-mine-btn"[\s\S]*?<span>([^<]+)</span>"#).unwrap();
    let ui_btn_label =
        btn_re.captures(&ui_src).expect("ConflictDecide.tsx conflict-keep-mine-btn label pattern changed").get(1).unwrap().as_str();

    assert_eq!(ui_badge_label, ui_btn_label, "ConflictDecide.tsx keepMine badge and button labels drifted");
    assert_eq!(OPT_KEEP_MINE, ui_btn_label, "OPT_KEEP_MINE drifted from ConflictDecide.tsx");

    // Exercise prepare_overwrite on a ReadOnly row (canUseMember == false) and verify the actual error message.
    let f = conflict_fixture(
        "l9cuir-not-allowed-btn",
        &[("ro.txt", b"base")],
        |cand| fs::write(cand.join("ro.txt"), b"member-ro").unwrap(),
        |user| {
            fs::write(user.join("ro.txt"), b"user-ro").unwrap();
            let mut perms = fs::metadata(user.join("ro.txt")).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(user.join("ro.txt"), perms).unwrap();
        },
    )
    .await;

    let res = prepare_overwrite(
        &f.state,
        &f.session,
        RUN,
        &f.user.to_string_lossy(),
        &[OverwriteDecision { path: "ro.txt".into(), choice: OverwriteChoice::UseMember { seen: "a".repeat(64) } }],
    )
    .await;
    make_writable(&f.user.join("ro.txt"));

    let err = res.err().expect("useMember on ReadOnly row must be rejected");
    assert_eq!(err.code, Some("OVERWRITE_NOT_ALLOWED_FOR_FILE"));
    assert!(
        err.message.contains(&format!("“{ui_btn_label}”")),
        "OVERWRITE_NOT_ALLOWED_FOR_FILE must use UI button name “{ui_btn_label}”, got: {}",
        err.message
    );
    assert!(
        !err.message.contains("保留我的版本"),
        "OVERWRITE_NOT_ALLOWED_FOR_FILE must not use stale button name 保留我的版本, got: {}",
        err.message
    );
}
