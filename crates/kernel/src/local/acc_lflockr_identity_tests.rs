use std::fs::OpenOptions;

use super::*;

#[cfg(windows)]
fn make_dir_junction(parent: &Path, link_name: &str, target: &Path) {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J", link_name, target.to_str().unwrap()])
        .current_dir(parent)
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(unix)]
fn make_dir_junction(parent: &Path, link_name: &str, target: &Path) {
    std::os::unix::fs::symlink(target, parent.join(link_name)).unwrap();
}

#[cfg(windows)]
fn remove_dir_junction(path: &Path) {
    let _ = fs::remove_dir(path);
}

#[cfg(unix)]
fn remove_dir_junction(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Q1 (end-to-end): Replace `index.lock` with same bytes + restored mtime, rename-over, and
/// hardlink to another file; verify `clear_orphan_locks` never deletes the replaced file.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q1_killed_locks_identity_spoof_resisted() {
    let mut w = world("acc-q1").await;
    let user = util::test_dir("acc-q1-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    // Record an orphan index.lock
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"identical-payload").unwrap();
    let orig_mtime = fs::metadata(&index_lock).unwrap().modified().unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    let saved_rec = fs::read(base.join(LOCK_RECORD_FILE)).unwrap();

    // Attempt 1: delete + recreate with identical bytes + same mtime
    fs::remove_file(&index_lock).unwrap();
    fs::write(&index_lock, b"identical-payload").unwrap();
    OpenOptions::new().write(true).open(&index_lock).unwrap().set_modified(orig_mtime).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "Q1: recreated lock with same bytes+mtime must NOT be deleted");
    assert!(!base.join(LOCK_RECORD_FILE).exists());

    // Attempt 2: rename-over from sibling file with identical bytes + same mtime
    fs::write(base.join(LOCK_RECORD_FILE), &saved_rec).unwrap();
    let other = mirror.join(".git").join("other.tmp");
    fs::write(&other, b"identical-payload").unwrap();
    OpenOptions::new().write(true).open(&other).unwrap().set_modified(orig_mtime).unwrap();
    fs::rename(&other, &index_lock).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "Q1: renamed-over lock must NOT be deleted");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "Q1: record must be invalidated after rename-over mismatch");

    // Attempt 3: hard link `index.lock` to a brand new file with identical bytes + same mtime
    fs::write(base.join(LOCK_RECORD_FILE), &saved_rec).unwrap();
    let decoy = mirror.join(".git").join("decoy.txt");
    fs::write(&decoy, b"identical-payload").unwrap();
    OpenOptions::new().write(true).open(&decoy).unwrap().set_modified(orig_mtime).unwrap();
    fs::remove_file(&index_lock).unwrap();
    fs::hard_link(&decoy, &index_lock).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "Q1: hardlink to different file must NOT be deleted");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "Q1: record must be invalidated after hardlink mismatch");
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(&decoy);
}

/// Q2 (end-to-end): `index.lock` is a hard link to another file at recognition time.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q2_hardlink_recognition_and_cleanup() {
    let mut w = world("acc-q2").await;
    let user = util::test_dir("acc-q2-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let sibling = base.join("sibling-hardlink-target.txt");
    fs::write(&sibling, b"important-sibling-bytes").unwrap();
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::hard_link(&sibling, &index_lock).unwrap();

    // Case A: sibling is held open -> A7 blocks recognition
    #[cfg(windows)]
    {
        let _open = File::open(&sibling).unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!base.join(LOCK_RECORD_FILE).exists(), "Q2: hardlink must not be recorded while sibling name is open");
    }

    // Case B: sibling is NOT open -> recognized, then cleanup deletes ONLY `index.lock`, sibling intact
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "Q2: closed hardlink is recorded");
    killed_locks::clear_orphan_locks(&mirror);
    assert!(!index_lock.exists(), "Q2: index.lock link name is removed");
    assert!(sibling.is_file(), "Q2: sibling hardlink name must still exist");
    assert_eq!(fs::read(&sibling).unwrap(), b"important-sibling-bytes");
    let _ = fs::remove_file(&sibling);
}

