use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::killed_locks::{self, ALLOWED_ORPHAN_LOCKS, FILE as LOCK_RECORD_FILE, KilledLockRecord, LockIdentity, MAX_RECORD_BYTES};
use super::mirror::{Area, MirrorError, out};
use super::routes::tests::world;
use super::{jobs, registry, work};
use crate::util;
use crate::worktree::{self, test_git_limit};

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

fn snapshot(root: &Path) -> BTreeMap<String, (String, u64, Option<SystemTime>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let rel = format!("{prefix}/{}", entry.file_name().to_string_lossy());
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            if meta.is_dir() {
                stack.push((entry.path(), rel));
            } else if meta.is_file() {
                let hash = util::hex(&Sha256::digest(fs::read(entry.path()).unwrap()));
                out.insert(rel, (hash, meta.len(), meta.modified().ok()));
            }
        }
    }
    out
}

async fn run_git_ok(dir: &Path, args: &[&str]) {
    let out = worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {out:?}");
}

/// Configures a real git clean filter on `repo` so `git add` creates `.git/index.lock` and hangs
/// until killed by time limit or stop. Returns the original `.git/info/attributes` bytes (if any).
async fn arm_hanging_git_add(repo: &Path) -> Option<Vec<u8>> {
    let attrs_path = repo.join(".git").join("info").join("attributes");
    let orig_attrs = fs::read(&attrs_path).ok();
    fs::create_dir_all(attrs_path.parent().unwrap()).unwrap();
    fs::write(&attrs_path, "hang.txt filter=afslow\n").unwrap();
    run_git_ok(repo, &["config", "--local", "filter.afslow.clean", "node -e \"setInterval(()=>{},1000)\""]).await;
    orig_attrs
}

fn disarm_hanging_git_add(repo: &Path, orig_attrs: Option<&[u8]>) {
    let attrs_path = repo.join(".git").join("info").join("attributes");
    match orig_attrs {
        Some(bytes) => fs::write(&attrs_path, bytes).unwrap(),
        None => {
            let _ = fs::remove_file(&attrs_path);
        }
    }
}

fn identity_of(path: &Path) -> LockIdentity {
    let file = fs::File::open(path).unwrap();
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

#[cfg(windows)]
fn make_file_symlink(link: &Path, target: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, link).is_ok()
}

#[cfg(not(windows))]
fn make_file_symlink(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn make_dir_link(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J", link.file_name().unwrap().to_str().unwrap(), target.to_str().unwrap()])
        .current_dir(link.parent().unwrap())
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(not(windows))]
fn make_dir_link(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

async fn restart_world(data: &Path) -> (crate::server::Shared, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    let hub = std::sync::Arc::new(crate::server::Hub::default());
    let events = hub.tap_for_test();
    let state: crate::server::Shared = std::sync::Arc::new(crate::server::AppState {
        access: crate::access::Access::new(0, false),
        db: crate::db::Db::start(crate::db::open_database(data).unwrap().conn),
        secrets: std::sync::Arc::new(crate::secret::SecretBox::new(data.join("secret.key"))),
        pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
        hub,
        installs: crate::install::Installs::default(),
        home: data.to_path_buf(),
        data_dir: data.to_path_buf(),
        workspace: data.to_string_lossy().into_owned(),
        ui: None,
        cli_store: std::sync::RwLock::new(Vec::new()),
        first_installed_cli: "claude".into(),
        orchestrator: crate::orchestrator::Orchestrator::default(),
        quotas: crate::quota::Tracker::load(data),
        skills: crate::skills::Library::open(data),
        relays: crate::relays::Cache::default(),
        code_index: crate::code_index::Indexer::default(),
    });
    (state, events)
}

// 1a. Real git add killed by timeout -> leaves index.lock -> recognized -> next refresh clears it
// before running git -> refresh succeeds -> user folder untouched (hash/size/mtime identical).
#[tokio::test(flavor = "multi_thread")]
async fn t01a_real_git_timeout_leaves_lock_and_next_refresh_clears_it() {
    let mut w = world("lflockr-t01a").await;
    let user = util::test_dir("lflockr-t01a-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    assert_eq!(project["status"], "READY");
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    let orig_attrs = arm_hanging_git_add(&mirror).await;
    put(&user, "hang.txt", b"trigger hang");
    put(&mirror, "hang.txt", b"trigger hang");
    let user_before = snapshot(&user);

    {
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }

    assert!(index_lock.is_file(), "real git add timeout must leave .git/index.lock");
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "proven orphan lock must be recorded");
    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());

    let (status, _) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status, 202);
    let settled = w.until(&id, |p| p["progress"].is_null()).await.pop().unwrap();
    assert_eq!(settled["status"], "READY", "{settled}");
    assert!(settled["problem"].is_null(), "{settled}");
    assert!(!index_lock.exists(), "orphan index.lock must be cleared before next git");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "record must be removed after cleanup");
    assert_eq!(fs::read(mirror.join("hang.txt")).unwrap(), b"trigger hang");
    assert_eq!(snapshot(&user), user_before, "user folder must remain untouched");
}

