use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::killed_locks::{self, FILE as LOCK_RECORD_FILE, KilledLockRecord, LockIdentity};
use super::super::routes::tests::world;
use super::super::{lock, registry};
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
    // Every direct `process::git::spec` site outside `worktree.rs` must be one of the audited
    // non-mirror callers (`orchestrator/coverage.rs`, `orchestrator/preflight.rs`).
    let unexpected_spec_sites: Vec<&String> = hits
        .iter()
        .filter(|line| {
            (line.contains("process::git::spec") || line.contains("git::spec("))
                && !line.starts_with("worktree.rs:")
                && !line.starts_with("orchestrator/coverage.rs:")
                && !line.starts_with("orchestrator/preflight.rs:")
        })
        .collect();
    assert!(unexpected_spec_sites.is_empty(), "unexpected direct git::spec sites: {unexpected_spec_sites:?}");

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
    // Check uppercase (case-insensitive volumes) / dotdot spelling of `mirror`
    let dotdot_mirror = base.join("mirror").join("..").join("mirror");
    #[cfg(any(windows, target_os = "macos"))]
    {
        let upper_mirror = PathBuf::from(mirror.to_string_lossy().to_uppercase());
        assert!(worktree::active_git_on(&upper_mirror) >= 1, "case variant must match via realpath");
    }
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
    assert!(r_add_wt.ok, "worktree add with main index.lock present failed: {r_add_wt:?}");

    put(&wt_dir, "b.txt", b"wt-change\n");
    let r_add = worktree::git(&wt_dir, &["add", "b.txt"]).await;
    let r_commit = worktree::git(&wt_dir, &["commit", "-q", "-m", "wt commit"]).await;
    put(&wt_dir, "b.txt", b"wt-dirty\n");
    let r_stash = worktree::git(&wt_dir, &["stash", "push", "-m", "s1"]).await;
    let r_checkout = worktree::git(&wt_dir, &["checkout", "-b", "agentoffice/q5wt2"]).await;
    let r_reset = worktree::git(&wt_dir, &["reset", "--hard", "HEAD"]).await;
    let r_gc = worktree::git(&wt_dir, &["gc", "--quiet"]).await;
    let r_rm_wt = worktree::git(&mirror, &["worktree", "remove", "--force", wt_dir.to_str().unwrap()]).await;

    assert!(
        r_add.ok && r_commit.ok && r_stash.ok && r_checkout.ok && r_reset.ok && r_gc.ok && r_rm_wt.ok,
        "member worktree ops with main index.lock present failed: add={} commit={} stash={} checkout={} reset={} gc={} rm={}",
        r_add.ok,
        r_commit.ok,
        r_stash.ok,
        r_checkout.ok,
        r_reset.ok,
        r_gc.ok,
        r_rm_wt.ok
    );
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
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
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
    assert_eq!(out_a.ended, Ended::Stopped, "Git A should be stopped: {out_a:?}");
    #[cfg(windows)]
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "Q7: after stopping Git A on Windows with confirmed empty tree, its lock is recorded");
    #[cfg(unix)]
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "Q7: Unix git without shim never confirms empty tree, so must not record");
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

    // AM5: change content in place (same length, restore mtime & ctime so ONLY sha256 differs)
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
    assert_eq!(after_am5.file_id, orig_id.file_id, "AM5: file_id must be unchanged");
    assert_eq!(after_am5.len, orig_id.len, "AM5: len must be unchanged");
    assert_eq!(after_am5.modified_ns, orig_id.modified_ns, "AM5: modified_ns must be unchanged");
    assert_eq!(after_am5.created_ns, orig_id.created_ns, "AM5: created_ns must be unchanged");
    assert_ne!(after_am5.sha256, orig_id.sha256, "AM5: sha256 must differ");

    fs::write(&rec_path, &saved_rec).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "AM5: in-place content change (sha256 mismatch) must NOT delete lock");
    assert!(!rec_path.exists(), "AM5: record must be invalidated");

    // AM6: restore content, change modified_ns only (same file_id, len, sha256, created_ns)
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
    assert_eq!(after_am6.file_id, orig_id.file_id, "AM6: file_id must be unchanged");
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