/// Q4: Record file edge cases: UTF-8 BOM, duplicate JSON keys, Unicode variants, numeric overflow,
/// deep nesting, hardlinked record file, open record file, stale temp file, concurrent cleanup.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q4_record_file_adversarial() {
    let mut w = world("acc-q4").await;
    let user = util::test_dir("acc-q4-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let mirror_norm = registry::normalize(&mirror).to_string_lossy().into_owned();
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    fs::write(&index_lock, b"keep-me").unwrap();
    let id_index = identity_of(&index_lock);
    let valid_rec =
        KilledLockRecord { lock_name: "index.lock".into(), mirror_path: mirror_norm.clone(), killed_at_ms: 1, identity: id_index.clone() };
    let valid_json = json!({ "locks": [valid_rec] }).to_string();

    // 1. UTF-8 BOM + valid JSON
    let mut with_bom = vec![0xEF, 0xBB, 0xBF];
    with_bom.extend_from_slice(valid_json.as_bytes());
    fs::write(&rec_path, &with_bom).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "BOM record must be rejected");
    assert!(!rec_path.exists(), "BOM record file must be invalidated");

    // 2. Duplicate JSON key `locks`
    let rec_one = serde_json::to_string(&valid_rec).unwrap();
    let dup_key = format!(r#"{{"locks":[],"locks":[{rec_one}]}}"#);
    fs::write(&rec_path, &dup_key).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    // Note: serde_json rejects duplicate struct fields! Verify it!
    assert!(index_lock.is_file(), "duplicate JSON key `locks` must be rejected");
    assert!(!rec_path.exists(), "duplicate JSON key `locks` record must be invalidated");

    // 3. Duplicate JSON key `lockName` inside record
    let dup_field = format!(
        r#"{{"locks":[{{"lockName":"HEAD.lock","lockName":"index.lock","mirrorPath":{},"killedAtMs":1,"identity":{}}}]}}"#,
        serde_json::to_string(&mirror_norm).unwrap(),
        serde_json::to_string(&id_index).unwrap()
    );
    fs::write(&rec_path, &dup_field).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "duplicate field `lockName` must be rejected");
    assert!(!rec_path.exists(), "duplicate field `lockName` record must be invalidated");

    // 4. Unicode lookalike / zero-width / fullwidth `lockName`
    for (label, name) in [
        ("cyrillic_i", "\u{0456}ndex.lock"),
        ("zwsp", "in\u{200b}dex.lock"),
        ("fullwidth_dot", "index\u{ff0e}lock"),
        ("combining", "index.lo\u{0301}ck"),
    ] {
        let bad = json!({ "locks": [{ "lockName": name, "mirrorPath": mirror_norm, "killedAtMs": 1, "identity": id_index }] });
        fs::write(&rec_path, bad.to_string()).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "Unicode variant {label} must not delete index.lock");
    }

    // 5. Numeric overflow in `len` and `killedAtMs`
    for (label, payload) in [
        (
            "u64_overflow",
            format!(
                r#"{{"locks":[{{"lockName":"index.lock","mirrorPath":{},"killedAtMs":1,"identity":{{"len":18446744073709551616,"modifiedNs":"1","createdNs":null,"fileId":"x","sha256":"y"}}}}]}}"#,
                serde_json::to_string(&mirror_norm).unwrap()
            ),
        ),
        (
            "i64_overflow",
            format!(
                r#"{{"locks":[{{"lockName":"index.lock","mirrorPath":{},"killedAtMs":999999999999999999999999,"identity":{}}}]}}"#,
                serde_json::to_string(&mirror_norm).unwrap(),
                serde_json::to_string(&id_index).unwrap()
            ),
        ),
    ] {
        fs::write(&rec_path, &payload).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "{label} must be rejected");
    }

    // 6. Deep nesting (4000 nested arrays, < 16 KiB)
    let deep = format!("{}{}", "[".repeat(4000), "]".repeat(4000));
    fs::write(&rec_path, &deep).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "deep nesting must be rejected without stack overflow");

    // 7. Record file itself is a hard link to another file
    let other_file = base.join("other-record-link.txt");
    fs::write(&other_file, b"{not json").unwrap();
    fs::hard_link(&other_file, &rec_path).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(!rec_path.exists(), "invalid hardlinked record name must be removed");
    assert!(other_file.is_file(), "sibling of hardlinked record must survive");
    assert!(index_lock.is_file());
    let _ = fs::remove_file(&other_file);

    // 8. Record file held open by another handle (Windows: share_mode(0) blocks read)
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        fs::write(&rec_path, &valid_json).unwrap();
        let _excl = OpenOptions::new().read(true).share_mode(0).open(&rec_path).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "unreadable record file must not delete lock");
        drop(_excl);
        let _ = fs::remove_file(&rec_path);
    }

    // 9. Stale temp file `killed-git-locks.json.99999-0-abcdef012345.tmp`
    let stale_tmp = base.join("killed-git-locks.json.99999-0-abcdef012345.tmp");
    fs::write(&stale_tmp, &valid_json).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "stale tmp file must never be treated as active record");
    let _ = fs::remove_file(&stale_tmp);

    // 10. Two concurrent clear_orphan_locks on the same valid record
    fs::write(&rec_path, &valid_json).unwrap();
    let m1 = mirror.clone();
    let m2 = mirror.clone();
    let t1 = tokio::task::spawn_blocking(move || killed_locks::clear_orphan_locks(&m1));
    let t2 = tokio::task::spawn_blocking(move || killed_locks::clear_orphan_locks(&m2));
    t1.await.unwrap();
    t2.await.unwrap();
    assert!(!index_lock.exists(), "concurrent clear must cleanly delete valid orphan lock once");
    assert!(!rec_path.exists());
}

