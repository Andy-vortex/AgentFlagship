use super::*;
use crate::util::seed::Seed;

/// What a command of a test's own printed.
async fn git(cwd: &Path, args: &[&str]) -> R<String> {
    Ok(worktree::git(cwd, args).await.printed()?)
}

async fn is_clean(cwd: &Path) -> R<bool> {
    Ok(anew().status(cwd).await?.is_clean())
}

async fn head(cwd: &Path) -> R<String> {
    Ok(anew().head(cwd).await?)
}

async fn repo() -> util::TestDir {
    static SEED: Seed = Seed::new();
    let dir = util::test_dir("git-run");
    let make = async |dir: &Path| {
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "user.name", "test"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            git(dir, &args).await.unwrap();
        }
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(dir, &["add", "."]).await.unwrap();
        git(dir, &["commit", "-qm", "init"]).await.unwrap();
    };
    SEED.copy_to(&dir, make).await;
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
    assert!(err.to_string().contains("改动超出了写入范围"), "{err}");
    let staged = run.stage(&child, &base, None, None).await.unwrap();
    assert!(!staged.files.is_empty());
    assert_eq!(staged.files, ["b.txt"]);
    assert_eq!(run.verify_delivery(&Answers::never_reused(), &base, &base, &staged.sha, None).await.unwrap(), ["b.txt"]);
    // A dirty target is refused.
    std::fs::write(ws.join("dirty.txt"), "x").unwrap();
    let (merged, note) = run.publish(&staged.sha).await;
    assert!(!merged && note.unwrap().contains("没提交的改动"));
    std::fs::remove_file(ws.join("dirty.txt")).unwrap();
    assert_eq!(run.publish(&staged.sha).await, (true, None));
    assert_eq!(head(&ws).await.unwrap(), staged.sha);
    run.close(false).await.unwrap();
    assert!(!run.execution_path.exists());
    // TS: exit-confirm.test.ts — 清理前发现进程停留在工作树内…（临时目录一并移除）
    assert!(!run.execution_path.parent().unwrap().exists(), "临时目录一并移除");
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
    assert!(again.assert_ready().await.unwrap_err().to_string().contains("项目分支又有了新的提交"));
    let (merged, note) = again.publish(&run.original_head).await;
    assert!(!merged && note.unwrap().contains("换了分支或者又有了新的提交"));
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
    assert!(err.to_string().contains("又变过了，没有删除"), "{err}");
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
    assert_eq!(err.to_string(), "交付的文件后来又被改动了");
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

// ---------------------------------------------------------------------------
// ST3: Ported boundary tests from run-integration.test.ts,
// run-integration-recovery.test.ts, and manual landing check (N3/N5).
// ---------------------------------------------------------------------------

struct CleanupDir(PathBuf);

impl Drop for CleanupDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Creates a directory link: NTFS junction on Windows (no admin needed), symlink elsewhere.
#[cfg(windows)]
fn link_dir(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let parent = link.parent().unwrap();
    let name = link.file_name().unwrap().to_str().unwrap();
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J", name, target.to_str().unwrap()])
        .current_dir(parent)
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(not(windows))]
fn link_dir(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

fn remove_dir_link(link: &Path) {
    #[cfg(windows)]
    let _ = std::fs::remove_dir(link);
    #[cfg(not(windows))]
    let _ = std::fs::remove_file(link);
}

async fn commit_file(cwd: &Path, file: &str, content: &str) -> String {
    let path = cwd.join(file);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, content).unwrap();
    git(cwd, &["add", "--", file]).await.unwrap();
    git(cwd, &["commit", "-qm", file]).await.unwrap();
    head(cwd).await.unwrap()
}

fn checked_out(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap().replace("\r\n", "\n")
}

struct GitFixture {
    _root: util::TestDir,
    scratch: PathBuf,
    workspace: PathBuf,
    initial: String,
}

impl GitFixture {
    async fn new(label: &str) -> Self {
        let root = util::test_dir(label);
        let scratch = root.to_path_buf();
        let workspace = scratch.join("repo");
        static SEED: Seed<String> = Seed::new();
        let make = async |workspace: &Path| {
            for args in [
                vec!["init", "-q", "-b", "main"],
                vec!["config", "core.autocrlf", "false"],
                vec!["config", "core.eol", "lf"],
                vec!["config", "user.name", "AgentOffice Test"],
                vec!["config", "user.email", "agentoffice@example.test"],
                vec!["config", "commit.gpgsign", "false"],
            ] {
                git(workspace, &args).await.unwrap();
            }
            commit_file(workspace, "base.txt", "original\n").await
        };
        let initial = SEED.copy_to(&workspace, make).await;
        Self { _root: root, scratch, workspace, initial }
    }

    async fn child(&self, name: &str, base: Option<&str>) -> Context {
        let base_sha = base.unwrap_or(&self.initial).to_string();
        let execution_path = self.scratch.join(name);
        let branch_name = format!("agentoffice/{name}");
        git(&self.workspace, &["worktree", "add", "-b", &branch_name, &text(&execution_path), &base_sha]).await.unwrap();
        Context {
            is_git_worktree: true,
            workspace_path: self.workspace.clone(),
            execution_path,
            branch_name: Some(branch_name),
            base_commit: Some(base_sha),
            shared_links: vec![],
            setup_notes: vec![],
        }
    }

    async fn candidate_with_change(&self, run_id: &str) -> (RunIntegration, CleanupDir, String) {
        let run = RunIntegration::open(&self.workspace, run_id).await.unwrap();
        let guard = CleanupDir(run.scratch.clone());
        let child = self.child("child", None).await;
        std::fs::write(child.execution_path.join("new.txt"), "candidate\n").unwrap();
        let staged = run.stage(&child, &self.initial, None, None).await.unwrap();
        (run, guard, staged.sha)
    }

    async fn open_recovery(&self, run_id: &str) -> (RunIntegration, CleanupDir, Base, PathBuf) {
        let run = RunIntegration::open(&self.workspace, run_id).await.unwrap();
        let guard = CleanupDir(run.scratch.clone());
        let base = Base {
            workspace: text(&self.workspace),
            repository: run.repository.clone(),
            original_branch: "refs/heads/main".into(),
            original_sha: self.initial.clone(),
        };
        let child = run.scratch.join("attempt");
        git(&self.workspace, &["worktree", "add", "-b", "agentoffice/task", &text(&child), &self.initial]).await.unwrap();
        (run, guard, base, child)
    }
}

#[tokio::test]
async fn integrates_parallel_child_snapshots_and_publishes_exact_candidate_sha() {
    let f = GitFixture::new("st3-parallel").await;
    let run = RunIntegration::open(&f.workspace, "parallel").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let first = f.child("first", None).await;
    let second = f.child("second", None).await;
    std::fs::write(first.execution_path.join("first.txt"), "first\n").unwrap();
    std::fs::write(second.execution_path.join("second.txt"), "second\n").unwrap();

    let (r1, r2) = tokio::join!(run.stage(&first, &f.initial, None, None), run.stage(&second, &f.initial, None, None));
    let s1 = r1.unwrap();
    let s2 = r2.unwrap();
    assert!(!s1.files.is_empty() && !s2.files.is_empty());
    let (earlier_sha, latest_sha) = if run.source_ref().await == s2.sha { (s1.sha, s2.sha) } else { (s2.sha, s1.sha) };
    assert_eq!(run.source_ref().await, latest_sha);
    assert_eq!(run.source_ref().await, head(&run.execution_path).await.unwrap());
    assert_eq!(head(&f.workspace).await.unwrap(), f.initial);
    assert!(!f.workspace.join("first.txt").exists());
    for name in ["first", "second"] {
        assert_eq!(git(&run.execution_path, &["show", &format!("{latest_sha}:{name}.txt")]).await.unwrap(), format!("{name}\n"));
        assert_eq!(checked_out(&run.execution_path.join(format!("{name}.txt"))), format!("{name}\n"));
    }

    assert!(!run.publish(&earlier_sha).await.0);
    assert_eq!(run.publish(&latest_sha).await, (true, None));
    assert_eq!(head(&f.workspace).await.unwrap(), latest_sha);
    assert!(is_clean(&f.workspace).await.unwrap());

    run.close(false).await.unwrap();
    assert!(!run.execution_path.exists());
    assert!(git(&f.workspace, &["branch", "--list", &run.candidate_branch]).await.unwrap().trim().is_empty());
}