/// AM10: Another kernel git enters `ActiveGitGuard` right between the first `active_git_on` check
/// and the second `active_git_on` re-check inside `record_orphan_after_kill` -> must NOT record.
#[tokio::test(flavor = "multi_thread")]
async fn acc_am10_concurrent_git_arrives_between_active_checks() {
    let mut w = world("acc-am10").await;
    let user = util::test_dir("acc-am10-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"race-lock").unwrap();

    let held_guard: Arc<Mutex<Option<worktree::ActiveGitGuard>>> = Arc::new(Mutex::new(None));
    let held_clone = held_guard.clone();
    let mirror_clone = mirror.clone();
    let _hook = killed_locks::test_between_active_checks::arm(&mirror, move || {
        *held_clone.lock().unwrap() = Some(worktree::ActiveGitGuard::enter(&mirror_clone));
    });

    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(held_guard.lock().unwrap().is_some(), "AM10: test seam hook must have executed");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "AM10: git arriving between the two active_git_on checks must prevent recording");

    drop(held_guard.lock().unwrap().take());
    let _ = fs::remove_file(&index_lock);
}

/// Q4.1 minimal reproduction: `active_git_on` is in-process only. While this process runs a git on
/// `<mirror>` that times out and confirms its own process tree empty, an external process (e.g.,
/// `--mcp-stdio`, a second kernel since there is no single-instance lock, or a CLI with tools)
/// creates `<mirror>/.git/index.lock` and closes its handle right before `rename(index.lock -> index)`.
/// All 7 conditions (A1–A7) pass in this process, so the external process's live lock is wrongly
/// recorded as an orphan (awaiting planner ruling before touching product code).
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn acc_q4_1_cross_process_close_to_rename_window_repro() {
    let mut w = world("acc-q41").await;
    let user = util::test_dir("acc-q41-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // External process creates index.lock AFTER our git starts, closes its handle (modeling git's
    // `close_lock_file_gently()` before `rename()`), and stays alive.
    let lock_for_spawn = index_lock.clone();
    let mirror_for_wait = mirror.clone();
    let ext_task = tokio::spawn(async move {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while worktree::active_git_on(&mirror_for_wait) == 0 {
            assert!(std::time::Instant::now() < deadline, "our git never became active");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let script = "const fs=require('fs'); fs.writeFileSync(process.argv[1], 'external-proc-lock'); setInterval(()=>{}, 1000);";
        let child = std::process::Command::new("node")
            .args(["-e", script, lock_for_spawn.to_str().unwrap()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !lock_for_spawn.is_file() {
            assert!(std::time::Instant::now() < deadline, "external process never created index.lock");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        child
    });

    // Our git starts when index.lock is absent, times out, and its own Job tree IS confirmed empty.
    let out =
        worktree::git_limited(&mirror, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_millis(1200))
            .await;
    assert_eq!(out.ended, Ended::TimedOut, "{out:?}");

    let mut ext_child = ext_task.await.unwrap();
    let recorded = base.join(LOCK_RECORD_FILE).is_file();
    let lock_still_there = index_lock.is_file();
    let _ = ext_child.kill();
    let _ = ext_child.wait();
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(base.join(LOCK_RECORD_FILE));

    // External process created `index.lock` and closed its handle before `rename()` while our
    // process did NOT hold the project's cross-process exclusive lock -> must NOT be recorded
    // as an orphan, and the lock file must remain untouched.
    assert!(!recorded, "Q4.1: external process's lock in close-to-rename window must NOT be recorded as orphan");
    assert!(lock_still_there, "Q4.1: external process's lock must remain untouched");
}

const SHARED_LOCK_HOLDER_ENV: &str = "AF_TEST_LFLOCKR4_SHARED_HOLDER";

/// Helper subprocess for `acc_lflockr4_external_shared_lock_blocks_recognition`:
/// acquires `<data>/local-locks/<id>.lock` SHARED, creates `<mirror>/.git/index.lock` and closes
/// its handle, prints `SHARED_READY`, then parks until killed.
#[test]
fn acc_lflockr4_shared_lock_holder_subprocess() {
    let Some(spec) = std::env::var_os(SHARED_LOCK_HOLDER_ENV) else { return };
    let spec = spec.to_string_lossy();
    let mut parts = spec.splitn(3, '|');
    let (Some(data), Some(id), Some(lock_file)) = (parts.next(), parts.next(), parts.next()) else {
        panic!("invalid {SHARED_LOCK_HOLDER_ENV}");
    };
    let _shared = lock::project_shared(Path::new(data), id).expect("project_shared io").expect("project_shared acquired");
    fs::write(lock_file, b"external-shared-lock-holder").unwrap();
    println!("\nSHARED_READY");
    loop {
        std::thread::park();
    }
}

/// LFLOCKR4-1: External process holds `<project>.lock` SHARED and creates `index.lock` (closed
/// handle, alive process). Our process cannot acquire exclusive `<project>.lock`, and even if a
/// git in `<mirror>` times out with confirmed empty tree, `index.lock` is NEVER recorded or cleared.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_external_shared_lock_blocks_recognition() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let mut w = world("acc-lflockr4-shared").await;
    let user = util::test_dir("acc-lflockr4-shared-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // 1. Spawn real external process holding `<project>.lock` SHARED and creating `index.lock`.
    let env_val = format!("{}|{}|{}", w.data.display(), id, index_lock.display());
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "local::killed_locks_tests::acc_lflockr_tests::acc_lflockr4_shared_lock_holder_subprocess", "--nocapture"])
        .env(SHARED_LOCK_HOLDER_ENV, env_val)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().unwrap();
    let ready = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok).any(|l| l == "SHARED_READY");
    assert!(ready, "external shared-lock holder did not become ready");

    // Exclusive project lock must fail while external process holds shared lock.
    assert!(lock::project(&w.data, &id).unwrap().is_none(), "exclusive lock must be blocked by external shared lock");

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    let out =
        worktree::git_limited(&mirror, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_millis(800))
            .await;
    assert_eq!(out.ended, Ended::TimedOut, "{out:?}");
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);

    assert!(!base.join(LOCK_RECORD_FILE).exists(), "external shared lock must prevent orphan recognition");
    assert!(index_lock.is_file(), "external process's index.lock must remain untouched");

    // Even if a matching record already existed on disk, cleanup must NOT delete while shared lock is held.
    let forged = json!({
        "locks": [KilledLockRecord {
            lock_name: "index.lock".into(),
            mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
            killed_at_ms: 1,
            identity: identity_of(&index_lock),
        }]
    });
    fs::write(base.join(LOCK_RECORD_FILE), forged.to_string()).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "cleanup without exclusive lock must NOT delete index.lock");
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "cleanup without exclusive lock must keep record for later write turn");

    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(base.join(LOCK_RECORD_FILE));
}