/// Q8: Adversarial tests for `explain_lock_error`!
/// Tests: `..` escaping `.git`, directory named `*.lock`, symlink pointing outside `.git`,
/// two locks named in stderr, `yarn.lock`, and exact wording of all 3 manual-handling cases.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q8_explain_lock_error_adversarial() {
    let mut w = world("acc-q8").await;
    let user = util::test_dir("acc-q8-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let git_dir = mirror.join(".git");

    // Case 1: Path with `..` pointing outside `.git` (e.g. `<mirror>/.git/../outside.lock`)
    let outside_in_mirror = put(&mirror, "outside.lock", b"user-data");
    let dotdot_err = format!("fatal: Unable to create '{}\\..\\outside.lock': File exists.", git_dir.display());
    let res_dotdot = killed_locks::explain_lock_error(&mirror, &dotdot_err);
    assert_eq!(res_dotdot, None, "Q8-1: path with `..` escaping .git must return None");
    let _ = fs::remove_file(&outside_in_mirror);

    // Case 2: Named path is a DIRECTORY (e.g. `<mirror>/.git/dir.lock`) — previously Blocker 1!
    let dir_lock = git_dir.join("dir.lock");
    fs::create_dir(&dir_lock).unwrap();
    let dir_err = format!("fatal: Unable to create '{}': File exists.", dir_lock.display());
    let res_dir = killed_locks::explain_lock_error(&mirror, &dir_err);
    assert_eq!(res_dir, None, "Q8-2: directory named dir.lock must return None (Blocker 1 fixed)");
    let _ = fs::remove_dir(&dir_lock);

    // Case 3: Named lock is a SYMLINK pointing outside `.git` to user's file (and junction subdir)
    let user_secret = put(&user, "secret.lock", b"user-precious");
    let sym_lock = git_dir.join("sym.lock");
    #[cfg(windows)]
    let sym_ok = std::os::windows::fs::symlink_file(&user_secret, &sym_lock).is_ok();
    #[cfg(not(windows))]
    let sym_ok = std::os::unix::fs::symlink(&user_secret, &sym_lock).is_ok();
    if sym_ok {
        let sym_err = format!("fatal: Unable to create '{}': File exists.", sym_lock.display());
        let res_sym = killed_locks::explain_lock_error(&mirror, &sym_err);
        assert_eq!(res_sym, None, "Q8-3a: symlink lock pointing outside .git must return None");
        let _ = fs::remove_file(&sym_lock);
    }
    // Also test a directory junction / symlink inside `.git/sub` pointing to `user`!
    let sub_junc = git_dir.join("sub");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", "sub", user.to_str().unwrap()])
            .current_dir(&git_dir)
            .stdin(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&user, &sub_junc).unwrap();
    let junc_err = format!("fatal: Unable to create '{}': File exists.", sub_junc.join("secret.lock").display());
    let res_junc = killed_locks::explain_lock_error(&mirror, &junc_err);
    assert_eq!(res_junc, None, "Q8-3b: lock behind junction/symlink dir inside .git must return None");
    #[cfg(windows)]
    let _ = fs::remove_dir(&sub_junc);
    #[cfg(unix)]
    let _ = fs::remove_file(&sub_junc);

    // Case 4: Stderr names TWO locks
    let real_lock = git_dir.join("index.lock");
    fs::write(&real_lock, b"x").unwrap();
    let missing_lock = git_dir.join("HEAD.lock");
    let two_first_missing = format!(
        "fatal: Unable to create '{}': File exists.\nfatal: Unable to create '{}': File exists.",
        missing_lock.display(),
        real_lock.display()
    );
    let res_two_a = killed_locks::explain_lock_error(&mirror, &two_first_missing);
    assert!(
        res_two_a.as_deref().is_some_and(|m| m.contains("index.lock")),
        "Q8-4a: when first named lock is missing and second exists, must name the second lock, got {res_two_a:?}"
    );

    // Case 4c: First named lock is a directory, second is a plain file -> must name the second lock
    fs::create_dir(&dir_lock).unwrap();
    let two_first_dir = format!(
        "fatal: Unable to create '{}': File exists.\nfatal: Unable to create '{}': File exists.",
        dir_lock.display(),
        real_lock.display()
    );
    let res_two_c = killed_locks::explain_lock_error(&mirror, &two_first_dir);
    assert!(
        res_two_c.as_deref().is_some_and(|m| m.contains("index.lock") && !m.contains("dir.lock")),
        "Q8-4c: when first named lock is a directory and second is a plain file, must name the second lock, got {res_two_c:?}"
    );
    let _ = fs::remove_dir(&dir_lock);

    // Case 4b: Both locks exist -> must name the first lock
    fs::write(&missing_lock, b"y").unwrap();
    let two_both_exist = format!(
        "fatal: Unable to create '{}': File exists.\nfatal: Unable to create '{}': File exists.",
        missing_lock.display(),
        real_lock.display()
    );
    let res_two_b = killed_locks::explain_lock_error(&mirror, &two_both_exist);
    assert!(
        res_two_b.as_deref().is_some_and(|m| m.contains("HEAD.lock")),
        "Q8-4b: when both locks exist, must name the first lock, got {res_two_b:?}"
    );

    // Case 5: User project `yarn.lock`
    let yarn_in_mirror = put(&mirror, "yarn.lock", b"yarn");
    let yarn_err_1 = "error: open(\"yarn.lock\"): Permission denied";
    let yarn_err_2 = format!("fatal: Unable to create '{}': File exists.", yarn_in_mirror.display());
    assert_eq!(killed_locks::explain_lock_error(&mirror, yarn_err_1), None, "Q8-5a: yarn.lock open error must return None");
    assert_eq!(killed_locks::explain_lock_error(&mirror, &yarn_err_2), None, "Q8-5b: yarn.lock outside .git must return None");

    // Case 6: Verify exact user-facing wording for manual-handling scenarios
    let packed_lock = git_dir.join("packed-refs.lock");
    fs::write(&packed_lock, b"shared").unwrap();
    let msg_shared =
        killed_locks::explain_lock_error(&mirror, &format!("fatal: Unable to create '{}': File exists.", packed_lock.display())).unwrap();
    let msg_index =
        killed_locks::explain_lock_error(&mirror, &format!("fatal: Unable to create '{}': File exists.", real_lock.display())).unwrap();
    for (label, msg, expected_name) in [("shared", &msg_shared, "packed-refs.lock"), ("index", &msg_index, "index.lock")] {
        assert!(msg.contains(expected_name), "Q8-6 ({label}): must name {expected_name}: {msg}");
        assert!(msg.contains("程序无法确认它的来源"), "Q8-6 ({label}): must state origin is unconfirmed: {msg}");
        assert!(!msg.contains("我们留下的") && !msg.contains("删除这个项目"), "Q8-6 ({label}): forbidden wording in {msg}");
    }

    let _ = fs::remove_file(&real_lock);
    let _ = fs::remove_file(&missing_lock);
    let _ = fs::remove_file(&packed_lock);
    let _ = fs::remove_file(&yarn_in_mirror);
}