#[tokio::test]
async fn preserves_existing_workspace_edits_and_keeps_rejected_candidate_branch() {
    let f = GitFixture::new("st3-preserve-edits").await;
    let (run, _guard, sha) = f.candidate_with_change("preserve-edits").await;
    std::fs::write(f.workspace.join("base.txt"), "user edits\n").unwrap();
    git(&f.workspace, &["add", "--", "base.txt"]).await.unwrap();

    let (merged, note) = run.publish(&sha).await;
    assert!(!merged && note.is_some());
    assert_eq!(head(&f.workspace).await.unwrap(), f.initial);
    assert_eq!(git(&f.workspace, &["show", ":base.txt"]).await.unwrap().trim(), "user edits");

    run.close(true).await.unwrap();
    assert!(!run.execution_path.exists());
    assert_eq!(git(&f.workspace, &["rev-parse", &run.candidate_branch]).await.unwrap().trim(), sha);
}

#[tokio::test]
async fn leaves_uncommitted_candidate_edits_intact_when_closing_blocked_run() {
    let f = GitFixture::new("st3-candidate-dirty").await;
    let (run, _guard, sha) = f.candidate_with_change("candidate-dirty").await;
    std::fs::write(run.execution_path.join("new.txt"), "local changes on candidate\n").unwrap();

    assert!(!run.publish(&sha).await.0);
    assert!(run.close(true).await.is_err());
    assert_eq!(checked_out(&run.execution_path.join("new.txt")), "local changes on candidate\n");
    assert_eq!(git(&f.workspace, &["rev-parse", &run.candidate_branch]).await.unwrap().trim(), sha);
}

#[tokio::test]
async fn refuses_publication_after_changing_checked_out_branch_at_same_sha() {
    let f = GitFixture::new("st3-switch-branch").await;
    let (run, _guard, sha) = f.candidate_with_change("switch-branch").await;
    git(&f.workspace, &["switch", "-c", "another-branch"]).await.unwrap();

    let (merged, note) = run.publish(&sha).await;
    assert!(!merged && note.is_some());
    assert_eq!(head(&f.workspace).await.unwrap(), f.initial);
    run.close(true).await.unwrap();
}

#[tokio::test]
async fn does_not_overwrite_ignored_workspace_file_introduced_by_candidate() {
    let f = GitFixture::new("st3-ignored").await;
    let (run, _guard, sha) = f.candidate_with_change("ignored").await;
    std::fs::write(f.workspace.join(".git").join("info").join("exclude"), "/new.txt\n").unwrap();
    std::fs::write(f.workspace.join("new.txt"), "local ignored file\n").unwrap();

    let (merged, note) = run.publish(&sha).await;
    assert!(!merged && note.is_some());
    assert_eq!(checked_out(&f.workspace.join("new.txt")), "local ignored file\n");
    run.close(true).await.unwrap();
}