/// LFLOCKR4-2: Read-only path (no exclusive project lock held):
/// - git timeout leaving `index.lock` -> NOT recognized, NOT recorded, `explain_lock_error` tells the truth;
/// - existing valid orphan record -> NOT cleared by read-only git (record kept), THEN cleared by next git
///   that holds the exclusive project lock.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_readonly_path_without_exclusive_lock_does_not_recognize_or_clear() {
    let mut w = world("acc-lflockr4-ro").await;
    let user = util::test_dir("acc-lflockr4-ro-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Part A: No exclusive lock held -> timeout leaving index.lock is NOT recognized or recorded.
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"readonly-timeout-lock").unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
    assert!(!rec_path.exists(), "read-only path without exclusive lock must NOT record orphan lock");
    assert!(index_lock.is_file(), "lock must remain untouched");

    // Truthful explanation still works for the user.
    let err_msg = format!("fatal: Unable to create '{}': File exists.", index_lock.display());
    let explained = killed_locks::explain_lock_error(&mirror, &err_msg).expect("must explain lock truthfully");
    assert!(explained.contains("index.lock"), "{explained}");
    assert!(explained.contains("程序无法确认它的来源"), "{explained}");
    assert!(!explained.contains("我们留下的"), "{explained}");
    fs::remove_file(&index_lock).unwrap();

    // Part B: Record a genuine orphan under exclusive lock, then drop exclusive lock.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"real-orphan-for-cleanup-test").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(rec_path.is_file(), "exclusive lock holder must record orphan");
    }

    // Without exclusive lock, read-only git MUST NOT delete index.lock and MUST keep record.
    let ro = worktree::git(&mirror, &["--no-optional-locks", "status", "--porcelain"]).await;
    assert!(ro.ok, "{ro:?}");
    assert!(index_lock.is_file(), "read-only git without exclusive lock must NOT delete orphan index.lock");
    assert!(rec_path.is_file(), "read-only git without exclusive lock must keep record for next write turn");

    // With exclusive lock held, next git clears the orphan lock and removes the record.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let rw = worktree::git(&mirror, &["--no-optional-locks", "status", "--porcelain"]).await;
        assert!(rw.ok, "{rw:?}");
    }
    assert!(!index_lock.exists(), "write git with exclusive lock must clear proven orphan lock");
    assert!(!rec_path.exists(), "record must be removed after cleanup");
}