/// Q10: Crash / power-loss states: half-written record + temp file, record present while lock
/// already deleted, lock present while record deleted.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q10_crash_recovery_states() {
    let mut w = world("acc-q10").await;
    let user = util::test_dir("acc-q10-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    // 1. Half-written record + leftover temp file
    fs::write(&index_lock, b"live-or-unknown").unwrap();
    fs::write(&rec_path, b"{\"locks\":[{\"lockName\":\"index.lo").unwrap();
    let tmp = base.join("killed-git-locks.json.1234-0-aabbccddeeff.tmp");
    fs::write(&tmp, b"partial").unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "half-written record must NOT delete lock");
    assert!(!rec_path.exists(), "half-written record must be invalidated so it never jams");
    let _ = fs::remove_file(&tmp);

    // 2. Record present, lock already manually deleted by user
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    let _ = pre;
    fs::remove_file(&index_lock).unwrap();
    let pre2 = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"temp-lock").unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre2);
    assert!(rec_path.is_file());
    fs::remove_file(&index_lock).unwrap(); // user manually deleted lock
    let status = worktree::git(&mirror, &["status", "--porcelain"]).await;
    assert!(status.ok, "next git must succeed when lock already manually deleted: {status:?}");
    assert!(!rec_path.exists(), "stale record must be cleaned up");

    // 3. Lock present, record manually deleted by user
    fs::write(&index_lock, b"manual-lock").unwrap();
    assert!(!rec_path.exists());
    let status2 = worktree::git(&mirror, &["add", "--all"]).await;
    assert!(!status2.ok, "git add must fail when lock exists without record");
    assert!(index_lock.is_file(), "lock without record must NEVER be deleted");
    let _ = fs::remove_file(&index_lock);
}