// 1b. Real git add killed by Stopped -> leaves index.lock -> recognized -> cleared before next git.
#[tokio::test(flavor = "multi_thread")]
async fn t01b_real_git_stopped_leaves_lock_and_next_git_clears_it() {
    let mut w = world("lflockr-t01b").await;
    let user = util::test_dir("lflockr-t01b-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    let orig_attrs = arm_hanging_git_add(&mirror).await;
    put(&mirror, "hang.txt", b"trigger stop");
    let user_before = snapshot(&user);

    let mirror_bg = mirror.clone();
    let handle = tokio::spawn(async move { worktree::git(&mirror_bg, &["add", "--all", "--force", "--", "."]).await });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !index_lock.exists() {
        assert!(std::time::Instant::now() < deadline, "git add never created index.lock");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let left = crate::process::Registry::global().stop_in(&mirror, Duration::from_secs(5)).await;
    assert_eq!(left, 0, "stop_in must terminate running git");
    let ended = handle.await.unwrap();
    assert_eq!(ended.ended, worktree::Ended::Stopped, "{ended:?}");

    assert!(index_lock.is_file(), "stopped git add must leave .git/index.lock");
    assert!(base.join(LOCK_RECORD_FILE).is_file(), "stopped git orphan lock must be recorded");
    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());

    // Running any git on `mirror` through `worktree` clears the proven orphan first.
    let status = worktree::git(&mirror, &["status", "--porcelain"]).await;
    assert!(status.ok, "{status:?}");
    assert!(!index_lock.exists(), "orphan index.lock must be cleared before next git");
    assert!(!base.join(LOCK_RECORD_FILE).exists());
    assert_eq!(snapshot(&user), user_before);
}

// 1c. Record survives kernel restart and next refresh clears the orphan lock.
#[tokio::test(flavor = "multi_thread")]
async fn t01c_orphan_record_survives_restart_and_refresh_succeeds() {
    let mut w = world("lflockr-t01c").await;
    let user = util::test_dir("lflockr-t01c-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let data_dir = w.data.to_path_buf();
    let base = data_dir.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    let orig_attrs = arm_hanging_git_add(&mirror).await;
    put(&user, "hang.txt", b"after restart");
    put(&mirror, "hang.txt", b"after restart");
    let user_before = snapshot(&user);

    {
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    assert!(index_lock.is_file());
    assert!(base.join(LOCK_RECORD_FILE).is_file());
    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());

    w.state.db.close();
    jobs::forget(&id);

    let (state2, _events2) = restart_world(&data_dir).await;
    let row = state2
        .db
        .call({
            let id = id.clone();
            move |conn| Ok(registry::get(conn, &id)?)
        })
        .await
        .unwrap()
        .unwrap();
    let turn = jobs::begin(&id, "SCANNING").unwrap();
    let (turn, _) = turn.claim(&state2, &row, None).await.unwrap();
    jobs::run(&state2, row, turn, None, &super::scan::Native).await;
    let live = jobs::live(&id);
    assert!(live.problem.is_none(), "expected clean refresh after restart, got {:?}", live.problem);
    assert!(!index_lock.exists());
    assert!(!base.join(LOCK_RECORD_FILE).exists());
    assert_eq!(fs::read(mirror.join("hang.txt")).unwrap(), b"after restart");
    assert_eq!(snapshot(&user), user_before);
    state2.db.close();
}

// 2. Pre-existing index.lock (both unchanged and modified while our git runs) -> NOT recorded,
// NOT cleared; message to user names it directly and never advises deleting the project.
#[tokio::test(flavor = "multi_thread")]
async fn t02_preexisting_index_lock_original_and_modified_not_recorded_or_cleared() {
    let mut w = world("lflockr-t02").await;
    let user = util::test_dir("lflockr-t02-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // Case A: pre-existing index.lock untouched during killed git -> never recorded, never cleared.
    fs::write(&index_lock, b"foreign-v1").unwrap();
    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, &pre);
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "pre-existing index.lock must not be recorded");

    // Case B: pre-existing index.lock modified (identity changed) while our git ran -> STILL not recorded!
    fs::write(&index_lock, b"foreign-v2-modified-while-running").unwrap();
    killed_locks::record_orphan_after_kill(&mirror, true, &pre);
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "modified pre-existing index.lock must not be recorded");
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "pre-existing index.lock must never be deleted");

    // Refresh fails truthfully naming index.lock, without advising project deletion or claiming "we left it".
    put(&user, "a.txt", b"v2");
    let (status, _) = w.send("POST", &format!("/api/local-projects/{id}/refresh"), Value::Null).await;
    assert_eq!(status, 202);
    let settled = w.until(&id, |p| p["progress"].is_null()).await.pop().unwrap();
    let msg = settled["problem"]["message"].as_str().unwrap();
    assert!(index_lock.is_file(), "foreign index.lock must remain after refresh");
    assert!(msg.contains("index.lock"), "message must name index.lock: {msg}");
    assert!(msg.contains(&*mirror.join(".git").to_string_lossy()), "message must name .git folder: {msg}");
    assert!(!msg.contains("删除这个项目"), "must not advise deleting project: {msg}");
    assert!(!msg.contains("我们留下的"), "must not claim we left it: {msg}");
}