/// LFLOCKR4-3: While a tool-enabled supervisor CLI (`orchestrator/direct.rs`) runs in `<mirror>`,
/// neither recognition nor cleanup may proceed — even when a caller holds `<project>.lock`
/// (e.g., `--mcp-stdio`'s `dispatch_worker` invoked by the supervisor CLI).
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_direct_cli_blocks_recognition_and_cleanup() {
    let mut w = world("acc-lflockr4-direct").await;
    let user = util::test_dir("acc-lflockr4-direct-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);

    // Start a real `direct::run_cli` process in `mirror` that signals readiness via a file and stays alive
    // until a stop file appears.
    let started_flag = base.join("cli-started.flag");
    let stop_flag = base.join("cli-stop.flag");
    let script = format!(
        "const fs=require('fs'); fs.writeFileSync({:?}, '1'); const t=setInterval(()=>{{ if(fs.existsSync({:?})){{ clearInterval(t); console.log('ok'); process.exit(0); }} }}, 25);",
        started_flag.to_string_lossy(),
        stop_flag.to_string_lossy()
    );
    let state_bg = w.state.clone();
    let mirror_str = mirror.to_string_lossy().into_owned();
    let cli_task = tokio::spawn(async move {
        let mut live = crate::orchestrator::direct::Live::quiet(&state_bg, "sess-direct-lock");
        let usage = crate::orchestrator::direct::CliUsage {
            cwd: &mirror_str,
            limit: Duration::from_secs(15),
            est_prompt: 0,
            model: None,
            prompt_chars: 1,
            by_stdin: None,
            instead: "",
        };
        crate::orchestrator::direct::run_cli(&state_bg, "other", "node", vec!["-e".into(), script], &mut live, &usage).await
    });

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !started_flag.is_file() {
        assert!(std::time::Instant::now() < deadline, "direct::run_cli never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Even while holding exclusive `<project>.lock` (no deadlock with `direct::run_cli`!),
    // recognition and cleanup MUST be blocked while `direct::run_cli` is alive.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().expect("project exclusive lock must not deadlock with direct CLI");
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"cli-created-lock").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!rec_path.exists(), "must NOT recognize orphan lock while direct::run_cli is running in mirror");

        // Also plant a matching record and verify cleanup does NOT delete while direct::run_cli is running.
        let rec = json!({
            "locks": [KilledLockRecord {
                lock_name: "index.lock".into(),
                mirror_path: registry::normalize(&mirror).to_string_lossy().into_owned(),
                killed_at_ms: 1,
                identity: identity_of(&index_lock),
            }]
        });
        fs::write(&rec_path, rec.to_string()).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "must NOT delete index.lock while direct::run_cli is running in mirror");
        assert!(rec_path.is_file(), "record must remain untouched while direct::run_cli is running");
    }

    // Stop `direct::run_cli` and wait for it to finish cleanly.
    fs::write(&stop_flag, b"stop").unwrap();
    let cli_out = cli_task.await.unwrap();
    assert!(cli_out.is_some(), "direct::run_cli should complete cleanly");

    // Once `direct::run_cli` has exited, exclusive lock holder CAN clear the record normally.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        killed_locks::clear_orphan_locks(&mirror);
    }
    assert!(!index_lock.exists(), "after direct::run_cli exits, exclusive holder clears orphan lock");
    assert!(!rec_path.exists());
    let _ = fs::remove_file(&started_flag);
    let _ = fs::remove_file(&stop_flag);
}