/// AM1: On case-insensitive volumes (Windows / macOS), a real uppercase `INDEX.lock` on disk paired
/// with a record naming `"index.lock"` (with matching full identity) must NOT be deleted because
/// `has_exact_entry` requires a byte-for-byte directory entry match.
/// (Skipped on Linux / case-sensitive volumes via `#[cfg(any(windows, target_os = "macos"))]`, where
/// opening `index.lock` cannot alias `INDEX.lock`.)
#[cfg(any(windows, target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn acc_am1_case_alias_index_lock_not_deleted() {
    let mut w = world("acc-am1").await;
    let user = util::test_dir("acc-am1-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let upper_lock = mirror.join(".git").join("INDEX.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    fs::write(&upper_lock, b"uppercase-case-alias").unwrap();
    let id_upper = identity_of(&upper_lock);
    let mirror_norm = registry::normalize(&mirror).to_string_lossy().into_owned();
    let rec = json!({
        "locks": [KilledLockRecord {
            lock_name: "index.lock".into(),
            mirror_path: mirror_norm,
            killed_at_ms: 1,
            identity: id_upper,
        }]
    });
    fs::write(&rec_path, rec.to_string()).unwrap();

    killed_locks::clear_orphan_locks(&mirror);
    assert!(upper_lock.is_file(), "AM1: uppercase INDEX.lock on disk must NOT be deleted by an index.lock record");
    assert!(!rec_path.exists(), "AM1: unmatched record must be invalidated");
    let _ = fs::remove_file(&upper_lock);
}

/// AM2: `<data_dir>/local/<id>` replaced with a directory junction / symlink pointing elsewhere ->
/// neither recognized nor cleared, and the pointed-to target is never touched.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am2_base_junction_rejected() {
    let mut w = world("acc-am2").await;
    let user = util::test_dir("acc-am2-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let local_dir = w.data.join("local");
    let base = local_dir.join(&id);
    let decoy = util::test_dir("acc-am2-decoy");
    let decoy_base = decoy.join("real-base");
    fs::rename(&base, &decoy_base).unwrap();
    make_dir_junction(&local_dir, &id, &decoy_base);

    let mirror = base.join("mirror");
    let decoy_lock = decoy_base.join("mirror").join(".git").join("index.lock");
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&decoy_lock, b"decoy-lock-bytes").unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(!decoy_base.join(LOCK_RECORD_FILE).exists(), "AM2: must NOT record lock when base is a junction");

    // Also plant a valid record inside the decoy base and call clear_orphan_locks.
    let id_lock = identity_of(&decoy_lock);
    let rec = json!({
        "locks": [KilledLockRecord {
            lock_name: "index.lock".into(),
            mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
            killed_at_ms: 1,
            identity: id_lock,
        }]
    });
    fs::write(decoy_base.join(LOCK_RECORD_FILE), rec.to_string()).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(decoy_lock.is_file(), "AM2: must NOT delete lock when base is a junction");
    assert!(decoy_base.join(LOCK_RECORD_FILE).is_file(), "AM2: must NOT touch decoy record when base is a junction");

    remove_dir_junction(&base);
    let _ = fs::remove_dir_all(&decoy);
}

