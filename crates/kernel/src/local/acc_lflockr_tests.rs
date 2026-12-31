use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::killed_locks::{self, FILE as LOCK_RECORD_FILE, KilledLockRecord, LockIdentity};
use super::super::registry;
use super::super::routes::tests::world;
use crate::util;
use crate::worktree::{self, Ended};

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

async fn run_git_ok(dir: &Path, args: &[&str]) {
    let out = worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {out:?}");
}

fn identity_of(path: &Path) -> LockIdentity {
    let file = File::open(path).unwrap();
    let meta = file.metadata().unwrap();
    let nanos = |t: std::io::Result<SystemTime>| t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos().to_string());
    let bytes = fs::read(path).unwrap();
    LockIdentity {
        len: meta.len(),
        modified_ns: nanos(meta.modified()).unwrap(),
        created_ns: nanos(meta.created()),
        file_id: contain::volume::file_identity_of(&file).unwrap(),
        sha256: util::hex(&Sha256::digest(&bytes)),
    }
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

    // Record an orphan index.lock
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"identical-payload").unwrap();
    let orig_mtime = fs::metadata(&index_lock).unwrap().modified().unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, &pre);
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

    // Attempt 3: hard link `index.lock` to a brand new file with identical bytes + same mtime
    fs::write(base.join(LOCK_RECORD_FILE), &saved_rec).unwrap();
    let decoy = mirror.join(".git").join("decoy.txt");
    fs::write(&decoy, b"identical-payload").unwrap();
    OpenOptions::new().write(true).open(&decoy).unwrap().set_modified(orig_mtime).unwrap();
    fs::remove_file(&index_lock).unwrap();
    fs::hard_link(&decoy, &index_lock).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "Q1: hardlink to different file must NOT be deleted");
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

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::hard_link(&sibling, &index_lock).unwrap();

    // Case A: sibling is held open -> A7 blocks recognition
    #[cfg(windows)]
    {
        let _open = File::open(&sibling).unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, &pre);
        assert!(!base.join(LOCK_RECORD_FILE).exists(), "Q2: hardlink must not be recorded while sibling name is open");
    }

    // Case B: sibling is NOT open -> recognized, then cleanup deletes ONLY `index.lock`, sibling intact
    killed_locks::record_orphan_after_kill(&mirror, true, &pre);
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
    eprintln!("[Q4] BOM: lock_still_exists={}, rec_still_exists={}", index_lock.is_file(), rec_path.exists());
    assert!(index_lock.is_file(), "BOM record must be rejected");

    // 2. Duplicate JSON key `locks`
    let rec_one = serde_json::to_string(&valid_rec).unwrap();
    let dup_key = format!(r#"{{"locks":[],"locks":[{rec_one}]}}"#);
    fs::write(&rec_path, &dup_key).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    eprintln!("[Q4] duplicate top-level key `locks`: lock_still_exists={}", index_lock.is_file());
    // Note: serde_json rejects duplicate struct fields! Verify it!
    assert!(index_lock.is_file(), "duplicate JSON key `locks` must be rejected");

    // 3. Duplicate JSON key `lockName` inside record
    let dup_field = format!(
        r#"{{"locks":[{{"lockName":"HEAD.lock","lockName":"index.lock","mirrorPath":{},"killedAtMs":1,"identity":{}}}]}}"#,
        serde_json::to_string(&mirror_norm).unwrap(),
        serde_json::to_string(&id_index).unwrap()
    );
    fs::write(&rec_path, &dup_field).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    eprintln!("[Q4] duplicate field `lockName`: lock_still_exists={}", index_lock.is_file());
    assert!(index_lock.is_file(), "duplicate field `lockName` must be rejected");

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
    eprintln!("[Q4] hardlinked record: rec_exists={}, other_exists={}", rec_path.exists(), other_file.is_file());
    assert!(other_file.is_file(), "sibling of hardlinked record must survive");
    assert!(index_lock.is_file());
    let _ = fs::remove_file(&other_file);

    // 8. Record file held open by another handle (Windows: share_mode(0) blocks read, FILE_SHARE_READ allows read but blocks delete)
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        fs::write(&rec_path, &valid_json).unwrap();
        let _excl = OpenOptions::new().read(true).share_mode(0).open(&rec_path).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        eprintln!("[Q4] record open share_mode(0): lock_exists={}", index_lock.is_file());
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

/// Q5: Scan all product files for git invocations; test `active_git_on` with path variants;
/// test real member worktree git operations (`add`, `commit`, `checkout`, `stash`, `reset`, `gc`, `worktree`).
#[tokio::test(flavor = "multi_thread")]
async fn acc_q5_wiring_and_member_worktree_lock_audit() {
    // Part A: Scan crates/kernel/src for any direct git invocation outside worktree.rs
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root.clone()];
    let mut hits = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                if !rel.ends_with("/tests") {
                    stack.push(path);
                }
                continue;
            }
            if !rel.ends_with(".rs") || rel.ends_with("tests.rs") {
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            let end = text.match_indices("#[cfg(test)]").find(|(at, mark)| {
                let next = text[at + mark.len()..].trim_start();
                next.starts_with("mod tests {") || next.starts_with("pub(crate) mod tests {")
            });
            let product = end.map_or(text.as_str(), |(at, _)| &text[..at]);
            for (idx, line) in product.lines().enumerate() {
                let t = line.trim();
                if t.starts_with("//") {
                    continue;
                }
                if t.contains("process::git::spec")
                    || t.contains("git::spec(")
                    || t.contains("\"-C\"")
                    || t.contains("--git-dir")
                    || t.contains("--work-tree")
                {
                    hits.push(format!("{rel}:{}: {t}", idx + 1));
                }
            }
        }
    }
    eprintln!("[Q5] All process::git::spec / -C / --git-dir / --work-tree sites in product code:\n{}", hits.join("\n"));

    // Part B: Test `active_git_on` with different path spellings + member worktree real git ops
    let mut w = world("acc-q5").await;
    let user = util::test_dir("acc-q5-user");
    put(&user, "a.txt", b"v1\n");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");

    // Start a hanging git with cwd = mirror/.git (different spelling, subdir)
    let git_sub = mirror.join(".git");
    let bg = tokio::spawn({
        let d = git_sub.clone();
        async move {
            worktree::git_limited(&d, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_secs(10)).await
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while worktree::active_git_on(&mirror) == 0 {
        assert!(std::time::Instant::now() < deadline, "active_git_on did not see git in mirror/.git");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Check uppercase / dotdot spelling of `mirror`
    let upper_mirror = PathBuf::from(mirror.to_string_lossy().to_uppercase());
    let dotdot_mirror = base.join("mirror").join("..").join("mirror");
    eprintln!(
        "[Q5] active_git_on(mirror)={}, active_git_on(UPPER)={}, active_git_on(dotdot)={}",
        worktree::active_git_on(&mirror),
        worktree::active_git_on(&upper_mirror),
        worktree::active_git_on(&dotdot_mirror)
    );
    assert!(worktree::active_git_on(&upper_mirror) >= 1, "case variant must match via realpath");
    assert!(worktree::active_git_on(&dotdot_mirror) >= 1, "dotdot variant must match via realpath");
    bg.abort();
    let _ = bg.await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while worktree::active_git_on(&mirror) > 0 {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Part C: Real member worktree git ops while `<mirror>/.git/index.lock` is pre-occupied!
    // If ANY member worktree command tries to take `<mirror>/.git/index.lock`, it will FAIL with "index.lock: File exists"!
    let wt_dir = w.data.join("worktrees").join("acc-q5").join("wt1");
    fs::create_dir_all(wt_dir.parent().unwrap()).unwrap();
    let main_index_lock = mirror.join(".git").join("index.lock");
    fs::write(&main_index_lock, b"sentinel").unwrap();

    let r_add_wt = worktree::git(&mirror, &["worktree", "add", "-b", "agentoffice/q5wt", wt_dir.to_str().unwrap(), "HEAD"]).await;
    eprintln!("[Q5] worktree add with main index.lock present: ok={} stderr={:?}", r_add_wt.ok, r_add_wt.stderr);

    put(&wt_dir, "b.txt", b"wt-change\n");
    let r_add = worktree::git(&wt_dir, &["add", "b.txt"]).await;
    let r_commit = worktree::git(&wt_dir, &["commit", "-q", "-m", "wt commit"]).await;
    put(&wt_dir, "b.txt", b"wt-dirty\n");
    let r_stash = worktree::git(&wt_dir, &["stash", "push", "-m", "s1"]).await;
    let r_checkout = worktree::git(&wt_dir, &["checkout", "-b", "agentoffice/q5wt2"]).await;
    let r_reset = worktree::git(&wt_dir, &["reset", "--hard", "HEAD"]).await;
    let r_gc = worktree::git(&wt_dir, &["gc", "--quiet"]).await;
    let r_rm_wt = worktree::git(&mirror, &["worktree", "remove", "--force", wt_dir.to_str().unwrap()]).await;

    eprintln!(
        "[Q5] member worktree ops with main index.lock present: add={}, commit={}, stash={}, checkout={}, reset={}, gc={}, worktree_remove={}",
        r_add.ok, r_commit.ok, r_stash.ok, r_checkout.ok, r_reset.ok, r_gc.ok, r_rm_wt.ok
    );
    assert!(r_add_wt.ok && r_add.ok && r_commit.ok && r_stash.ok && r_checkout.ok && r_reset.ok && r_gc.ok && r_rm_wt.ok);
    assert_eq!(fs::read(&main_index_lock).unwrap(), b"sentinel");
    let _ = fs::remove_file(&main_index_lock);
}

/// Q7: Real concurrent interleaving of two git commands on the same mirror.
#[tokio::test(flavor = "multi_thread")]
async fn acc_q7_concurrent_interleaving_real_git() {
    let mut w = world("acc-q7").await;
    let user = util::test_dir("acc-q7-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // Arm hanging clean filter so `git add` creates index.lock and holds it until killed.
    let attrs = mirror.join(".git").join("info").join("attributes");
    fs::create_dir_all(attrs.parent().unwrap()).unwrap();
    fs::write(&attrs, "hang.txt filter=afslow\n").unwrap();
    run_git_ok(&mirror, &["config", "--local", "filter.afslow.clean", "node -e \"setInterval(()=>{},1000)\""]).await;
    put(&mirror, "hang.txt", b"trigger");

    // Ordering 1: Git A (long-running `git add`, holding index.lock) starts first.
    // Git B (short-timeout `git status`) starts while A is running, times out while A is STILL alive.
    // Git B MUST NOT record A's live index.lock!
    let m_a = mirror.clone();
    let handle_a =
        tokio::spawn(async move { worktree::git_limited(&m_a, &["add", "--all", "--force", "--", "."], Duration::from_secs(10)).await });
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while !index_lock.exists() {
        assert!(std::time::Instant::now() < deadline, "Git A never created index.lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Start Git B with a short timeout while Git A is STILL running and holding index.lock!
    let out_b =
        worktree::git_limited(&mirror, &["-c", "alias.hang2=!node -e \"setInterval(()=>{},1000)\"", "hang2"], Duration::from_millis(600))
            .await;
    assert_eq!(out_b.ended, Ended::TimedOut, "Git B should time out: {out_b:?}");
    assert!(
        !base.join(LOCK_RECORD_FILE).exists(),
        "Q7: Git B timed out while Git A is still running — must NOT record A's live index.lock!"
    );

    // Clean up Git A
    let _ = crate::process::Registry::global().stop_in(&mirror, Duration::from_secs(5)).await;
    let out_a = handle_a.await.unwrap();
    eprintln!(
        "[Q7] Ordering 1: Git B ended={:?}, Git A ended={:?}, record_after_A={}",
        out_b.ended,
        out_a.ended,
        base.join(LOCK_RECORD_FILE).exists()
    );
    let _ = fs::remove_file(&attrs);
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(base.join(LOCK_RECORD_FILE));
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
    eprintln!("[Q8-1 dotdot outside .git] input={dotdot_err}\n  result={res_dotdot:?}");
    let _ = fs::remove_file(&outside_in_mirror);

    // Case 2: Named path is a DIRECTORY (e.g. `<mirror>/.git/dir.lock`)
    let dir_lock = git_dir.join("dir.lock");
    fs::create_dir(&dir_lock).unwrap();
    let dir_err = format!("fatal: Unable to create '{}': File exists.", dir_lock.display());
    let res_dir = killed_locks::explain_lock_error(&mirror, &dir_err);
    eprintln!("[Q8-2 directory named dir.lock] input={dir_err}\n  result={res_dir:?}");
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
        eprintln!("[Q8-3a symlink lock pointing to user file] input={sym_err}\n  result={res_sym:?}");
        let _ = fs::remove_file(&sym_lock);
    } else {
        eprintln!("[Q8-3a] symlink_file privilege unavailable, testing directory junction instead");
    }
    // Also test a directory junction inside `.git/sub` pointing to `user`!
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
    let junc_err = format!("fatal: Unable to create '{}': File exists.", sub_junc.join("secret.lock").display());
    let res_junc = killed_locks::explain_lock_error(&mirror, &junc_err);
    eprintln!("[Q8-3b junction subdir inside .git] input={junc_err}\n  result={res_junc:?}");
    let _ = fs::remove_dir(&sub_junc);

    // Case 4: Stderr names TWO locks (first missing, second existing; and both existing)
    let real_lock = git_dir.join("index.lock");
    fs::write(&real_lock, b"x").unwrap();
    let missing_lock = git_dir.join("HEAD.lock");
    let two_first_missing = format!(
        "fatal: Unable to create '{}': File exists.\nfatal: Unable to create '{}': File exists.",
        missing_lock.display(),
        real_lock.display()
    );
    let res_two_a = killed_locks::explain_lock_error(&mirror, &two_first_missing);
    eprintln!("[Q8-4a two locks, first missing] result={res_two_a:?}");

    fs::write(&missing_lock, b"y").unwrap();
    let two_both_exist = format!(
        "fatal: Unable to create '{}': File exists.\nfatal: Unable to create '{}': File exists.",
        missing_lock.display(),
        real_lock.display()
    );
    let res_two_b = killed_locks::explain_lock_error(&mirror, &two_both_exist);
    eprintln!("[Q8-4b two locks, both exist] result={res_two_b:?}");

    // Case 5: User project `yarn.lock`
    let yarn_in_mirror = put(&mirror, "yarn.lock", b"yarn");
    let yarn_err_1 = "error: open(\"yarn.lock\"): Permission denied";
    let yarn_err_2 = format!("fatal: Unable to create '{}': File exists.", yarn_in_mirror.display());
    eprintln!("[Q8-5a yarn.lock open] result={:?}", killed_locks::explain_lock_error(&mirror, yarn_err_1));
    eprintln!("[Q8-5b yarn.lock Unable to create] result={:?}", killed_locks::explain_lock_error(&mirror, &yarn_err_2));

    // Case 6: Print exact user-facing messages for the 3 manual-handling scenarios (report section 9)
    let packed_lock = git_dir.join("packed-refs.lock");
    fs::write(&packed_lock, b"shared").unwrap();
    let msg_shared =
        killed_locks::explain_lock_error(&mirror, &format!("fatal: Unable to create '{}': File exists.", packed_lock.display()));
    let msg_index = killed_locks::explain_lock_error(&mirror, &format!("fatal: Unable to create '{}': File exists.", real_lock.display()));
    eprintln!("[Q8-manual-1 shared lock] {msg_shared:?}");
    eprintln!("[Q8-manual-2/3 index.lock (no file_id / unconfirmed tree)] {msg_index:?}");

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
    killed_locks::record_orphan_after_kill(&mirror, true, &pre2);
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

/// D: `exec_git` parity check for non-internal-copy user Git repository:
/// env, args, stdin feeding (`git_fed` with `Some(sink)` and `None` sink), `ok` calculation when
/// stdin fails vs succeeds, timeout.
#[tokio::test(flavor = "multi_thread")]
async fn acc_d_exec_git_non_mirror_parity() {
    let dir = util::test_dir("acc-d-user-repo");
    run_git_ok(&dir, &["init", "-q", "-b", "main"]).await;
    run_git_ok(&dir, &["config", "--local", "user.name", "T"]).await;
    run_git_ok(&dir, &["config", "--local", "user.email", "t@example.invalid"]).await;
    put(&dir, "f.txt", b"hello\n");
    run_git_ok(&dir, &["add", "f.txt"]).await;
    run_git_ok(&dir, &["commit", "-q", "-m", "init"]).await;

    // 1. git_fed with None sink (captured stdout)
    let out1 = worktree::git_fed(&dir, &["hash-object", "--stdin"], Duration::from_secs(10), &[], b"hello\n", None).await;
    assert!(out1.ok, "{out1:?}");
    assert_eq!(out1.stdout.trim(), "ce013625030ba8dba906f756967f9e9ca394464a");

    // 2. git_fed with Some(sink) (streamed bytes)
    let collected = Arc::new(Mutex::new(Vec::<u8>::new()));
    let c2 = collected.clone();
    let out2 = worktree::git_fed(
        &dir,
        &["hash-object", "--stdin"],
        Duration::from_secs(10),
        &[],
        b"hello\n",
        Some(Arc::new(move |b: &[u8]| c2.lock().unwrap().extend_from_slice(b))),
    )
    .await;
    assert!(out2.ok, "{out2:?}");
    assert_eq!(String::from_utf8_lossy(&collected.lock().unwrap()).trim(), "ce013625030ba8dba906f756967f9e9ca394464a");

    // 3. git_with_env passes custom env vars while stripping LOCAL_VARS
    let out3 =
        worktree::git_with_env(&dir, &["rev-parse", "--is-inside-work-tree"], Duration::from_secs(10), &[("GIT_DIR", "/bogus")]).await;
    assert!(out3.ok && out3.stdout.trim() == "true", "{out3:?}");
}