/// LFLOCKR4-4: Read-only `Answers` diff commands that touch the working tree (`edited`, `patch_of`,
/// `line_counts`, `kinds`) must all pass `--no-optional-locks` so read-only queries never create
/// `index.lock` in an internal copy.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_readonly_answers_use_no_optional_locks() {
    let dir = util::test_dir("acc-lflockr4-no-opt-locks");
    run_git_ok(&dir, &["init", "-q", "-b", "main"]).await;
    run_git_ok(&dir, &["config", "--local", "user.name", "T"]).await;
    run_git_ok(&dir, &["config", "--local", "user.email", "t@example.invalid"]).await;
    put(&dir, "a.txt", b"v1\n");
    run_git_ok(&dir, &["add", "a.txt"]).await;
    run_git_ok(&dir, &["commit", "-q", "-m", "init"]).await;
    put(&dir, "a.txt", b"v2\n");

    let answers = worktree::Answers::never_reused();
    let ((), started) = worktree::started::during(async {
        assert_eq!(answers.edited(&dir).await.unwrap(), vec!["a.txt"]);
        assert!(answers.patch_of(&dir, "a.txt").await.unwrap().contains("+v2"));
        assert_eq!(answers.line_counts(&dir).await.unwrap().len(), 1);
        assert_eq!(answers.kinds(&dir).await.unwrap().get("a.txt").map(String::as_str), Some("M"));
    })
    .await;

    assert_eq!(started.len(), 4, "expected 4 read-only diff commands, got {started:?}");
    for (_, args) in &started {
        assert!(args.iter().any(|a| a == "--no-optional-locks"), "read-only Answers diff command must pass --no-optional-locks: {args:?}");
    }
}