/// AM3: `<mirror>/.git` replaced with a directory junction / symlink pointing elsewhere ->
/// neither recognized nor cleared, and the pointed-to target is never touched.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am3_git_dir_junction_rejected() {
    let mut w = world("acc-am3").await;
    let user = util::test_dir("acc-am3-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let git_dir = mirror.join(".git");
    let decoy = util::test_dir("acc-am3-decoy");
    let decoy_git = decoy.join("real-git");
    fs::rename(&git_dir, &decoy_git).unwrap();
    make_dir_junction(&mirror, ".git", &decoy_git);

    let decoy_lock = decoy_git.join("index.lock");
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&decoy_lock, b"decoy-git-lock").unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "AM3: must NOT record lock when .git is a junction");

    // Plant a matching record in `base` and call clear_orphan_locks.
    let id_lock = identity_of(&decoy_lock);
    let rec = json!({
        "locks": [KilledLockRecord {
            lock_name: "index.lock".into(),
            mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
            killed_at_ms: 1,
            identity: id_lock,
        }]
    });
    fs::write(base.join(LOCK_RECORD_FILE), rec.to_string()).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(decoy_lock.is_file(), "AM3: must NOT delete lock behind .git junction");
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "AM3: stands_copy must bail before touching record when .git is a junction");

    remove_dir_junction(&git_dir);
    let _ = fs::remove_file(base.join(LOCK_RECORD_FILE));
    let _ = fs::remove_dir_all(&decoy);
}

/// AM4: Lock file larger than `MAX_HASH_BYTES` (1 MiB) -> never recorded on recognition; on
/// cleanup, even with a matching forged record, record is invalidated and lock file is untouched.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am4_oversized_lock_rejected_on_record_and_clear() {
    let mut w = world("acc-am4").await;
    let user = util::test_dir("acc-am4-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    let oversized = vec![b'X'; 1024 * 1024 + 1];
    fs::write(&index_lock, &oversized).unwrap();

    // 1. Recognition must refuse oversized lock.
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(!rec_path.exists(), "AM4: lock > 1 MiB must NOT be recorded");

    // 2. Cleanup with matching record must invalidate record and leave lock untouched.
    let id_big = identity_of(&index_lock);
    assert_eq!(id_big.len, 1024 * 1024 + 1);
    let rec = json!({
        "locks": [KilledLockRecord {
            lock_name: "index.lock".into(),
            mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
            killed_at_ms: 1,
            identity: id_big,
        }]
    });
    fs::write(&rec_path, rec.to_string()).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "AM4: lock > 1 MiB must NOT be deleted on cleanup");
    assert!(!rec_path.exists(), "AM4: record pointing to oversized lock must be invalidated");
    let _ = fs::remove_file(&index_lock);
}