// 3. Shared locks (HEAD.lock, config.lock, packed-refs.lock, refs/heads/x.lock, and a real member
// worktree lock) appearing during our killed git -> NEVER recorded, NEVER cleared.
#[tokio::test(flavor = "multi_thread")]
async fn t03_shared_locks_and_member_worktree_locks_never_recorded_or_cleared() {
    let mut w = world("lflockr-t03").await;
    let user = util::test_dir("lflockr-t03-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let git_dir = mirror.join(".git");

    // Real member worktree attached to `mirror`.
    let wt_dir = w.data.join("worktrees").join("sess1").join("wt1");
    fs::create_dir_all(wt_dir.parent().unwrap()).unwrap();
    run_git_ok(&mirror, &["worktree", "add", "-b", "agentoffice/wt1", wt_dir.to_str().unwrap(), "HEAD"]).await;

    let orig_attrs = arm_hanging_git_add(&mirror).await;
    put(&mirror, "hang.txt", b"trigger");

    let head_lock = git_dir.join("HEAD.lock");
    let config_lock = git_dir.join("config.lock");
    let packed_lock = git_dir.join("packed-refs.lock");
    let ref_lock = git_dir.join("refs").join("heads").join("x.lock");
    let wt_ref_lock = git_dir.join("refs").join("heads").join("agentoffice").join("wt1.lock");

    // Hang a real git in the member worktree and create shared locks while mirror's git add hangs.
    let wt_bg = wt_dir.clone();
    let running_wt_git = tokio::spawn(async move {
        worktree::git_limited(&wt_bg, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_secs(10)).await
    });
    let index_lock = git_dir.join("index.lock");
    let locks_to_create = vec![head_lock.clone(), config_lock.clone(), packed_lock.clone(), ref_lock.clone(), wt_ref_lock.clone()];
    let injector = tokio::spawn(async move {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !index_lock.exists() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for lock in &locks_to_create {
            fs::create_dir_all(lock.parent().unwrap()).unwrap();
            fs::write(lock, b"shared-lock").unwrap();
        }
    });

    {
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    injector.await.unwrap();
    running_wt_git.abort();
    let _ = running_wt_git.await;
    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());

    let record_text = fs::read_to_string(base.join(LOCK_RECORD_FILE)).unwrap();
    for forbidden in ["HEAD.lock", "config.lock", "packed-refs.lock", "refs/heads/x.lock", "wt1.lock"] {
        assert!(!record_text.contains(forbidden), "shared lock {forbidden} must never be recorded: {record_text}");
    }
    assert!(record_text.contains("\"index.lock\""));

    // Cleanup clears ONLY index.lock; every shared lock remains intact.
    killed_locks::clear_orphan_locks(&mirror);
    assert!(!git_dir.join("index.lock").exists());
    for lock in [&head_lock, &config_lock, &packed_lock, &ref_lock, &wt_ref_lock] {
        assert!(lock.is_file(), "shared lock {} must NEVER be cleared", lock.display());
    }
}

// 4. Unconfirmed process tree (degraded containment OR wait_empty timeout) -> NEVER records.
#[tokio::test(flavor = "multi_thread")]
async fn t04_unconfirmed_process_tree_never_records() {
    let mut w = world("lflockr-t04").await;
    let user = util::test_dir("lflockr-t04-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    let orig_attrs = arm_hanging_git_add(&mirror).await;

    // Case A: degraded containment -> tree_confirmed_empty is false -> NOT recorded.
    put(&mirror, "hang.txt", b"degraded");
    {
        let _degraded = crate::process::test_force_degraded::force_for(&mirror);
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    assert!(index_lock.is_file(), "degraded git timeout left index.lock");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "degraded containment must NOT record orphan lock");
    fs::remove_file(&index_lock).unwrap();

    // Case B: wait_empty timeout -> tree_confirmed_empty is false -> NOT recorded.
    put(&mirror, "hang.txt", b"wait-empty-timeout");
    {
        let _timeout = crate::process::test_wait_empty_timeout::force_for(&mirror);
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    assert!(index_lock.is_file(), "wait_empty timeout left index.lock");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "wait_empty timeout must NOT record orphan lock");
    fs::remove_file(&index_lock).unwrap();

    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());
}

// 5. After recognition: replaced lock -> NOT cleared; open handle on Windows -> NOT recorded (A7)
// and NOT cleared (B2); symlink / linked mirror -> NOT cleared.
// Note on `acc_q3` (swap between verify and delete): on Windows this race is structurally
// impossible because `verify_and_remove_open_handle` first opens with `contain::volume::hold`
// (no write/delete sharing), reads full identity directly on that handle, and calls `held.remove()`
// on the exact same handle — there is no second open or path-based delete.
#[tokio::test(flavor = "multi_thread")]
async fn t05_replaced_lock_open_handle_and_links_never_cleared() {
    let mut w = world("lflockr-t05").await;
    let user = util::test_dir("lflockr-t05-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    // Case A (Windows A7): if another handle holds index.lock open at recognition time, NOT recorded.
    #[cfg(windows)]
    {
        let pre = killed_locks::prepare_before_git(&mirror).unwrap();
        fs::write(&index_lock, b"held-open").unwrap();
        let _open_reader = fs::File::open(&index_lock).unwrap();
        killed_locks::record_orphan_after_kill(&mirror, true, &pre);
        assert!(!base.join(LOCK_RECORD_FILE).exists(), "Windows A7: lock held open by any handle must not be recorded");
        drop(_open_reader);
        fs::remove_file(&index_lock).unwrap();
    }

    // Produce a genuine orphan lock + record.
    let orig_attrs = arm_hanging_git_add(&mirror).await;
    put(&mirror, "hang.txt", b"replace test");
    {
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());
    assert!(index_lock.is_file());
    let record_bytes = fs::read(base.join(LOCK_RECORD_FILE)).unwrap();

    // Case B (Windows B2): another handle holds index.lock open for writing -> NOT cleared, record invalidated.
    #[cfg(windows)]
    {
        let _writer = fs::OpenOptions::new().write(true).open(&index_lock).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "lock open for writing must NOT be cleared");
        assert!(!base.join(LOCK_RECORD_FILE).exists(), "failed cleanup must invalidate record");
    }

    // Case C: lock replaced with a brand-new file of the same name -> NOT cleared, record invalidated.
    fs::write(base.join(LOCK_RECORD_FILE), &record_bytes).unwrap();
    fs::remove_file(&index_lock).unwrap();
    fs::write(&index_lock, b"new-foreign-lock").unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "replaced lock must NOT be cleared");
    assert_eq!(fs::read(&index_lock).unwrap(), b"new-foreign-lock");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "mismatched record must be invalidated");

    // Case D: symlink replacing index.lock -> target in user folder untouched.
    let victim = put(&user, "victim.lock", b"precious");
    fs::remove_file(&index_lock).unwrap();
    fs::write(base.join(LOCK_RECORD_FILE), &record_bytes).unwrap();
    if make_file_symlink(&index_lock, &victim) {
        killed_locks::clear_orphan_locks(&mirror);
        assert!(victim.is_file());
        assert_eq!(fs::read(&victim).unwrap(), b"precious");
        assert!(fs::symlink_metadata(&index_lock).is_ok());
        let _ = fs::remove_file(&index_lock);
    }

    // Case E: mirror directory replaced by a junction/symlink -> NEVER cleared even with matching identity.
    let outside = util::test_dir("lflockr-t05-outside");
    let moved_mirror = outside.join("real-mirror");
    fs::rename(&mirror, &moved_mirror).unwrap();
    let outside_lock = moved_mirror.join(".git").join("index.lock");
    fs::write(&outside_lock, b"outside").unwrap();
    let outside_id = identity_of(&outside_lock);
    make_dir_link(&mirror, &moved_mirror);
    let mirror_norm = registry::normalize(&mirror).to_string_lossy().into_owned();
    fs::write(
        base.join(LOCK_RECORD_FILE),
        json!({ "locks": [KilledLockRecord { lock_name: "index.lock".into(), mirror_path: mirror_norm, killed_at_ms: 1, identity: outside_id }] }).to_string(),
    )
    .unwrap();

    killed_locks::clear_orphan_locks(&mirror);
    assert!(outside_lock.is_file(), "lock inside linked mirror must NEVER be cleared");
    let area = Area::new(&base, &user).unwrap();
    let err = super::mirror::sync(
        &area,
        &super::scan::ScanOptions::v1(),
        &super::scan::Native,
        None,
        &std::sync::atomic::AtomicBool::new(false),
        &mut |_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(err, MirrorError::Linked(_)), "{err:?}");
    assert!(outside_lock.is_file());
}