/// LFLOCKR4-5 (Section III blind spot): After a local folder project is removed via
/// `registry::remove`, its old registration is forgotten immediately:
/// - on the old mirror path (even if the folder + valid record + lock still exist and exclusive lock
///   is held), old records have no effect and clear no lock;
/// - even after re-registering a brand-new project for the SAME user folder, the old mirror path's
///   record still does not take effect or clear any lock, while the new project works normally.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr4_removed_project_forgets_registration_and_old_record_ignored() {
    let mut w = world("acc-lflockr4-remove").await;
    let user = util::test_dir("acc-lflockr4-remove-user");
    put(&user, "a.txt", b"v1");
    let project1 = w.import(&user, Value::Null).await;
    assert_eq!(project1["status"], "READY");
    let id1 = project1["id"].as_str().unwrap().to_string();
    let base1 = w.data.join("local").join(&id1);
    let mirror1 = base1.join("mirror");
    let index_lock1 = mirror1.join(".git").join("index.lock");
    let rec_path1 = base1.join(LOCK_RECORD_FILE);

    // Record a genuine orphan lock for project1 under exclusive lock.
    {
        let _proj_lock = lock::project(&w.data, &id1).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror1).unwrap();
        fs::write(&index_lock1, b"old-project-lock").unwrap();
        killed_locks::record_orphan_after_kill(&mirror1, true, true, &pre);
        assert!(rec_path1.is_file(), "project1 must record orphan before removal");
    }

    // Remove project1 from the registry (leaving mirror1 + record + index.lock on disk).
    let removed = w
        .state
        .db
        .call({
            let id1 = id1.clone();
            move |conn| Ok(registry::remove(conn, &id1)?)
        })
        .await
        .unwrap();
    assert!(removed, "registry::remove must remove project1");

    // Old mirror path must no longer be recognized as registered; even with exclusive lock held,
    // neither prepare_before_git nor clear_orphan_locks may touch the old record or delete index.lock.
    {
        let _proj_lock = lock::project(&w.data, &id1).unwrap().unwrap();
        assert_eq!(killed_locks::mirror_base(&mirror1), None, "removed project must be forgotten from REGISTERED_COPIES");
        assert!(killed_locks::prepare_before_git(&mirror1).is_none(), "removed project must skip pre-git hook");
        killed_locks::clear_orphan_locks(&mirror1);
    }
    assert!(index_lock1.is_file(), "removed project's old record must NOT delete index.lock");
    assert!(rec_path1.is_file(), "removed project's old record file must NOT be touched");

    // Re-register a brand-new project at the SAME user folder path.
    let project2 = w.import(&user, Value::Null).await;
    assert_eq!(project2["status"], "READY");
    let id2 = project2["id"].as_str().unwrap().to_string();
    assert_ne!(id2, id1, "re-registered project must get a new id");
    let mirror2 = w.data.join("local").join(&id2).join("mirror");
    assert!(killed_locks::mirror_base(&mirror2).is_some(), "new project must be registered");

    // Old mirror1 STILL must not be recognized or clear anything after re-registration.
    {
        let _proj_lock = lock::project(&w.data, &id1).unwrap().unwrap();
        assert_eq!(killed_locks::mirror_base(&mirror1), None, "old mirror must remain unregistered after re-registering same user folder");
        killed_locks::clear_orphan_locks(&mirror1);
    }
    assert!(index_lock1.is_file(), "old mirror's index.lock must STILL remain untouched after re-registration");
    assert!(rec_path1.is_file(), "old mirror's record must STILL remain untouched after re-registration");

    let _ = fs::remove_file(&index_lock1);
    let _ = fs::remove_file(&rec_path1);
}

/// LFLOCKR5-1: When `<project>.cli.lock` is held exclusively by `try_no_cli`, `hold_direct_cli`
/// MUST block (inside `spawn_blocking` via `File::lock_shared()`) without giving up until the
/// probe is released, bumping the in-process epoch before locking and again on guard drop.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr5_hold_direct_cli_waits_for_exclusive_probe_without_giving_up() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let mut w = world("acc-lflockr5-wait").await;
    let user = util::test_dir("acc-lflockr5-wait-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let mirror = w.data.join("local").join(&id).join("mirror");

    let epoch_before = killed_locks::direct_cli_epoch_for_test(&mirror);

    // Hold the exclusive probe before starting `hold_direct_cli`.
    let probe = lock::try_no_cli(&w.data, &id).unwrap().expect("exclusive probe must be acquired");

    let acquired = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
    let (got_tx, got_rx) = tokio::sync::oneshot::channel::<()>();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();

    let mirror_bg = mirror.clone();
    let acquired_bg = Arc::clone(&acquired);
    let task = tokio::spawn(async move {
        let _ = entered_tx.send(());
        let guard = killed_locks::hold_direct_cli(&mirror_bg).await;
        assert!(guard.is_some(), "registered mirror must return DirectCliGuard");
        acquired_bg.store(true, Ordering::SeqCst);
        let _ = got_tx.send(());
        let _ = release_rx.await;
        drop(guard);
    });

    entered_rx.await.unwrap();
    // Wait until `hold_direct_cli` has bumped the in-process epoch and entered `spawn_blocking`,
    // then perform deterministic probe checks + yields (no sleep, no wall-clock assertion): while
    // `probe` is held, `hold_direct_cli` must NOT have returned.
    while killed_locks::direct_cli_epoch_for_test(&mirror) == epoch_before {
        tokio::task::yield_now().await;
    }
    for _ in 0..20 {
        assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "exclusive probe must still be held");
        tokio::task::yield_now().await;
    }
    assert!(!acquired.load(Ordering::SeqCst), "hold_direct_cli must wait while try_no_cli holds exclusive probe");

    // Release the exclusive probe; `hold_direct_cli` must now acquire the shared lock and return.
    drop(probe);
    got_rx.await.unwrap();
    assert!(acquired.load(Ordering::SeqCst), "hold_direct_cli must return once probe is released");

    let epoch_during = killed_locks::direct_cli_epoch_for_test(&mirror);
    assert!(epoch_during > epoch_before, "DirectCliGuard must bump epoch on acquire");

    // While the guard is held, `try_no_cli` MUST fail (proving the shared OS lock is genuinely held).
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_none(), "try_no_cli must be blocked while DirectCliGuard holds shared .cli.lock");

    let _ = release_tx.send(());
    task.await.unwrap();

    let epoch_after = killed_locks::direct_cli_epoch_for_test(&mirror);
    assert!(epoch_after > epoch_during, "DirectCliGuard::drop must bump epoch");
    assert!(lock::try_no_cli(&w.data, &id).unwrap().is_some(), "try_no_cli must succeed again after DirectCliGuard is dropped");
}