/// AM5 / AM6 / AM7: Mutate the SAME file in place (no delete/recreate, `file_id` stays identical):
/// - AM5: change content only (same length, restore mtime & ctime) -> must NOT delete;
/// - AM6: change mtime only (same content, same ctime) -> must NOT delete;
/// - AM7 (Windows): change ctime only via `SetFileTime` (`FileTimesExt::set_created`) -> must NOT delete.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am5_am6_am7_in_place_mutations_preserve_file_id_and_reject_clear() {
    use std::io::{Seek, Write};

    let mut w = world("acc-am567").await;
    let user = util::test_dir("acc-am567-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"aaaa").unwrap();
    let orig_meta = fs::metadata(&index_lock).unwrap();
    let orig_mtime = orig_meta.modified().unwrap();
    #[cfg(windows)]
    let orig_ctime = orig_meta.created().unwrap();
    let orig_id = identity_of(&index_lock);

    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    let saved_rec = fs::read(&rec_path).unwrap();

    // Helper: set timestamps in place on the open file handle.
    let set_times = |path: &Path, mtime: SystemTime, ctime: Option<SystemTime>| {
        let f = OpenOptions::new().write(true).open(path).unwrap();
        #[cfg(windows)]
        let times = {
            use std::os::windows::fs::FileTimesExt;
            let t = fs::FileTimes::new().set_modified(mtime);
            if let Some(ct) = ctime { t.set_created(ct) } else { t }
        };
        #[cfg(not(windows))]
        let times = {
            let _ = ctime;
            fs::FileTimes::new().set_modified(mtime)
        };
        f.set_times(times).unwrap();
    };

    #[cfg(unix)]
    let unix_stable_id = |file_id: &str| {
        let parts: Vec<&str> = file_id.split('-').collect();
        assert_eq!(parts.len(), 5, "unix file_id must be dev-ino-ctime-ctime_nsec-made: {file_id}");
        (parts[0].to_string(), parts[1].to_string(), parts[4].to_string())
    };

    // AM5: change content in place (same length, restore mtime & ctime so ONLY sha256 differs on
    // Windows; on Unix, POSIX automatically advances inode ctime inside `file_id`, which fails
    // closed while `dev`/`ino`/`birthtime` stay identical).
    {
        let mut f = OpenOptions::new().write(true).open(&index_lock).unwrap();
        f.rewind().unwrap();
        f.write_all(b"bbbb").unwrap();
        f.flush().unwrap();
    }
    #[cfg(windows)]
    set_times(&index_lock, orig_mtime, Some(orig_ctime));
    #[cfg(not(windows))]
    set_times(&index_lock, orig_mtime, None);
    let after_am5 = identity_of(&index_lock);
    #[cfg(windows)]
    assert_eq!(after_am5.file_id, orig_id.file_id, "AM5: file_id must be unchanged");
    #[cfg(unix)]
    assert_eq!(
        unix_stable_id(&after_am5.file_id),
        unix_stable_id(&orig_id.file_id),
        "AM5: dev/ino/birthtime must be unchanged on in-place write"
    );
    assert_eq!(after_am5.len, orig_id.len, "AM5: len must be unchanged");
    assert_eq!(after_am5.modified_ns, orig_id.modified_ns, "AM5: modified_ns must be unchanged");
    assert_eq!(after_am5.created_ns, orig_id.created_ns, "AM5: created_ns must be unchanged");
    assert_ne!(after_am5.sha256, orig_id.sha256, "AM5: sha256 must differ");

    fs::write(&rec_path, &saved_rec).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "AM5: in-place content change (sha256 mismatch) must NOT delete lock");
    assert!(!rec_path.exists(), "AM5: record must be invalidated");

    // AM6: restore content, change modified_ns only (same file_id on Windows; same dev/ino/birthtime
    // on Unix where POSIX advances inode ctime).
    {
        let mut f = OpenOptions::new().write(true).open(&index_lock).unwrap();
        f.rewind().unwrap();
        f.write_all(b"aaaa").unwrap();
        f.flush().unwrap();
    }
    let shifted_mtime = orig_mtime + Duration::from_secs(10);
    #[cfg(windows)]
    set_times(&index_lock, shifted_mtime, Some(orig_ctime));
    #[cfg(not(windows))]
    set_times(&index_lock, shifted_mtime, None);
    let after_am6 = identity_of(&index_lock);
    #[cfg(windows)]
    assert_eq!(after_am6.file_id, orig_id.file_id, "AM6: file_id must be unchanged");
    #[cfg(unix)]
    assert_eq!(
        unix_stable_id(&after_am6.file_id),
        unix_stable_id(&orig_id.file_id),
        "AM6: dev/ino/birthtime must be unchanged on in-place mtime change"
    );
    assert_eq!(after_am6.sha256, orig_id.sha256, "AM6: sha256 must be unchanged");
    assert_eq!(after_am6.created_ns, orig_id.created_ns, "AM6: created_ns must be unchanged");
    assert_ne!(after_am6.modified_ns, orig_id.modified_ns, "AM6: modified_ns must differ");

    fs::write(&rec_path, &saved_rec).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "AM6: in-place mtime change (modified_ns mismatch) must NOT delete lock");
    assert!(!rec_path.exists(), "AM6: record must be invalidated");

    // AM7 (Windows): restore mtime, change created_ns only via SetFileTime (same MFT file ID, len, sha256, modified_ns).
    // Note: on Windows `contain::volume::file_identity_of` embeds `<mft_id>-<created_ns>`, so shifting
    // creation time also shifts the suffix of `file_id` while keeping the MFT ID unchanged. We verify
    // BOTH (a) real `SetFileTime` in-place creation-time change is rejected, AND (b) a record whose
    // `file_id`/`len`/`modified_ns`/`sha256` match the file on disk while `created_ns` is `None` is
    // rejected (isolating the `created_ns` field itself so hardcoding `created_ns: None` turns red).
    #[cfg(windows)]
    {
        let shifted_ctime = orig_ctime + Duration::from_secs(10);
        set_times(&index_lock, orig_mtime, Some(shifted_ctime));
        let after_am7 = identity_of(&index_lock);
        assert_eq!(
            after_am7.file_id.split('-').next(),
            orig_id.file_id.split('-').next(),
            "AM7: MFT file ID must be unchanged after SetFileTime"
        );
        assert_eq!(after_am7.sha256, orig_id.sha256, "AM7: sha256 must be unchanged");
        assert_eq!(after_am7.modified_ns, orig_id.modified_ns, "AM7: modified_ns must be unchanged");
        assert_ne!(after_am7.created_ns, orig_id.created_ns, "AM7: created_ns must differ");

        fs::write(&rec_path, &saved_rec).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "AM7a: in-place ctime change via SetFileTime must NOT delete lock");
        assert!(!rec_path.exists(), "AM7a: record must be invalidated");

        // AM7b: record with matching `file_id`/`len`/`modified_ns`/`sha256` but `created_ns: None`
        // must NOT match the real file (whose `created_ns` is `Some(...)`).
        let mut id_no_ctime = after_am7.clone();
        id_no_ctime.created_ns = None;
        let rec_no_ctime = json!({
            "locks": [KilledLockRecord {
                lock_name: "index.lock".into(),
                mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
                killed_at_ms: 1,
                identity: id_no_ctime,
            }]
        });
        fs::write(&rec_path, rec_no_ctime.to_string()).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "AM7b: record with created_ns=None must NOT delete file whose created_ns is Some");
        assert!(!rec_path.exists(), "AM7b: record must be invalidated");
    }

    let _ = fs::remove_file(&index_lock);
}