// 6. Strict record file validation: case alias, ADS, backslash, traversal, non-allowlisted lock,
// unknown field, wrong mirror path, malformed JSON, 10k entries, oversized file -> ZERO files deleted.
#[tokio::test(flavor = "multi_thread")]
async fn t06_strict_record_file_rejects_all_invalid_and_oversized_records() {
    assert!(!killed_locks::is_tmp_name("killed-git-locks.json.evil.tmp"));
    assert!(killed_locks::is_tmp_name("killed-git-locks.json.tmp"));
    assert!(killed_locks::is_tmp_name("killed-git-locks.json.123-0-0123456789ab.tmp"));

    let mut w = world("lflockr-t06").await;
    let user = util::test_dir("lflockr-t06-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let git_dir = mirror.join(".git");
    let mirror_norm = registry::normalize(&mirror).to_string_lossy().into_owned();

    let index_lock = git_dir.join("index.lock");
    let config_lock = git_dir.join("config.lock");
    let bs_lock = git_dir.join("refs").join("heads").join("bs.lock");
    fs::write(&index_lock, b"keep-index").unwrap();
    fs::write(&config_lock, b"keep-config").unwrap();
    fs::create_dir_all(bs_lock.parent().unwrap()).unwrap();
    fs::write(&bs_lock, b"keep-bs").unwrap();

    let id_index = identity_of(&index_lock);
    let id_config = identity_of(&config_lock);
    let id_bs = identity_of(&bs_lock);

    let rec = |name: &str, id: &LockIdentity, mp: &str| KilledLockRecord {
        lock_name: name.to_string(),
        mirror_path: mp.to_string(),
        killed_at_ms: 1,
        identity: id.clone(),
    };

    // Disallowed names & aliases
    for (bad_name, bad_id) in [
        ("INDEX.lock", &id_index),
        ("INDEX.LOCK", &id_index),
        ("index.lock:x.lock", &id_index),
        (r"refs\heads\bs.lock", &id_bs),
        ("../index.lock", &id_index),
        ("config.lock", &id_config),
        ("HEAD.lock", &id_index),
        ("config", &id_config),
    ] {
        fs::write(base.join(LOCK_RECORD_FILE), json!({ "locks": [rec(bad_name, bad_id, &mirror_norm)] }).to_string()).unwrap();
        killed_locks::clear_orphan_locks(&mirror);
        assert!(index_lock.is_file(), "bad record {bad_name:?} must not delete index.lock");
        assert!(config_lock.is_file(), "bad record {bad_name:?} must not delete config.lock");
        assert!(bs_lock.is_file(), "bad record {bad_name:?} must not delete bs.lock");
    }

    // Windows ADS file `index.lock:x.lock` actually present on NTFS -> still must not be deleted.
    #[cfg(windows)]
    {
        let ads_stream = git_dir.join("index.lock:x.lock");
        if fs::write(&ads_stream, b"ads-stream").is_ok() {
            let ads_id = identity_of(&ads_stream);
            fs::write(base.join(LOCK_RECORD_FILE), json!({ "locks": [rec("index.lock:x.lock", &ads_id, &mirror_norm)] }).to_string())
                .unwrap();
            killed_locks::clear_orphan_locks(&mirror);
            assert!(fs::symlink_metadata(&ads_stream).is_ok(), "NTFS ADS stream must never be deleted");
            let _ = fs::remove_file(&ads_stream);
        }
    }

    // Refresh `id_index` after ADS write/remove (which updates `index.lock`'s mtime on NTFS)
    // so every subsequent check below tests the record-file validation itself, not an mtime mismatch.
    let id_index = identity_of(&index_lock);

    // Wrong mirrorPath
    fs::write(base.join(LOCK_RECORD_FILE), json!({ "locks": [rec("index.lock", &id_index, r"C:\other\project\mirror")] }).to_string())
        .unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "wrong mirrorPath must not delete index.lock");

    // Unknown field
    let with_unknown = json!({ "locks": [rec("index.lock", &id_index, &mirror_norm)], "unknownField": true });
    fs::write(base.join(LOCK_RECORD_FILE), with_unknown.to_string()).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "unknown field must invalidate whole record");

    // Malformed JSON
    fs::write(base.join(LOCK_RECORD_FILE), b"{not valid json").unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "malformed JSON must not delete index.lock");

    // 10,000 entries (also > MAX_RECORD_BYTES)
    let many: Vec<KilledLockRecord> = (0..10_000).map(|_| rec("index.lock", &id_index, &mirror_norm)).collect();
    fs::write(base.join(LOCK_RECORD_FILE), json!({ "locks": many }).to_string()).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "10k-entry record must be invalidated unread");

    // Oversized file (> MAX_RECORD_BYTES)
    fs::write(base.join(LOCK_RECORD_FILE), vec![b' '; (MAX_RECORD_BYTES + 1) as usize]).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(index_lock.is_file(), "oversized record must be invalidated unread");

    // Directory placed at record path -> safe no-op, directory untouched.
    fs::create_dir(base.join(LOCK_RECORD_FILE)).unwrap();
    killed_locks::clear_orphan_locks(&mirror);
    assert!(base.join(LOCK_RECORD_FILE).is_dir());
    assert!(index_lock.is_file());
    fs::remove_dir(base.join(LOCK_RECORD_FILE)).unwrap();
}