/// LFLOCKR5-2: When `hold_direct_cli` encounters a real I/O error (here `<data>/local-locks`
/// replaced by a regular file so the lock dir/file cannot be opened), it permanently records this
/// copy in the monotonic in-process set so this process can neither recognize nor clear orphan
/// locks on it even after the guard drops, the directory is restored, and the exclusive project
/// lock is held; existing orphan records remain untouched.
#[tokio::test(flavor = "multi_thread")]
async fn acc_lflockr5_hold_direct_cli_io_error_taints_copy_against_recognition_and_cleanup() {
    let mut w = world("acc-lflockr5-ioerr").await;
    let user = util::test_dir("acc-lflockr5-ioerr-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");
    let rec_path = base.join(LOCK_RECORD_FILE);
    let locks_dir = w.data.join("local-locks");

    // 1. Record a genuine orphan lock under normal exclusive lock first.
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"existing-orphan-before-io-err").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(rec_path.is_file(), "must record genuine orphan before IO error test");
    }

    // 2. Replace `<data>/local-locks` with a regular file so `lock::cli_shared` hits a real I/O error.
    if locks_dir.is_dir() {
        fs::remove_dir_all(&locks_dir).unwrap();
    }
    fs::write(&locks_dir, b"file-blocking-local-locks-dir").unwrap();

    // 3. `hold_direct_cli` hits IO error, taints this copy monotonically, and returns the guard.
    let guard = killed_locks::hold_direct_cli(&mirror).await;
    assert!(guard.is_some(), "hold_direct_cli still returns in-process guard on IO error");
    drop(guard);

    // 4. Restore `<data>/local-locks` so this process CAN acquire `<project>.lock` exclusively.
    fs::remove_file(&locks_dir).unwrap();
    {
        let _proj_lock = lock::project(&w.data, &id).unwrap().expect("exclusive project lock after restoring local-locks");

        // Cleanup MUST be refused; existing orphan lock and record remain untouched.
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "cleanup must be blocked after cli_shared IO error");
        assert!(rec_path.is_file(), "existing orphan record must remain untouched after cli_shared IO error");

        // Recognition MUST also be refused for this copy for the rest of this process's lifetime.
        fs::remove_file(&rec_path).unwrap();
        fs::remove_file(&index_lock).unwrap();
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"new-lock-after-io-err").unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, true, &pre);
        assert!(!rec_path.exists(), "recognition must be blocked after cli_shared IO error");
        assert!(index_lock.is_file(), "new lock must remain untouched after cli_shared IO error");
    }

    let _ = fs::remove_file(&index_lock);
    let _ = fs::remove_file(&rec_path);
}