#[tokio::test]
async fn checks_child_checkout_matches_context_before_changing_index() {
    let f = GitFixture::new("st3-child-mismatch").await;
    let run = RunIntegration::open(&f.workspace, "exact-checkout").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let other = f.child("other", None).await;
    let mut expected = f.child("expected", None).await;
    std::fs::write(other.execution_path.join("other.txt"), "other\n").unwrap();
    expected.execution_path = other.execution_path.clone();

    let err = run.stage(&expected, &f.initial, None, None).await.unwrap_err().to_string();
    assert!(err.contains("工作目录或分支"), "{err}");
    assert_eq!(git(&other.execution_path, &["status", "--porcelain"]).await.unwrap().trim(), "?? other.txt");
    assert_eq!(run.source_ref().await, f.initial);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn rejects_child_whose_history_does_not_descend_from_declared_base() {
    let f = GitFixture::new("st3-wrong-base").await;
    let run = RunIntegration::open(&f.workspace, "wrong-base").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let first = f.child("first", None).await;
    std::fs::write(first.execution_path.join("first.txt"), "first\n").unwrap();
    let sha = run.stage(&first, &f.initial, None, None).await.unwrap().sha;

    let mut stale = f.child("stale", None).await;
    std::fs::write(stale.execution_path.join("stale.txt"), "stale\n").unwrap();
    stale.base_commit = Some(sha.clone());

    let err = run.stage(&stale, &sha, None, None).await.unwrap_err().to_string();
    assert!(err.contains("原来的起点不在它的历史里"), "{err}");
    assert_eq!(git(&stale.execution_path, &["status", "--porcelain"]).await.unwrap().trim(), "?? stale.txt");
    assert_eq!(run.source_ref().await, sha);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn enforces_write_scope_for_untracked_files_before_staging() {
    let f = GitFixture::new("st3-scope-untracked").await;
    let run = RunIntegration::open(&f.workspace, "scope-untracked").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let ctx = f.child("untracked", None).await;
    let outside_dir = ctx.execution_path.join("scope-extra");
    std::fs::create_dir_all(&outside_dir).unwrap();
    // Windows cannot create filenames with a line break; test newline filename on non-Windows.
    #[cfg(not(windows))]
    let bad_name = "disallowed\nname.txt";
    #[cfg(windows)]
    let bad_name = "disallowed-name.txt";
    std::fs::write(outside_dir.join(bad_name), "outside\n").unwrap();

    let err = run.stage(&ctx, &f.initial, Some(&["scope".into()]), None).await.unwrap_err().to_string();
    assert!(err.contains("超出了写入范围"), "{err}");
    assert!(git(&ctx.execution_path, &["diff", "--cached", "--name-only"]).await.unwrap().trim().is_empty());
    assert_eq!(run.source_ref().await, f.initial);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn rejects_out_of_scope_content_in_child_commits_even_after_removal() {
    let f = GitFixture::new("st3-scope-history").await;
    let run = RunIntegration::open(&f.workspace, "scope-history").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let ctx = f.child("history", None).await;
    commit_file(&ctx.execution_path, "outside.txt", "outside\n").await;
    git(&ctx.execution_path, &["rm", "-q", "--", "outside.txt"]).await.unwrap();
    git(&ctx.execution_path, &["commit", "-qm", "remove outside"]).await.unwrap();
    std::fs::write(ctx.execution_path.join("allowed.txt"), "allowed\n").unwrap();

    let err = run.stage(&ctx, &f.initial, Some(&["allowed.txt".into()]), None).await.unwrap_err().to_string();
    assert!(err.contains("超出了写入范围"), "{err}");
    assert_eq!(run.source_ref().await, f.initial);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn excludes_shared_dependency_links_from_scoped_candidate() {
    let f = GitFixture::new("st3-shared-links").await;
    let run = RunIntegration::open(&f.workspace, "shared-links").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let mut ctx = f.child("shared", None).await;
    let deps = f.scratch.join("deps");
    std::fs::create_dir_all(&deps).unwrap();
    let link = ctx.execution_path.join("node_modules");
    link_dir(&link, &deps);
    ctx.shared_links = vec!["node_modules".into()];
    std::fs::write(ctx.execution_path.join("allowed.txt"), "allowed\n").unwrap();

    let staged = run.stage(&ctx, &f.initial, Some(&["allowed.txt".into()]), None).await.unwrap();
    assert_eq!(git(&run.execution_path, &["diff", "--name-only", &f.initial, &staged.sha]).await.unwrap().trim(), "allowed.txt");
    assert!(link.exists());
    remove_dir_link(&link);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn refuses_merge_that_redirects_scoped_edit_outside_authorized_path() {
    let f = GitFixture::new("st3-merge-scope").await;
    let run = RunIntegration::open(&f.workspace, "merge-scope").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let rename = f.child("rename", None).await;
    let edit = f.child("edit", None).await;
    git(&rename.execution_path, &["mv", "base.txt", "renamed.txt"]).await.unwrap();
    std::fs::write(edit.execution_path.join("base.txt"), "original\nadditional line\n").unwrap();

    let sha = run.stage(&rename, &f.initial, Some(&["base.txt".into(), "renamed.txt".into()]), None).await.unwrap().sha;
    let err = run.stage(&edit, &f.initial, Some(&["base.txt".into()]), None).await.unwrap_err().to_string();
    assert!(err.contains("超出了写入范围"), "{err}");
    assert_eq!(run.source_ref().await, sha);
    assert!(is_clean(&run.execution_path).await.unwrap());
    assert_eq!(git(&run.execution_path, &["show", &format!("{sha}:renamed.txt")]).await.unwrap(), "original\n");
    assert_eq!(checked_out(&run.execution_path.join("renamed.txt")), "original\n");
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn preserves_previous_candidate_after_conflict_and_integrates_another_child() {
    let f = GitFixture::new("st3-conflict").await;
    let run = RunIntegration::open(&f.workspace, "conflict").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let first = f.child("first", None).await;
    let second = f.child("second", None).await;
    let third = f.child("third", None).await;
    std::fs::write(first.execution_path.join("base.txt"), "first\n").unwrap();
    std::fs::write(second.execution_path.join("base.txt"), "second\n").unwrap();
    std::fs::write(third.execution_path.join("third.txt"), "third\n").unwrap();

    let sha = run.stage(&first, &f.initial, None, None).await.unwrap().sha;
    let err = run.stage(&second, &f.initial, None, None).await.unwrap_err().to_string().to_lowercase();
    assert!(err.contains("merge") || err.contains("conflict"), "{err}");
    assert_eq!(run.source_ref().await, sha);
    assert!(is_clean(&run.execution_path).await.unwrap());
    assert!(!run.stage(&third, &f.initial, None, None).await.unwrap().files.is_empty());
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn explicit_base_worktree_uses_exact_sha_without_ambient_setup_or_fallback() {
    let f = GitFixture::new("st3-explicit-base").await;
    let (run, _guard, sha) = f.candidate_with_change("explicit-base").await;
    let data = util::test_dir("st3-explicit-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = worktree::Worktrees::new(&data);

    // 1. Exact explicit base SHA instead of workspace HEAD.
    let ctx = trees.prepare(&db, &f.workspace, "s1", "dependent", Some(&sha)).await.unwrap();
    assert_eq!(ctx.base_commit.as_deref(), Some(sha.as_str()));
    assert_eq!(head(&ctx.execution_path).await.unwrap(), sha);
    assert_eq!(git(&ctx.execution_path, &["show", &format!("{sha}:new.txt")]).await.unwrap(), "candidate\n");
    assert_eq!(checked_out(&ctx.execution_path.join("new.txt")), "candidate\n");
    assert_eq!(head(&f.workspace).await.unwrap(), f.initial);
    trees.cleanup(&ctx).await;

    // 2. No ambient setup commands or workspace node_modules linking for an explicit base.
    std::fs::create_dir_all(f.workspace.join("node_modules")).unwrap();
    std::fs::write(f.workspace.join(".agentoffice.json"), r#"{"worktree":{"setupCommands":["touch ambient-setup-ran"]}}"#).unwrap();
    let ctx2 = trees.prepare(&db, &f.workspace, "s1", "no-ambient", Some(&f.initial)).await.unwrap();
    assert!(!ctx2.execution_path.join("node_modules").exists());
    assert!(!ctx2.execution_path.join("ambient-setup-ran").exists());
    trees.cleanup(&ctx2).await;

    // 3. No fallback to original workspace when explicit base is invalid or path is not git.
    assert!(trees.prepare(&db, &f.workspace, "s1", "bad-base", Some("invalid-ref")).await.is_err());
    let non_git = util::test_dir("st3-not-git");
    assert!(trees.prepare(&db, &non_git, "s1", "not-git", Some(&f.initial)).await.is_err());
    assert_eq!(head(&f.workspace).await.unwrap(), f.initial);
    assert!(git(&f.workspace, &["branch", "--list", "agentoffice/bad-base"]).await.unwrap().trim().is_empty());

    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn reconnect_preserves_registered_candidate_and_distinguishes_advanced_target() {
    let f = GitFixture::new("st3-reconnect").await;
    let (orig_run, _guard, base, _child) = f.open_recovery("reconnect").await;
    let candidate_sha = commit_file(&orig_run.execution_path, "result", "delivered").await;
    let before_list = git(&f.workspace, &["worktree", "list", "--porcelain"]).await.unwrap();

    let run = RunIntegration::reconnect(&base, &orig_run.execution_path, &orig_run.candidate_branch, &candidate_sha).await.unwrap();
    assert_eq!(run.source_ref().await, candidate_sha);
    run.assert_ready().await.unwrap();
    assert_eq!(check_target(&base).await.unwrap(), f.initial);
    assert_eq!(git(&f.workspace, &["worktree", "list", "--porcelain"]).await.unwrap(), before_list);

    git(&f.workspace, &["merge", "--ff-only", &candidate_sha]).await.unwrap();
    assert_eq!(check_target(&base).await.unwrap(), candidate_sha);
    assert!(run.assert_ready().await.is_err());
    assert_eq!(head(&f.workspace).await.unwrap(), candidate_sha);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn target_resolution_accepts_filesystem_aliases_of_registered_workspace() {
    let f = GitFixture::new("st3-alias").await;
    let (orig_run, _guard, base, _child) = f.open_recovery("alias").await;
    let alias = orig_run.scratch.join("target");
    link_dir(&alias, &f.workspace);
    let aliased = Base { workspace: text(&alias), ..base.clone() };

    assert_eq!(check_target(&aliased).await.unwrap(), f.initial);
    let recovered = RunIntegration::reconnect(&aliased, &orig_run.execution_path, &orig_run.candidate_branch, &f.initial).await.unwrap();
    assert_eq!(recovered.workspace, f.workspace);
    recovered.assert_ready().await.unwrap();
    assert!(inspect_attempt(&Answers::never_reused(), &aliased, &f.workspace, "main", &f.initial).await.is_err());

    remove_dir_link(&alias);
    recovered.close(false).await.unwrap();
}

#[tokio::test]
async fn target_checks_reject_different_repo_branch_or_dirty_workspace() {
    let f = GitFixture::new("st3-target-checks").await;
    let (run, _guard, base, _child) = f.open_recovery("target-checks").await;

    let bad_repo = Base { repository: text(&f.workspace), ..base.clone() };
    assert!(check_target(&bad_repo).await.is_err());

    git(&f.workspace, &["switch", "-c", "alternate"]).await.unwrap();
    assert!(check_target(&base).await.is_err());
    git(&f.workspace, &["switch", "main"]).await.unwrap();

    std::fs::write(f.workspace.join("user"), "keep").unwrap();
    assert!(check_target(&base).await.is_err());
    assert!(run.assert_ready().await.is_err());
    assert_eq!(std::fs::read_to_string(f.workspace.join("user")).unwrap(), "keep");
    assert_eq!(git(&f.workspace, &["status", "--porcelain"]).await.unwrap().trim(), "?? user");
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn reconnect_rejects_substituted_paths_branches_history_and_dirty_or_missing_candidates() {
    let f = GitFixture::new("st3-reconnect-reject").await;
    let (run, _guard, base, child) = f.open_recovery("reconnect-reject").await;
    let alias = run.scratch.join("alias");
    link_dir(&alias, &run.execution_path);
    let unrelated = commit_file(&child, "other", "child").await;

    // 8 substituted parameter combinations must all be rejected.
    assert!(RunIntegration::reconnect(&base, &alias, &run.candidate_branch, &f.initial).await.is_err());
    assert!(RunIntegration::reconnect(&base, &child, &run.candidate_branch, &f.initial).await.is_err());
    assert!(RunIntegration::reconnect(&base, &run.execution_path, "agentoffice/task", &f.initial).await.is_err());
    assert!(RunIntegration::reconnect(&base, &f.workspace, "main", &f.initial).await.is_err());
    assert!(
        RunIntegration::reconnect(
            &Base { repository: text(&child), ..base.clone() },
            &run.execution_path,
            &run.candidate_branch,
            &f.initial
        )
        .await
        .is_err()
    );
    assert!(RunIntegration::reconnect(&base, &run.execution_path, &run.candidate_branch, &unrelated).await.is_err());
    assert!(
        RunIntegration::reconnect(
            &Base { original_sha: unrelated.clone(), ..base.clone() },
            &run.execution_path,
            &run.candidate_branch,
            &f.initial
        )
        .await
        .is_err()
    );
    assert!(
        RunIntegration::reconnect(
            &Base { original_sha: "HEAD".into(), ..base.clone() },
            &run.execution_path,
            &run.candidate_branch,
            &f.initial
        )
        .await
        .is_err()
    );
    remove_dir_link(&alias);

    // Dirty candidate rejected without touching unsaved file.
    std::fs::write(run.execution_path.join("unsaved"), "hold").unwrap();
    assert!(RunIntegration::reconnect(&base, &run.execution_path, &run.candidate_branch, &f.initial).await.is_err());
    assert!(run.assert_ready().await.is_err());
    assert_eq!(std::fs::read_to_string(run.execution_path.join("unsaved")).unwrap(), "hold");
    std::fs::remove_file(run.execution_path.join("unsaved")).unwrap();

    // Removed candidate rejected.
    git(&f.workspace, &["worktree", "remove", &text(&run.execution_path)]).await.unwrap();
    assert!(RunIntegration::reconnect(&base, &run.execution_path, &run.candidate_branch, &f.initial).await.is_err());
    assert!(!run.execution_path.exists());
}

#[tokio::test]
async fn replaced_worktree_directory_cannot_inherit_registration_through_link() {
    let f = GitFixture::new("st3-replaced-dir").await;
    let (run, _guard, base, _child) = f.open_recovery("replaced-dir").await;
    let moved = run.scratch.join("moved");
    std::fs::rename(&run.execution_path, &moved).unwrap();
    link_dir(&run.execution_path, &moved);

    assert!(RunIntegration::reconnect(&base, &run.execution_path, &run.candidate_branch, &f.initial).await.is_err());
    assert!(run.assert_ready().await.is_err());
    assert_eq!(checked_out(&moved.join("base.txt")), "original\n");
    remove_dir_link(&run.execution_path);
}

#[tokio::test]
async fn verify_delivery_distinguishes_parallel_merges_and_rejects_changed_or_restored_files() {
    let f = GitFixture::new("st3-verify-parallel").await;
    let (orig_run, _guard, base, child) = f.open_recovery("verify-parallel").await;
    let first = commit_file(&orig_run.execution_path, "one", "first").await;
    let second = commit_file(&child, "two", "second").await;
    git(&orig_run.execution_path, &["merge", "--no-ff", "--no-edit", &second]).await.unwrap();
    let merged = head(&orig_run.execution_path).await.unwrap();

    let run = RunIntegration::reconnect(&base, &orig_run.execution_path, &orig_run.candidate_branch, &merged).await.unwrap();
    assert_eq!(
        run.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &first, Some(&["one".into()])).await.unwrap(),
        ["one"]
    );
    assert_eq!(run.verify_delivery(&Answers::never_reused(), &f.initial, &first, &merged, Some(&["two".into()])).await.unwrap(), ["two"]);
    assert!(run.verify_delivery(&Answers::never_reused(), &f.initial, &first, &first, Some(&[])).await.unwrap().is_empty());
    assert!(run.verify_delivery(&Answers::never_reused(), &first, &f.initial, &first, None).await.is_err());
    assert!(run.verify_delivery(&Answers::never_reused(), &f.initial, &merged, &first, None).await.is_err());
    assert!(run.verify_delivery(&Answers::never_reused(), &f.initial, &first, &merged, Some(&["one".into()])).await.is_err());
    assert!(run.verify_delivery(&Answers::never_reused(), "HEAD", &first, &merged, None).await.is_err());

    // Later integration overwrites `one`.
    let changed = commit_file(&orig_run.execution_path, "one", "overwritten").await;
    let edited = RunIntegration::reconnect(&base, &orig_run.execution_path, &orig_run.candidate_branch, &changed).await.unwrap();
    assert_eq!(
        edited.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &first, None).await.unwrap_err(),
        GitError::DeliveryChanged(vec!["one".into()])
    );
    let scope_err =
        edited.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &first, Some(&["two".into()])).await.unwrap_err();
    assert_eq!(scope_err, GitError::OutOfScope { files: vec!["one".into()], merging: None });

    // Restoring `one` to its original bytes still counts as modified after delivery.
    let restored = commit_file(&orig_run.execution_path, "one", "first").await;
    let recovered = RunIntegration::reconnect(&base, &orig_run.execution_path, &orig_run.candidate_branch, &restored).await.unwrap();
    assert!(matches!(
        recovered.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &first, None).await.unwrap_err(),
        GitError::DeliveryChanged(_)
    ));
    assert_eq!(recovered.verify_delivery(&Answers::never_reused(), &f.initial, &first, &merged, None).await.unwrap(), ["two"]);
    recovered.close(false).await.unwrap();
}

#[tokio::test]
async fn merge_discarding_side_branch_cannot_prove_delivery_from_history() {
    let f = GitFixture::new("st3-discard-side").await;
    let (orig_run, _guard, base, child) = f.open_recovery("discard-side").await;
    let discarded = commit_file(&child, "lost", "unpublished").await;
    git(&orig_run.execution_path, &["merge", "--no-ff", "-s", "ours", "--no-edit", &discarded]).await.unwrap();
    let candidate_sha = head(&orig_run.execution_path).await.unwrap();

    let run = RunIntegration::reconnect(&base, &orig_run.execution_path, &orig_run.candidate_branch, &candidate_sha).await.unwrap();
    assert!(run.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &discarded, Some(&["lost".into()])).await.is_err());
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn verify_delivery_rejects_hidden_scope_violations_and_commits_outside_history() {
    let f = GitFixture::new("st3-hidden-scope").await;
    let (orig_run, _guard, base, child) = f.open_recovery("hidden-scope").await;
    let other = commit_file(&child, "allowed", "foreign").await;
    commit_file(&orig_run.execution_path, "outside", "temporary").await;
    git(&orig_run.execution_path, &["rm", "-q", "outside"]).await.unwrap();
    let after = commit_file(&orig_run.execution_path, "allowed", "good").await;

    let run = RunIntegration::reconnect(&base, &orig_run.execution_path, &orig_run.candidate_branch, &after).await.unwrap();
    assert!(run.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &after, Some(&["allowed".into()])).await.is_err());
    assert!(run.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &other, None).await.is_err());
    assert!(run.verify_delivery(&Answers::never_reused(), &f.initial, &f.initial, &after, Some(&["../allowed".into()])).await.is_err());
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn inspect_attempt_lists_four_change_kinds_without_staging_them() {
    let f = GitFixture::new("st3-inspect-kinds").await;
    let (orig_run, _guard, base, child) = f.open_recovery("inspect-kinds").await;

    let (initial_files, _) = inspect_attempt(&Answers::never_reused(), &base, &child, "agentoffice/task", &f.initial).await.unwrap();
    assert!(initial_files.is_empty());

    commit_file(&child, "saved", "commit").await;
    git(&child, &["mv", "base.txt", "moved"]).await.unwrap();
    std::fs::write(child.join("moved"), "edited").unwrap();
    std::fs::write(child.join("untracked file"), "new").unwrap();
    let status_before = git(&child, &["status", "--porcelain"]).await.unwrap();

    let (mut files, _) = inspect_attempt(&Answers::never_reused(), &base, &child, "agentoffice/task", &f.initial).await.unwrap();
    files.sort();
    assert_eq!(files, ["base.txt", "moved", "saved", "untracked file"]);
    assert_eq!(git(&child, &["status", "--porcelain"]).await.unwrap(), status_before);

    let other_history = commit_file(&orig_run.execution_path, "other", "different history").await;
    assert!(inspect_attempt(&Answers::never_reused(), &base, &child, "agentoffice/task", &other_history).await.is_err());
    assert!(inspect_attempt(&Answers::never_reused(), &base, &child, "agentoffice/task", "HEAD").await.is_err());
    assert!(inspect_attempt(&Answers::never_reused(), &base, &child, "wrong", &f.initial).await.is_err());
    assert!(inspect_attempt(&Answers::never_reused(), &base, &f.workspace, "main", &f.initial).await.is_err());
    let moved_run = RunIntegration::reconnect(&base, &orig_run.execution_path, &orig_run.candidate_branch, &other_history).await.unwrap();
    moved_run.close(false).await.unwrap();
}

#[tokio::test]
async fn inspect_attempt_previews_limit_tracked_diffs_and_omit_untracked_contents() {
    let f = GitFixture::new("st3-inspect-preview").await;
    let (orig_run, _guard, base, child) = f.open_recovery("inspect-preview").await;

    commit_file(&child, "saved", "committed").await;
    std::fs::write(child.join("base.txt"), "editing").unwrap();
    std::fs::write(child.join("local"), "private bytes").unwrap();

    assert!(inspect_attempt(&Answers::never_reused(), &base, &child, "wrong", &f.initial).await.is_err());
    let (_, preview) = inspect_attempt(&Answers::never_reused(), &base, &child, "agentoffice/task", &f.initial).await.unwrap();
    assert!(preview.contains("+committed"), "{preview}");
    assert!(preview.contains("+editing"), "{preview}");
    assert!(preview.contains("local"), "{preview}");
    assert!(!preview.contains("private bytes"), "{preview}");

    std::fs::write(child.join("base.txt"), "长".repeat(4000)).unwrap();
    let (_, big_preview) = inspect_attempt(&Answers::never_reused(), &base, &child, "agentoffice/task", &f.initial).await.unwrap();
    assert!(big_preview.len() <= PREVIEW_BYTES, "len={}", big_preview.len());
    assert!(big_preview.contains("本地"), "{big_preview}");
    assert!(!big_preview.contains('长'), "{big_preview}");
    orig_run.close(false).await.unwrap();
}

#[tokio::test]
async fn stage_records_actual_before_and_after_in_queue_including_no_changes() {
    let f = GitFixture::new("st3-stage-queue").await;
    let run = RunIntegration::open(&f.workspace, "stage-queue").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let changed = f.child("changed", None).await;
    let empty = f.child("empty", None).await;
    std::fs::write(changed.execution_path.join("new"), "delivered").unwrap();

    let (r1, r2) = tokio::join!(run.stage(&changed, &f.initial, None, None), run.stage(&empty, &f.initial, None, None));
    let s1 = r1.unwrap();
    let s2 = r2.unwrap();
    assert_ne!(s1.sha, f.initial);
    assert_eq!(s1.before, f.initial);
    assert_eq!(s1.files, ["new"]);
    assert!(s2.files.is_empty());
    assert_eq!(s2.before, s2.sha);
    assert!(s2.sha == f.initial || s2.sha == s1.sha);
    assert_eq!(run.source_ref().await, s1.sha);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn verify_landing_rejects_draft_baseline_diverged_target_and_accepts_exact_ff() {
    let f = GitFixture::new("st3-verify-landing").await;
    let (run, _guard, sha) = f.candidate_with_change("verify-landing").await;
    let base = Base {
        workspace: text(&f.workspace),
        repository: run.repository.clone(),
        original_branch: run.original_branch.clone(),
        original_sha: f.initial.clone(),
    };

    // 1. Uncommitted draft: target_head still sees baseline (AWAITING_MERGE, not drift),
    //    while verify_landing refuses and leaves draft untouched.
    let draft = f.workspace.join("draft.txt");
    std::fs::write(&draft, "未保存\n").unwrap();
    assert_eq!(target_head(&base).await.unwrap(), f.initial);
    let err = verify_landing(&base, &sha).await.unwrap_err().to_string();
    assert!(err.contains("没提交的改动"), "{err}");
    assert_eq!(std::fs::read_to_string(&draft).unwrap(), "未保存\n");
    std::fs::remove_file(&draft).unwrap();

    // 2. Clean workspace still at baseline: refused with 基线.
    let err = verify_landing(&base, &sha).await.unwrap_err().to_string();
    assert!(err.contains("基线"), "{err}");

    // 3. Target moved to a different commit (e.g. squash merge): refused with 目标提交已变化.
    git(&f.workspace, &["commit", "--allow-empty", "-qm", "squashed"]).await.unwrap();
    let err = verify_landing(&base, &sha).await.unwrap_err().to_string();
    assert!(err.contains("目标提交已变化"), "{err}");

    // 4. Switched branch: refused, whatever that branch has.
    git(&f.workspace, &["switch", "-c", "other-branch"]).await.unwrap();
    let err = verify_landing(&base, &sha).await.unwrap_err().to_string();
    assert!(err.contains("和恢复记录对不上"), "{err}");
    git(&f.workspace, &["switch", "main"]).await.unwrap();
    git(&f.workspace, &["reset", "--hard", &f.initial]).await.unwrap();

    // 5. Exact manual fast-forward: accepted!
    git(&f.workspace, &["merge", "--ff-only", &sha]).await.unwrap();
    verify_landing(&base, &sha).await.unwrap();
    run.close(false).await.unwrap();
}

// TS: run-integration.test.ts — refuses publication after the target branch has advanced
#[tokio::test]
async fn refuses_publication_after_target_branch_has_advanced() {
    let f = GitFixture::new("mt2a-publish-advanced").await;
    let (run, _guard, sha) = f.candidate_with_change("publish-advanced").await;
    assert_ne!(sha, f.initial);

    git(&f.workspace, &["commit", "--allow-empty", "-qm", "advanced"]).await.unwrap();
    let advanced = head(&f.workspace).await.unwrap();
    assert_ne!(advanced, f.initial);

    let (merged, note) = run.publish(&sha).await;
    assert!(!merged, "publish must refuse when target branch advanced");
    let reason = note.expect("refusal must include a reason");
    assert!(reason.contains("换了分支或者又有了新的提交"), "{reason}");
    assert_eq!(head(&f.workspace).await.unwrap(), advanced);

    run.close(false).await.unwrap();
}

// TS: run-integration-recovery.test.ts — stage records the actual before and after inside the queue, including no changes
#[tokio::test]
async fn stage_queue_records_deterministic_before_and_after_including_no_changes() {
    let f = GitFixture::new("mt2a-stage-queue").await;
    let run = RunIntegration::open(&f.workspace, "stage-queue").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let changed = f.child("changed", None).await;
    let empty = f.child("empty", None).await;
    std::fs::write(changed.execution_path.join("new"), "delivered").unwrap();

    // First stage acquires the tokio::sync::Mutex synchronously on initial poll, so the second
    // waits in FIFO order and observes the first stage's commit as its before/after.
    let (r1, r2) = tokio::join!(run.stage(&changed, &f.initial, None, None), run.stage(&empty, &f.initial, None, None));
    let s1 = r1.unwrap();
    let s2 = r2.unwrap();
    assert_eq!(s1.before, f.initial);
    assert_ne!(s1.sha, f.initial);
    assert_eq!(s1.files, ["new"]);
    assert_eq!(s2.before, s1.sha);
    assert_eq!(s2.sha, s1.sha);
    assert!(s2.files.is_empty());
    assert_eq!(run.source_ref().await, s1.sha);

    run.close(false).await.unwrap();
}

// TS: git-paths.test.ts — Windows path spellings from Git and Node compare equal / different Windows directories stay different
// Note: 8.3 short names resolve to the same directory via realpath in Rust (intentional difference from TS, tracked in parity).
#[cfg(windows)]
#[test]
fn windows_path_spellings_compare_equal_and_distinct_dirs_differ() {
    let root = util::test_dir("mt2a-git-paths");
    let repo_dir = root.join("Repo");
    let repo2_dir = root.join("Repo2");
    let sub_dir = repo_dir.join("sub");
    std::fs::create_dir_all(&sub_dir).unwrap();
    std::fs::create_dir_all(&repo2_dir).unwrap();

    let real = realpath(&repo_dir).unwrap();
    let real_str = text(&real);
    let mut chars = real_str.chars();
    let first = chars.next().unwrap().to_ascii_lowercase();
    let lower_slash = format!("{first}{}", chars.as_str().replace('\\', "/"));
    let with_trailing = format!("{lower_slash}/");

    assert!(same_path(&lower_slash, &real), "lowercase drive + forward slashes should match: {lower_slash}");
    assert!(same_path(&with_trailing, &real), "trailing slash should match: {with_trailing}");
    assert!(!same_path(&text(&repo2_dir), &real), "different sibling directory must not match");
    assert!(!same_path(&text(&sub_dir), &real), "subdirectory must not match parent");
}

// TS: git-paths.test.ts — Windows path spellings from Git and Node compare equal / different Windows directories stay different
#[test]
fn same_path_returns_false_for_missing_paths() {
    let root = util::test_dir("mt2a-git-paths-missing");
    let existing = realpath(&root).unwrap();
    let missing = root.join("does-not-exist");
    assert!(!same_path(&text(&missing), &existing));
}

// TS: delivery-drills.test.ts — 接续演练 draft-tracked / 压力 · 重启后保留草稿并手工快进
#[tokio::test]
async fn tracked_file_draft_blocks_landing_and_publish_and_preserves_bytes() {
    let f = GitFixture::new("mt2a-draft-tracked").await;
    let (run, _guard, sha) = f.candidate_with_change("draft-tracked").await;
    let base = Base {
        workspace: text(&f.workspace),
        repository: run.repository.clone(),
        original_branch: run.original_branch.clone(),
        original_sha: f.initial.clone(),
    };

    let tracked = f.workspace.join("base.txt");
    let bytes = b"line1 \r\nline2\t\nend  \r\n";
    std::fs::write(&tracked, bytes).unwrap();

    let err = verify_landing(&base, &sha).await.unwrap_err().to_string();
    assert!(err.contains("没提交的改动"), "{err}");
    assert_eq!(std::fs::read(&tracked).unwrap(), bytes);

    let (merged, note) = run.publish(&sha).await;
    assert!(!merged);
    assert!(note.unwrap_or_default().contains("没提交的改动"));
    assert_eq!(std::fs::read(&tracked).unwrap(), bytes);

    run.close(false).await.unwrap();
}

// ---------------------------------------------------------------------------
// One check of a run: what it may reuse of Git's answers, and what it may not.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_work_tree_and_a_set_of_commits_take_one_command_each() {
    use worktree::started::during;
    let f = GitFixture::new("rc2a-one").await;
    // The settings of this computer are not what is counted here.
    let none = util::test_dir("rc2a-one-settings");
    std::fs::write(none.join("none"), "").unwrap();
    let anew = || anew().under(&none.join("none"));
    let second = commit_file(&f.workspace, "second.txt", "2").await;
    let third = commit_file(&f.workspace, "third.txt", "3").await;

    let (at, asked) = during(standing(&anew(), &f.workspace)).await;
    let at = at.unwrap();
    assert_eq!((at.branch.as_str(), &at.sha, asked.len()), ("refs/heads/main", &third, 1));
    assert_eq!(at.repository, text(&realpath(&f.workspace.join(".git")).unwrap()));
    let shas = [f.initial.as_str(), &third, &second, &third];
    let (checked, asked) = during(assert_commits(&anew(), &f.workspace, &shas)).await;
    assert_eq!((checked, asked.len()), (Ok(()), 1));

    // Within one check only what is not known yet is asked for, and a refusal is asked again.
    let answers = Answers::of_one_check(GIT_TIME_LIMIT).under(&none.join("none"));
    assert_commits(&answers, &f.workspace, &[&f.initial, &second]).await.unwrap();
    let (checked, asked) = during(assert_commits(&answers, &f.workspace, &shas)).await;
    assert_eq!((checked, asked), (Ok(()), vec![(f.workspace.clone(), vec!["rev-parse".to_string(), format!("{third}^{{commit}}")])]));
    for _ in 0..2 {
        let (checked, asked) = during(assert_commits(&answers, &f.workspace, &[&f.initial, &"1".repeat(40)])).await;
        // The second one prints which of them is missing.
        assert_eq!((checked.is_err(), asked.len()), (true, 2));
        // That it is not below is asked from both sides.
        let (checked, asked) = during(assert_ancestor(&answers, &f.workspace, &third, &f.initial)).await;
        assert_eq!((checked.is_err(), asked.len()), (true, 2));
    }
}

/// Settings that make Git warn at every command cost one question more beside a "no", to know the warning by, and
/// none beside a "yes".
#[tokio::test]
async fn a_warning_at_every_command_costs_one_question_beside_a_no() {
    use worktree::started::during;
    let f = GitFixture::new("rc2a-warned").await;
    let settings = util::test_dir("rc2a-warned-settings");
    std::fs::write(settings.join("none"), "").unwrap();
    std::fs::write(settings.join("warns"), "[core]\n\tfsyncMethod = no-such-method\n").unwrap();
    let tree = git(&f.workspace, &["rev-parse", "HEAD^{tree}"]).await.unwrap().trim().to_string();
    for (shas, refused) in [(vec![f.initial.as_str()], false), (vec![&f.initial, &tree], true)] {
        let quiet = anew().under(&settings.join("none"));
        let (told, mut asked) = during(assert_commits(&quiet, &f.workspace, &shas)).await;
        assert_eq!(told.is_err(), refused);
        let warned = anew().under(&settings.join("warns"));
        let (same, with_warning) = during(assert_commits(&warned, &f.workspace, &shas)).await;
        assert_eq!(same, told);
        if refused {
            asked.push((
                f.workspace.clone(),
                ["rev-parse", "--git-dir", "--git-path", "objects/info/alternates"].map(String::from).to_vec(),
            ));
        }
        assert_eq!(with_warning, asked);
    }
}

/// A refusal is looked into one question at a time; a silent git is not waited for again.
#[tokio::test]
async fn only_a_refusal_with_a_reason_is_looked_into() {
    use crate::process::pretend::{End, in_dir, pretend};
    use worktree::started::during;
    let f = GitFixture::new("rc2a-silent").await;
    let silence = pretend(End::TimedOut, in_dir(&f.workspace, &["rev-parse"]));
    let (at, asked) = during(standing(&anew(), &f.workspace)).await;
    assert_eq!((at.err(), asked.len()), (Some(GitError::NoAnswer(Ended::TimedOut.into())), 1), "{asked:?}");
    drop(silence);
    git(&f.workspace, &["checkout", "-q", "--detach"]).await.unwrap();
    let (at, asked) = during(standing(&anew(), &f.workspace)).await;
    assert_eq!((at.err(), asked.len()), (Some(GitError::Failed("项目没有停在分支上".into())), 1), "{asked:?}");
}

#[tokio::test]
async fn an_earlier_list_of_work_trees_confirms_but_does_not_refuse() {
    let f = GitFixture::new("rc2a-list").await;
    let (run, _guard, base, child) = f.open_recovery("list").await;
    let answers = Answers::of_one_check(GIT_TIME_LIMIT);
    check_target_in(&answers, &base).await.unwrap();
    // The member's work tree gets a commit while the run is being checked.
    commit_file(&child, "done.txt", "done").await;
    let (files, _) = inspect_attempt(&answers, &base, &child, "agentoffice/task", &f.initial).await.unwrap();
    assert_eq!(files, ["done.txt"]);
    // Unregistered it is refused, though its folder still says the same.
    let wrong = inspect_attempt(&answers, &base, &child, "agentoffice/other", &f.initial).await.unwrap_err();
    assert!(wrong.to_string().contains("和恢复记录对不上"), "{wrong}");
    git(&f.workspace, &["worktree", "remove", &text(&child)]).await.unwrap();
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn a_candidate_taken_over_in_a_check_keeps_none_of_its_answers() {
    let f = GitFixture::new("rc2a-fresh").await;
    let (run, _guard, sha) = f.candidate_with_change("fresh").await;
    let base = run.base();
    let answers = Answers::of_one_check(GIT_TIME_LIMIT);
    let again = RunIntegration::reconnect_in(&answers, &base, &run.execution_path, &run.candidate_branch, &sha).await.unwrap();
    again.assert_ready().await.unwrap();
    std::fs::write(f.workspace.join("draft.txt"), "x").unwrap();
    assert!(again.assert_ready().await.unwrap_err().to_string().contains("没提交的改动"));
    std::fs::remove_file(f.workspace.join("draft.txt")).unwrap();
    std::fs::write(run.execution_path.join("draft.txt"), "x").unwrap();
    assert!(again.assert_ready().await.unwrap_err().to_string().contains("上次收进成果以后又变过了"));
    // A delivery is not believed while the candidate it is in has changed.
    let refused = again.verify_delivery(&Answers::of_one_check(GIT_TIME_LIMIT), &f.initial, &f.initial, &sha, None).await.unwrap_err();
    assert!(refused.to_string().contains("上次收进成果以后又变过了"), "{refused}");
    std::fs::remove_file(run.execution_path.join("draft.txt")).unwrap();
    run.close(false).await.unwrap();
}

// In words, with the file named, and `a.` never taken for the `a` beside it.
#[cfg(windows)]
#[tokio::test]
async fn a_name_windows_cannot_use_is_told_in_words() {
    let ws = repo().await;
    let run = RunIntegration::open(&ws, "run_n").await.unwrap();
    let base = run.source_ref().await;
    let data = util::test_dir("git-run-names");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let child = worktree::Worktrees::new(&data).prepare(&db, &ws, "s1", "t1", Some(&base)).await.unwrap();
    let exact = std::fs::canonicalize(&child.execution_path).unwrap();
    std::fs::write(exact.join("a"), "a\n").unwrap();
    for name in ["aux.txt", "a."] {
        std::fs::write(exact.join(name), "x\n").unwrap();
        let said = run.stage(&child, &base, None, None).await.unwrap_err().to_string();
        assert!(said.contains(&format!("“{name}”")) && said.contains("没有收进来") && !said.contains("error:"), "{said}");
        std::fs::remove_file(exact.join(name)).unwrap();
    }
    assert_eq!(run.stage(&child, &base, None, None).await.unwrap().files, ["a"]);
    run.close(false).await.unwrap();
    db.close();
    let _ = std::fs::remove_dir_all(&ws);
}

/// A question that failed is not an answer: not clean, and asked again.
#[tokio::test]
async fn a_status_that_failed_is_never_clean() {
    let f = GitFixture::new("rc2a-status").await;
    let (run, _guard, _) = f.candidate_with_change("status").await;
    let index = f.workspace.join(".git").join("index");
    let good = std::fs::read(&index).unwrap();
    std::fs::write(&index, "broken").unwrap();
    let base = run.base();
    let answers = Answers::of_one_check(GIT_TIME_LIMIT);
    for _ in 0..2 {
        let refused = check_target_in(&answers, &base).await.unwrap_err();
        assert!(matches!(&refused, GitError::NoAnswer(no) if no.ended == Ended::Exited), "{refused:?}");
        assert_eq!(before::check_target(&base).await.unwrap_err(), refused);
        assert!(anew().status(&f.workspace).await.is_err());
    }
    std::fs::write(&index, good).unwrap();
    assert_eq!(check_target_in(&answers, &base).await.unwrap(), f.initial);
    run.close(false).await.unwrap();
}

#[tokio::test]
async fn every_one_of_several_commits_is_looked_at() {
    let f = GitFixture::new("rc2a-commits").await;
    let ws = &f.workspace;
    let two = commit_file(ws, "two.txt", "2").await;
    let print = async |args: &[&str]| git(ws, args).await.unwrap().trim().to_string();
    let blob = print(&["hash-object", "-w", "two.txt"]).await;
    let tree = print(&["rev-parse", "HEAD^{tree}"]).await;
    // They are asked for in order: the tag, which names a commit but is none, must not come first.
    let lowest = f.initial.clone().min(two.clone());
    let mut tag = String::new();
    for n in 0.. {
        git(ws, &["tag", "-f", "-a", "-m", &format!("t{n}"), "mark"]).await.unwrap();
        tag = print(&["rev-parse", "mark"]).await;
        if tag > lowest {
            break;
        }
    }
    let missing = "1".repeat(40);
    // A file whose name is the whole question.
    std::fs::write(ws.join(format!("{missing}^{{commit}}")), "x").unwrap();
    let upper = two.to_uppercase();
    let first = f.initial.as_str();
    let cases: [(&[&str], bool); 12] = [
        (&[first, &two], true),
        (&[&two, &two], true),
        (&[], true),
        (&[first, &blob], false),
        (&[&tree, &two], false),
        (&[&two, &tag], false),
        (&[&lowest, &tag], false),
        (&[first, &missing], false),
        (&[first, &missing, &two], false),
        (&[first, &upper], false),
        (&["", &two], false),
        (&[&two, "--all"], false),
    ];
    for (set, all) in cases {
        let kept = Answers::of_one_check(GIT_TIME_LIMIT);
        for answers in [&Answers::never_reused(), &kept, &kept] {
            assert_eq!(assert_commits(answers, ws, set).await.is_ok(), all, "{set:?}");
        }
    }
}

/// All files outside are named, however they came to be outside, and the text names the first as it always did (R7).
#[tokio::test]
async fn every_file_outside_of_the_scope_is_told() {
    let f = GitFixture::new("st3-outside").await;
    let run = RunIntegration::open(&f.workspace, "outside").await.unwrap();
    let _guard = CleanupDir(run.scratch.clone());
    let scope: &[String] = &["src".into()];
    let files = |e: GitError| match e {
        GitError::OutOfScope { files, merging: None } => files,
        e => panic!("{e:?}"),
    };
    // Renamed into the scope: where it was lies outside.
    let moved = f.child("moved", None).await;
    std::fs::create_dir_all(moved.execution_path.join("src")).unwrap();
    git(&moved.execution_path, &["mv", "base.txt", "src/base.txt"]).await.unwrap();
    std::fs::write(moved.execution_path.join("z.txt"), "z\n").unwrap();
    let error = run.stage(&moved, &f.initial, Some(scope), None).await.unwrap_err();
    assert_eq!(error.to_string(), "改动超出了写入范围：\"base.txt\"");
    assert_eq!(files(error), ["base.txt", "z.txt"]);
    // Another repository recorded as a file.
    let module = f.child("module", None).await;
    git(&module.execution_path, &["update-index", "--add", "--cacheinfo", &format!("160000,{},mod", f.initial)]).await.unwrap();
    assert_eq!(files(run.stage(&module, &f.initial, Some(scope), None).await.unwrap_err()), ["mod"]);
    // Nothing allowed is not "no limit", and nothing delivered is within it.
    let none = f.child("none", None).await;
    assert_eq!(run.stage(&none, &f.initial, Some(&[]), None).await.unwrap().files, Vec::<String>::new());
    std::fs::write(none.execution_path.join("one.txt"), "1\n").unwrap();
    assert_eq!(files(run.stage(&none, &f.initial, Some(&[]), None).await.unwrap_err()), ["one.txt"]);
    assert_eq!(run.source_ref().await, f.initial);
    let merging = GitError::OutOfScope { files: vec!["a".into(), "b".into()], merging: Some("mine".into()) };
    assert_eq!(merging.to_string(), "mine 的成果没能收进来：改动超出了写入范围：\"a\"");
    run.close(false).await.unwrap();
}

// ---------------------------------------------------------------------------
// WP3-A: a candidate with something in it that nothing else has is not removed.

/// Everything in `dir` but git's own, byte for byte.
fn files_in(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let (mut all, mut open) = (std::collections::BTreeMap::new(), vec![dir.to_path_buf()]);
    while let Some(next) = open.pop() {
        for entry in std::fs::read_dir(&next).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() {
                open.push(entry.path());
            } else if entry.file_name() != ".git" {
                all.insert(entry.path(), std::fs::read(entry.path()).unwrap());
            }
        }
    }
    all
}

/// What the list of leftovers of a data folder says of `dir` after a start.
async fn leftover_after_a_start(dir: &Path) -> Option<worktree::list::Leftover> {
    use crate::worktree_quarantine::{Quarantine, path_key, tests::test_state};
    let data = util::test_dir("git-run-close-data");
    let state = test_state(&data);
    let trees = worktree::Worktrees::with_quarantine(&data, Quarantine::global());
    worktree::unused::list_on_start(&state, trees, tokio::spawn(async { Ok(vec![]) })).await.unwrap();
    state.db.close();
    let all = worktree::list::List::of(&data).entries().unwrap();
    all.into_iter().find(|one| path_key(&one.path) == path_key(dir))
}

/// Closes `run`, which must leave everything as it is, say so and put the folder on the list. Returns why it is on it.
/// Once `clear` has taken away what was in the way, it goes, and off the list.
async fn stays_on_close(f: &GitFixture, run: &RunIntegration, sha: &str, clear: impl AsyncFnOnce()) -> String {
    let before = files_in(&run.execution_path);
    let err = run.close(false).await.unwrap_err().to_string();
    assert!(err.contains(&run.execution_path.display().to_string()) && err.contains("残留清单里"), "{err}");
    assert_eq!(files_in(&run.execution_path), before);
    assert_eq!(git(&f.workspace, &["rev-parse", &run.candidate_branch]).await.unwrap().trim(), sha);
    let one = leftover_after_a_start(&run.execution_path).await.expect("on the list of leftovers");
    assert_eq!(one.state, worktree::list::State::Left);
    assert_eq!(one.repository.map(|at| realpath(&at).unwrap()), Some(realpath(&f.workspace).unwrap()));
    // Nor is it removed when it is asked for again.
    assert!(run.close(false).await.is_err());
    assert_eq!(files_in(&run.execution_path), before);
    clear().await;
    run.close(false).await.unwrap();
    assert!(!run.scratch.exists());
    assert!(!crate::worktree_quarantine::Quarantine::global().contains(&run.execution_path).await);
    one.why
}

#[tokio::test]
async fn a_candidate_with_an_uncommitted_change_stays_on_close() {
    let f = GitFixture::new("wp3a-changed").await;
    let (run, _guard, sha) = f.candidate_with_change("wp3a-changed").await;
    std::fs::write(run.execution_path.join("new.txt"), b"changed\r\nhere\n").unwrap();
    stays_on_close(&f, &run, &sha, async || {
        git(&run.execution_path, &["checkout", "--", "new.txt"]).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_candidate_with_an_untracked_file_stays_on_close() {
    let f = GitFixture::new("wp3a-untracked").await;
    let (run, _guard, sha) = f.candidate_with_change("wp3a-untracked").await;
    std::fs::create_dir(run.execution_path.join("notes")).unwrap();
    std::fs::write(run.execution_path.join("notes").join("a.txt"), b"only\r\nhere\n").unwrap();
    stays_on_close(&f, &run, &sha, async || std::fs::remove_dir_all(run.execution_path.join("notes")).unwrap()).await;
}

/// Git itself removes such a work tree without a word.
#[tokio::test]
async fn a_candidate_with_only_an_ignored_file_stays_on_close() {
    let f = GitFixture::new("wp3a-ignored").await;
    std::fs::write(f.workspace.join(".git").join("info").join("exclude"), "/kept/\n").unwrap();
    let (run, _guard, sha) = f.candidate_with_change("wp3a-ignored").await;
    std::fs::create_dir(run.execution_path.join("kept")).unwrap();
    std::fs::write(run.execution_path.join("kept").join("a.bin"), b"only\0here\r\n").unwrap();
    assert!(is_clean(&run.execution_path).await.unwrap(), "git status says nothing of it");
    let why = stays_on_close(&f, &run, &sha, async || std::fs::remove_dir_all(run.execution_path.join("kept")).unwrap()).await;
    assert!(why.contains("kept/"), "{why}");
}

/// What cannot be told is not taken for nothing: here the project is on no branch.
#[tokio::test]
async fn a_candidate_that_cannot_be_looked_through_stays_on_close() {
    let f = GitFixture::new("wp3a-unclear").await;
    let (run, _guard, sha) = f.candidate_with_change("wp3a-unclear").await;
    git(&f.workspace, &["checkout", "-q", "--detach"]).await.unwrap();
    let why = stays_on_close(&f, &run, &sha, async || {
        git(&f.workspace, &["checkout", "-q", "main"]).await.unwrap();
    })
    .await;
    assert!(why.contains("没有停在分支上"), "{why}");
}

/// That something is in it, too, does not take the place of the word that a program is.
#[tokio::test]
async fn a_candidate_quarantined_for_another_reason_stays_so_on_close() {
    use crate::worktree_quarantine::{Kind, Quarantine, Target};
    let f = GitFixture::new("wp3a-outsider").await;
    let (run, _guard, _) = f.candidate_with_change("wp3a-outsider").await;
    let (list, data) = (Quarantine::global(), util::test_dir("wp3a-outsider-data"));
    let trees = worktree::Worktrees::with_quarantine(&data, list.clone());
    let target = Target { path: run.execution_path.clone(), workspace_path: f.workspace.clone(), ..Target::default() };
    assert!(trees.quarantine(&target, Kind::Outsider, "有程序在里面", &[]).await);
    let extra = run.execution_path.join("extra.txt");
    std::fs::write(&extra, "x").unwrap();
    assert!(run.close(false).await.is_err());
    std::fs::remove_file(&extra).unwrap();
    assert!(run.close(false).await.unwrap_err().to_string().contains("还有程序在运行"));
    assert!(run.execution_path.exists() && list.contains(&run.execution_path).await);
    list.remove(&run.execution_path).await.unwrap();
}

#[tokio::test]
async fn a_candidate_with_nothing_of_its_own_goes_on_close() {
    let f = GitFixture::new("wp3a-nothing").await;
    let (run, _guard, _) = f.candidate_with_change("wp3a-nothing").await;
    run.close(false).await.unwrap();
    assert!(!run.scratch.exists());
    assert!(git(&f.workspace, &["branch", "--list", &run.candidate_branch]).await.unwrap().trim().is_empty());
    assert!(!crate::worktree_quarantine::Quarantine::global().contains(&run.execution_path).await);
    assert!(leftover_after_a_start(&run.execution_path).await.is_none());
}