// 7. Missing file_id (exFAT / FAT32 / network share seam) -> NEVER records.
#[tokio::test(flavor = "multi_thread")]
async fn t07_missing_file_id_never_records() {
    let mut w = world("lflockr-t07").await;
    let user = util::test_dir("lflockr-t07-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    let orig_attrs = arm_hanging_git_add(&mirror).await;
    put(&mirror, "hang.txt", b"no-file-id");
    {
        let _no_id = killed_locks::test_no_file_id::force_for(&mirror);
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    assert!(index_lock.is_file(), "git timeout left index.lock");
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "missing file_id must NOT record orphan lock");
    fs::remove_file(&index_lock).unwrap();
    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());
}

// 8. Another kernel git is running on this copy at the moment of recognition -> NEVER records.
#[tokio::test(flavor = "multi_thread")]
async fn t08_concurrent_kernel_git_on_same_copy_never_records() {
    let mut w = world("lflockr-t08").await;
    let user = util::test_dir("lflockr-t08-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    let pre = killed_locks::prepare_before_git(&mirror).unwrap();
    fs::write(&index_lock, b"concurrent-git-lock").unwrap();

    let mirror_bg = mirror.clone();
    let running_git = tokio::spawn(async move {
        worktree::git_limited(&mirror_bg, &["-c", "alias.hang=!node -e \"setInterval(()=>{},1000)\"", "hang"], Duration::from_secs(10))
            .await
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while worktree::active_git_on(&mirror) == 0 {
        assert!(std::time::Instant::now() < deadline, "active_git_on did not observe running git");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    killed_locks::record_orphan_after_kill(&mirror, true, &pre);
    assert!(!base.join(LOCK_RECORD_FILE).exists(), "must NOT record while another kernel git is running on this copy");

    running_git.abort();
    let _ = running_git.await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while worktree::active_git_on(&mirror) > 0 {
        assert!(std::time::Instant::now() < deadline, "active_git_on did not drop to 0");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fs::remove_file(&index_lock).unwrap();
}

// 9. User's own Git repository (not an internal copy) killed leaving index.lock -> NOT recorded,
// NOT cleared, NO record file created anywhere.
#[tokio::test(flavor = "multi_thread")]
async fn t09_user_git_repo_never_recorded_or_cleared() {
    let parent = util::test_dir("lflockr-t09");
    // Even a user repo whose folder happens to be named `mirror` (not under `local/<12-hex>/`) must be ignored.
    let user_repo = parent.join("mirror");
    fs::create_dir_all(&user_repo).unwrap();
    run_git_ok(&user_repo, &["init", "-q", "-b", "main"]).await;
    run_git_ok(&user_repo, &["config", "--local", "user.name", "T"]).await;
    run_git_ok(&user_repo, &["config", "--local", "user.email", "t@example.invalid"]).await;
    put(&user_repo, "a.txt", b"v1");
    run_git_ok(&user_repo, &["add", "a.txt"]).await;
    run_git_ok(&user_repo, &["commit", "-q", "-m", "init"]).await;

    let orig_attrs = arm_hanging_git_add(&user_repo).await;
    put(&user_repo, "hang.txt", b"user-hang");
    let index_lock = user_repo.join(".git").join("index.lock");

    {
        let _limit = test_git_limit::set(&user_repo, Duration::from_millis(1200));
        let out = worktree::git(&user_repo, &["add", "--all"]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    assert!(index_lock.is_file(), "user repo git timeout left index.lock");
    assert!(!parent.join(LOCK_RECORD_FILE).exists(), "no record file may be created for user Git repo");
    assert!(!user_repo.join(LOCK_RECORD_FILE).exists(), "no record file inside user Git repo");

    disarm_hanging_git_add(&user_repo, orig_attrs.as_deref());
    // Another git call in user repo must NOT clear the user repo's index.lock.
    let next = worktree::git(&user_repo, &["add", "--all"]).await;
    assert!(!next.ok, "user repo index.lock must remain untouched and block git add");
    assert!(index_lock.is_file());
    fs::remove_file(&index_lock).unwrap();
}

// 10. Undo write-back path (`out::mark_back`) while caller already holds `work::Turn` (acc_q4) ->
// orphan lock is cleared and mark_back succeeds!
#[tokio::test(flavor = "multi_thread")]
async fn t10_undo_mark_back_with_held_work_turn_clears_orphan_and_succeeds() {
    let mut w = world("lflockr-t10").await;
    let user = util::test_dir("lflockr-t10-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let index_lock = mirror.join(".git").join("index.lock");

    let orig_attrs = arm_hanging_git_add(&mirror).await;
    put(&mirror, "hang.txt", b"trigger");
    {
        let _limit = test_git_limit::set(&mirror, Duration::from_millis(1200));
        let out = worktree::git(&mirror, &["add", "--all", "--force", "--", "."]).await;
        assert_eq!(out.ended, worktree::Ended::TimedOut, "{out:?}");
    }
    disarm_hanging_git_add(&mirror, orig_attrs.as_deref());
    assert!(index_lock.is_file());
    assert!(base.join(LOCK_RECORD_FILE).is_file());

    // Caller already holds `work::turn(&mirror)` (as `undo::undo` / `undo::catch_up` / `Hold::update` do).
    let _held_turn = work::turn(&mirror).lock_owned().await;
    let area = Area::new(&base, &user).unwrap();
    out::mark_back(&area).await.expect("mark_back must clear proven orphan lock even while caller holds work::Turn");
    assert!(!index_lock.exists(), "orphan index.lock must be cleared");
    assert!(!base.join(LOCK_RECORD_FILE).exists());
}

// 11. `explain_lock_error` truthfulness: yarn.lock -> None; named packed-refs.lock -> names it;
// named lock missing on disk -> None; staging mirror.partial-* -> None; lock outside .git -> None.
#[tokio::test(flavor = "multi_thread")]
async fn t11_explain_lock_error_truthful_and_never_guesses() {
    let mut w = world("lflockr-t11").await;
    let user = util::test_dir("lflockr-t11-user");
    put(&user, "a.txt", b"v1");
    let project = w.import(&user, Value::Null).await;
    let id = project["id"].as_str().unwrap().to_string();
    let base = w.data.join("local").join(&id);
    let mirror = base.join("mirror");
    let git_dir = mirror.join(".git");

    let head_lock = git_dir.join("HEAD.lock");
    let packed_lock = git_dir.join("packed-refs.lock");
    fs::write(&head_lock, b"unrelated").unwrap();
    fs::write(&packed_lock, b"packed").unwrap();

    // User file `yarn.lock` error -> None (never falls back to HEAD.lock).
    assert_eq!(killed_locks::explain_lock_error(&mirror, "error: open(\"yarn.lock\"): Filename too long"), None);

    // Git explicitly names `packed-refs.lock` and it exists -> names `packed-refs.lock`, NOT HEAD.lock.
    let err_text = format!("fatal: Unable to create '{}': File exists.", packed_lock.display());
    let explained = killed_locks::explain_lock_error(&mirror, &err_text).expect("must explain existing named lock");
    assert!(explained.contains("packed-refs.lock"), "{explained}");
    assert!(!explained.contains("HEAD.lock"), "{explained}");
    assert!(!explained.contains("我们留下的"), "{explained}");
    assert!(!explained.contains("删除这个项目"), "{explained}");

    // Named lock no longer exists on disk -> None (original error returned unchanged).
    fs::remove_file(&packed_lock).unwrap();
    assert_eq!(killed_locks::explain_lock_error(&mirror, &err_text), None);

    // Staging folder `mirror.partial-*` -> None.
    let staging = base.join("mirror.partial-12345678");
    fs::create_dir_all(staging.join(".git")).unwrap();
    let staging_lock = staging.join(".git").join("index.lock");
    fs::write(&staging_lock, b"x").unwrap();
    let staging_err = format!("fatal: Unable to create '{}': File exists.", staging_lock.display());
    assert_eq!(killed_locks::explain_lock_error(&staging, &staging_err), None);

    // Lock outside `.git` (e.g. in user folder) -> None.
    let user_lock = put(&user, "outside.lock", b"x");
    let user_err = format!("fatal: Unable to create '{}': File exists.", user_lock.display());
    assert_eq!(killed_locks::explain_lock_error(&mirror, &user_err), None);
}

// 12. Source guard (C + A1 + B2):
// - Only `worktree.rs` calls `prepare_before_git` / `record_orphan_after_kill` (single wiring point).
// - `ALLOWED_ORPHAN_LOCKS` contains ONLY `"index.lock"`.
// - `killed_locks.rs` never calls path-based `contain::volume::file_identity(` (uses handle-based `file_identity_of`).
#[test]
fn t12_source_guard_single_wiring_point_and_narrow_allowlist() {
    let names: Vec<&str> = ALLOWED_ORPHAN_LOCKS.iter().map(|s| s.name).collect();
    assert_eq!(names, vec!["index.lock"], "ALLOWED_ORPHAN_LOCKS must contain only main-worktree-exclusive locks");

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root.clone()];
    let mut prepare_callers = Vec::new();
    let mut record_callers = Vec::new();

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
            let code_lines: Vec<&str> = product.lines().filter(|l| !l.trim_start().starts_with("//")).collect();
            let code = code_lines.join("\n");

            if rel == "local/killed_locks.rs" {
                assert!(
                    !code.contains("contain::volume::file_identity("),
                    "killed_locks.rs must read identity from an opened handle via file_identity_of, never by path"
                );
                assert!(
                    code.contains("contain::volume::file_identity_of("),
                    "killed_locks.rs must use contain::volume::file_identity_of on the opened handle"
                );
                continue;
            }
            if code.contains("prepare_before_git(") {
                prepare_callers.push((rel.clone(), code.matches("prepare_before_git(").count()));
            }
            if code.contains("record_orphan_after_kill(") {
                record_callers.push((rel.clone(), code.matches("record_orphan_after_kill(").count()));
            }
        }
    }

    assert_eq!(prepare_callers, vec![("worktree.rs".to_string(), 1)], "prepare_before_git must be wired in exactly one place: worktree.rs");
    assert_eq!(
        record_callers,
        vec![("worktree.rs".to_string(), 1)],
        "record_orphan_after_kill must be wired in exactly one place: worktree.rs"
    );
}