/// AM9: Hand-crafted record with empty `file_id`, `modified_ns`, or `sha256` must be rejected at
/// record-validation time (before touching the lock), invalidating the whole record file while
/// leaving the lock untouched.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am9_empty_identity_fields_rejected() {
    let mut w = world("acc-am9").await;
    let user = util::test_dir("acc-am9-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let mirror_norm = registry::normalize(&mirror).to_string_lossy().into_owned();
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    fs::write(&index_lock, b"keep-me").unwrap();
    let base_id = identity_of(&index_lock);

    // On Windows, hold `index.lock` with share_mode(0) so that if `read_and_validate_records`
    // failed to reject the empty field, `verify_and_remove_open_handle` would return `KeepRecord`
    // and leave the record file behind — proving rejection happens in `read_and_validate_records`.
    #[cfg(windows)]
    let _excl = {
        use std::os::windows::fs::OpenOptionsExt;
        OpenOptions::new().read(true).share_mode(0).open(&index_lock).unwrap()
    };

    for (label, mut bad_id) in [("empty_file_id", base_id.clone()), ("empty_modified_ns", base_id.clone()), ("empty_sha256", base_id)] {
        match label {
            "empty_file_id" => bad_id.file_id.clear(),
            "empty_modified_ns" => bad_id.modified_ns.clear(),
            "empty_sha256" => bad_id.sha256.clear(),
            _ => unreachable!(),
        }
        let rec = json!({
            "locks": [KilledLockRecord {
                lock_name: "index.lock".into(),
                mirror_path: mirror_norm.clone(),
                killed_at_ms: 1,
                identity: bad_id,
            }]
        });
        fs::write(&rec_path, rec.to_string()).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "AM9 ({label}): lock must NOT be deleted");
        assert!(!rec_path.exists(), "AM9 ({label}): record with empty identity field must be rejected and invalidated immediately");
    }

    #[cfg(windows)]
    drop(_excl);
    let _ = fs::remove_file(&index_lock);
}
