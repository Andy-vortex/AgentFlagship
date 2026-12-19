use super::*;

async fn repo() -> util::TestDir {
    let dir = util::test_dir("git-run");
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "test@example.invalid"],
        vec!["config", "user.name", "test"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        git(&dir, &args).await.unwrap();
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    git(&dir, &["add", "."]).await.unwrap();
    git(&dir, &["commit", "-qm", "init"]).await.unwrap();
    dir
}

#[test]
fn scopes_are_normalised_and_enforced() {
    let scope = normalize_scope(Some(&["./src/".into(), "docs\\x".into()])).unwrap().unwrap();
    assert_eq!(scope, ["src", "docs/x"]);
    assert!(assert_scope(&["src/a.rs".into(), "docs/x".into()], Some(&scope)).is_ok());
    assert!(assert_scope(&["srcx/a.rs".into()], Some(&scope)).is_err());
    for bad in ["../x", "/abs", "C:/x", "a/.git/b", ""] {
        assert!(normalize_scope(Some(&[bad.into()])).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn a_task_is_staged_into_the_candidate_and_published() {
    let ws = repo().await;
    let run = RunIntegration::open(&ws, "run_x").await.unwrap();
    assert!(run.candidate_branch.starts_with("agentoffice/run-run_x-"));
    let base = run.source_ref().await;
    let data = util::test_dir("git-run-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let child = worktree::Worktrees::new(&data).prepare(&db, &ws, "s1", "t1", Some(&base)).await.unwrap();
    std::fs::write(child.execution_path.join("b.txt"), "b\n").unwrap();
    // Outside the scope: refused, nothing merged.
    let err = run.stage(&child, &base, Some(&["src".into()]), None).await.unwrap_err();
    assert!(err.to_string().contains("Path outside write scope"), "{err}");
    let staged = run.stage(&child, &base, None, None).await.unwrap();
    assert!(!staged.files.is_empty());
    assert_eq!(staged.files, ["b.txt"]);
    assert_eq!(run.verify_delivery(&base, &base, &staged.sha, None).await.unwrap(), ["b.txt"]);
    // A dirty target is refused.
    std::fs::write(ws.join("dirty.txt"), "x").unwrap();
    let (merged, note) = run.publish(&staged.sha).await;
    assert!(!merged && note.unwrap().contains("uncommitted"));
    std::fs::remove_file(ws.join("dirty.txt")).unwrap();
    assert_eq!(run.publish(&staged.sha).await, (true, None));
    assert_eq!(head(&ws).await.unwrap(), staged.sha);
    run.close(false).await.unwrap();
    assert!(!run.execution_path.exists());
    assert!(git(&ws, &["rev-parse", "--verify", &format!("refs/heads/{}", run.candidate_branch)]).await.is_err());
    db.close();
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}

#[tokio::test]
async fn a_moved_base_is_refused_and_a_kept_candidate_reconnects() {
    let ws = repo().await;
    let run = RunIntegration::open(&ws, "run_y").await.unwrap();
    let base = Base {
        workspace: text(&ws),
        repository: run.repository.clone(),
        original_branch: run.original_branch.clone(),
        original_sha: run.original_head.clone(),
    };
    let path = run.execution_path.clone();
    let again = RunIntegration::reconnect(&base, &path, &run.candidate_branch, &run.original_head).await.unwrap();
    assert!(again.assert_ready().await.is_ok());
    std::fs::write(ws.join("c.txt"), "c\n").unwrap();
    git(&ws, &["add", "."]).await.unwrap();
    git(&ws, &["commit", "-qm", "moved"]).await.unwrap();
    assert!(again.assert_ready().await.unwrap_err().to_string().contains("HEAD changed"));
    let (merged, note) = again.publish(&run.original_head).await;
    assert!(!merged && note.unwrap().contains("changed since the run started"));
    assert!(RunIntegration::reconnect(&base, &ws, &run.candidate_branch, &run.original_head).await.is_err());
    run.close(false).await.unwrap();
    let _ = std::fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn a_moved_candidate_branch_is_not_deleted() {
    let ws = repo().await;
    let run = RunIntegration::open(&ws, "run_z").await.unwrap();
    let reference = format!("refs/heads/{}", run.candidate_branch);
    // The candidate work tree is gone and its branch moved on since the last integration.
    git(&ws, &["worktree", "remove", &text(&run.execution_path)]).await.unwrap();
    run.state.lock().await.removed = true;
    std::fs::write(ws.join("d.txt"), "d\n").unwrap();
    git(&ws, &["add", "."]).await.unwrap();
    git(&ws, &["commit", "-qm", "moved"]).await.unwrap();
    let moved = head(&ws).await.unwrap();
    git(&ws, &["update-ref", &reference, &moved]).await.unwrap();

    let err = run.close(false).await.unwrap_err();
    assert!(err.to_string().contains("candidate branch changed"), "{err}");
    assert_eq!(git(&ws, &["rev-parse", "--verify", &reference]).await.unwrap().trim(), moved);
    let config = std::fs::read_to_string(ws.join(".git").join("config")).unwrap();
    assert!(!config.contains("[branch"), "{config}");
    let _ = std::fs::remove_dir_all(&ws);
}

/// Ported from run-integration.test.ts: what was read back is what is staged, or nothing is.
#[tokio::test]
async fn a_delivery_changed_after_its_read_back_is_not_staged() {
    let ws = repo().await;
    let run = RunIntegration::open(&ws, "run_rb").await.unwrap();
    let base = run.source_ref().await;
    let data = util::test_dir("git-run-readback");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = worktree::Worktrees::new(&data);

    // The content changed between the read-back and the commit.
    let child = trees.prepare(&db, &ws, "s1", "t1", Some(&base)).await.unwrap();
    let file = child.execution_path.join("report.txt");
    std::fs::write(&file, "original content").unwrap();
    let read = git(&child.execution_path, &["hash-object", "report.txt"]).await.unwrap();
    let blobs: Blobs = [("report.txt".to_string(), read.trim().to_string())].into();
    std::fs::write(&file, "changed content").unwrap();
    let err = run.stage(&child, &base, None, Some(blobs.clone())).await.unwrap_err();
    assert_eq!(err, GitError::DeliveryChanged(vec!["report.txt".into()]));
    assert_eq!(err.to_string(), "Delivered files changed in a subsequent Git integration");
    assert_eq!(run.source_ref().await, base);
    assert_eq!(head(&ws).await.unwrap(), base);

    // A file deleted after the read-back.
    let other = trees.prepare(&db, &ws, "s1", "t2", Some(&base)).await.unwrap();
    std::fs::remove_file(other.execution_path.join("a.txt")).unwrap();
    let err = run.stage(&other, &base, None, Some(Blobs::new())).await.unwrap_err();
    assert_eq!(err, GitError::DeliveryChanged(vec!["a.txt".into()]));
    assert_eq!(run.source_ref().await, base);

    // The same content, a recorded deletion: staged.
    let good = trees.prepare(&db, &ws, "s1", "t3", Some(&base)).await.unwrap();
    std::fs::write(good.execution_path.join("report.txt"), "original content").unwrap();
    std::fs::remove_file(good.execution_path.join("a.txt")).unwrap();
    let blobs: Blobs = [("report.txt".to_string(), read.trim().to_string()), ("a.txt".to_string(), "deleted".to_string())].into();
    let staged = run.stage(&good, &base, None, Some(blobs)).await.unwrap();
    let mut files = staged.files.clone();
    files.sort();
    assert_eq!(files, ["a.txt", "report.txt"]);
    run.close(false).await.unwrap();
    db.close();
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&data);
}
