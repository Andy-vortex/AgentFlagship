//! The last look at both folders before a recovery is claimed and before a member is started: what somebody
//! wrote since the check before it stops either. Uses the fixture of the recovery matrix.

use super::*;
use crate::worktree::started;

/// What `assert_ready` says of a draft in the project's folder, and of one in the candidate's.
pub(in crate::orchestrator) const DRAFT_IN_PROJECT: &str = "Original Git worktree has uncommitted changes";
pub(in crate::orchestrator) const DRAFT_IN_CANDIDATE: &str = "Git candidate HEAD or worktree changed since the last integration";

/// Somebody's draft in `at`, written the moment the kernel begins the first look at the project's folder that is
/// `due`, given how many there were with it. Each look begins by asking where the folder stands.
fn draft_at_look(due: impl Fn(u64) -> bool + Send + Sync + 'static, workspace: &Path, at: &Path) -> (started::Before, Arc<AtomicU64>) {
    let looks: Arc<AtomicU64> = Arc::default();
    let (counted, workspace, draft) = (looks.clone(), std::fs::canonicalize(workspace).unwrap(), at.join("draft.txt"));
    let before = started::before_each(move |cwd, args| {
        let here = args.contains(&"--symbolic-full-name") && std::fs::canonicalize(cwd).is_ok_and(|c| c == workspace);
        if here && due(counted.fetch_add(1, Ordering::SeqCst) + 1) && !draft.exists() {
            std::fs::write(&draft, "mine\n").unwrap();
        }
    });
    (before, looks)
}

/// Everything in the repository a run could have changed: branches, work trees and what lies in them.
fn ground(workspace: &Path, candidate: &Path) -> [String; 4] {
    [
        git(workspace, &["for-each-ref"]),
        git(workspace, &["worktree", "list", "--porcelain"]),
        git(workspace, &["status", "--porcelain", "--untracked-files=all", "--", ":!draft.txt"]),
        git(candidate, &["status", "--porcelain", "--untracked-files=all", "--", ":!draft.txt"]),
    ]
}

/// The branches and work trees of the repository.
fn places(workspace: &Path) -> Vec<String> {
    let trees = git(workspace, &["worktree", "list", "--porcelain"]);
    let trees = trees.lines().filter(|line| line.starts_with("worktree ")).map(str::to_string);
    git(workspace, &["for-each-ref"]).lines().map(str::to_string).chain(trees).collect()
}

/// Every setting (runs and claims among them), thread and message, as they are stored.
async fn stored(state: &Shared) -> Vec<String> {
    let read = |conn: &mut rusqlite::Connection| {
        let mut rows = vec![];
        for table in ["app_settings", "thread_nodes", "messages", "sessions"] {
            let mut all = conn.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
            let columns = all.column_count();
            let mut found = all.query([])?;
            while let Some(row) = found.next()? {
                let values: Vec<_> = (0..columns).map(|i| row.get::<_, rusqlite::types::Value>(i)).collect::<Result<_, _>>()?;
                rows.push(format!("{table}: {values:?}"));
            }
        }
        Ok(rows)
    };
    state.db.call(read).await.unwrap()
}

// The user, or their editor, writes into a folder right after the recovery was checked: it is not claimed.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_written_after_the_check_stops_the_claim() {
    for (in_project, why) in [(true, DRAFT_IN_PROJECT), (false, DRAFT_IN_CANDIDATE)] {
        let mut f = Fixture::setup(Point::StagedFirstItem, true).await;
        let state = f.restart().await;
        let request = recovery_request(&f.preview(&state).await, "resume");
        let candidate = PathBuf::from(f.snapshot().await["candidatePath"].as_str().unwrap());
        let before = (stored(&state).await, ground(&f.workspace, &candidate));

        let (watch, looks) = draft_at_look(|look| look == 2, &f.workspace, if in_project { &f.workspace } else { &candidate });
        let answer = recovery_ops::confirm(&state, &f.session_id, RUN_ID, &request).await;
        assert!(answer.is_err(), "claimed over a draft: {answer:?}");
        let refused = answer.unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code, refused.message.as_str()), (409, Some("RECOVERY_CONFLICT"), why));
        assert_eq!(looks.load(Ordering::SeqCst), 2, "looked at once by the check and once before the claim");
        drop(watch);

        assert_eq!((stored(&state).await, ground(&f.workspace, &candidate)), before, "{why}");
        assert!(state.orchestrator.registry().all().is_empty(), "{why}: a run was begun");
        assert!(f.worker_calls().is_empty() && f.review_calls().is_empty(), "{why}");
        f.shutdown_current().await;
    }
}

// The same between the claim and the member: nobody is started on ground that has moved.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_written_after_the_claim_keeps_the_member_from_starting() {
    for (in_project, why) in [(true, DRAFT_IN_PROJECT), (false, DRAFT_IN_CANDIDATE)] {
        let mut f = Fixture::setup(Point::StagedFirstItem, true).await;
        let state = f.restart().await;
        let request = recovery_request(&f.preview(&state).await, "resume");
        let candidate = PathBuf::from(f.snapshot().await["candidatePath"].as_str().unwrap());
        let before = places(&f.workspace);

        // A claimed run is known to the kernel before it looks again.
        let kernel = state.clone();
        let claimed = move |_| kernel.orchestrator.registry().run(RUN_ID).is_some();
        let (watch, _) = draft_at_look(claimed, &f.workspace, if in_project { &f.workspace } else { &candidate });
        let claimed = recovery_ops::confirm(&state, &f.session_id, RUN_ID, &request).await.unwrap();
        assert_eq!(claimed["duplicate"], false);
        // The run ends either way: with this task refused, or, unchecked, with its work.
        let started = Instant::now();
        while !f.messages().await.iter().any(|m| m["type"] == "EXECUTION_FEEDBACK") {
            assert!(started.elapsed() < RECOVERY_TIMEOUT, "the run did not end: {}", f.snapshot().await);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        drop(watch);

        assert!(f.worker_calls().is_empty(), "{why}: a member was started: {:?}", f.worker_calls());
        let docs = f.snapshot().await["taskThreads"]["docs"].as_str().unwrap().to_string();
        let thread = state.db.call(move |conn| runs::get_thread(conn, &docs)).await.unwrap().unwrap();
        assert_eq!((&thread["status"], &thread["latestLine"]), (&json!("FAILED"), &json!(why)));
        let log = thread["logSnapshot"].as_str().unwrap();
        assert!(log.contains("[执行异常]") && log.contains(why), "{log}");
        assert!(thread.get("worktreePath").is_none_or(Value::is_null), "{thread}");
        // The candidate is put away once the run is over, so fewer may be left; a member's would be a new one.
        let after = places(&f.workspace);
        assert!(after.iter().all(|place| before.contains(place)), "{why}: {after:?} after {before:?}");
        assert_eq!((f.head(), f.review_calls()), (f.baseline.clone(), vec![]), "{why}");
        f.shutdown_current().await;
    }
}
