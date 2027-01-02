//! Tests for PERF2-C: read-only git call deduplication, cache invalidation after writes,
//! `status -z` / `diff --raw -z` edge-case parity, and per-round git call upper bound.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use super::git_run::{GitError, RunIntegration};
use super::preflight::preflight;
use super::readback::{Blobs, verify_staged};
use super::review::{self, run_trusted_checks, trusted_commands};
use crate::util;
use crate::worktree::{self, Answers, NoStart, Worktrees, started};

async fn git(cwd: &Path, args: &[&str]) -> String {
    worktree::git(cwd, args).await.printed().unwrap_or_else(|e| panic!("git {args:?} failed: {e}"))
}

async fn make_repo(label: &str) -> util::TestDir {
    let dir = util::test_dir(label);
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["config", "user.email", "test@example.invalid"],
        vec!["config", "user.name", "test"],
        vec!["config", "commit.gpgsign", "false"],
        vec!["config", "core.autocrlf", "false"],
    ] {
        git(&dir, &args).await;
    }
    std::fs::write(dir.join("a.txt"), "alpha\n").unwrap();
    std::fs::write(dir.join("package.json"), r#"{"name":"demo","scripts":{"test":"node -e \"process.exit(0)\""}}"#).unwrap();
    git(&dir, &["add", "."]).await;
    git(&dir, &["commit", "-qm", "init"]).await;
    dir
}

async fn stage_with_parity(run: &RunIntegration, child: &worktree::Context, base: &str, blobs: Option<Blobs>) -> super::git_run::Staged {
    // Compare old 3-command view (`edited` + `indexed` + `untracked`) with new `status().partitioned()`.
    let fresh = Answers::never_reused();
    let cwd = &child.execution_path;
    let old_tracked: BTreeSet<String> =
        fresh.edited(cwd).await.unwrap().into_iter().chain(fresh.indexed(cwd, "HEAD").await.unwrap()).collect();
    let old_untracked: BTreeSet<String> = fresh.untracked(cwd).await.unwrap().into_iter().collect();
    let (new_tracked, new_untracked) = fresh.status(cwd).await.unwrap().partitioned();
    assert_eq!(new_tracked.into_iter().collect::<BTreeSet<_>>(), old_tracked, "tracked set must match edited+indexed");
    assert_eq!(new_untracked.into_iter().collect::<BTreeSet<_>>(), old_untracked, "untracked set must match ls-files --others");
    run.stage(child, base, None, blobs).await.unwrap()
}

#[tokio::test]
async fn contains_self_check_starts_zero_git_processes() {
    let ws = make_repo("perf2c-contains").await;
    let answers = Answers::of_one_check(Duration::from_secs(15));
    let head = answers.head(&ws).await.unwrap();

    let (ok, cmds) = started::during(answers.contains(&ws, &head, &head)).await;
    assert_eq!(ok, Ok(true));
    assert!(cmds.is_empty(), "contains(x, x) on cached Answers must start 0 git processes, got {cmds:?}");

    // Safety-gate Answers::never_reused() must still ask git even when tip == commit.
    let (gate_ok, gate_cmds) = started::during(Answers::never_reused().contains(&ws, &head, &head)).await;
    assert_eq!(gate_ok, Ok(true));
    assert!(!gate_cmds.is_empty(), "Answers::never_reused().contains(x, x) must still ask git");

    // Non-SHA identical string must NOT short-circuit to Ok(true).
    let (bad, bad_cmds) = started::during(answers.contains(&ws, "not-a-sha", "not-a-sha")).await;
    assert!(bad.is_err(), "invalid identical ref must still fail: {bad:?}");
    assert!(!bad_cmds.is_empty(), "invalid identical ref must ask git");

    // Different commits still query git accurately.
    std::fs::write(ws.join("b.txt"), "beta\n").unwrap();
    git(&ws, &["add", "."]).await;
    git(&ws, &["commit", "-qm", "second"]).await;
    answers.clear();
    let second = answers.head(&ws).await.unwrap();
    assert_eq!(answers.contains(&ws, &second, &head).await, Ok(true));
    assert_eq!(answers.contains(&ws, &head, &second).await, Ok(false));
}

#[tokio::test]
async fn target_combines_three_rev_parse_calls_and_preserves_errors() {
    let ws = make_repo("perf2c-target").await;
    let (base, cmds) = started::during(RunIntegration::target(&ws)).await;
    let base = base.unwrap();
    assert_eq!(cmds.len(), 1, "RunIntegration::target on a branch work tree must run 1 rev-parse, got {cmds:?}");
    assert_eq!(base.original_branch, "refs/heads/main");

    // Error paths stay identical: .git storage, unborn repo, plain folder, detached HEAD.
    assert_eq!(RunIntegration::target(&ws.join(".git")).await.unwrap_err(), GitError::NoStart(NoStart::Storage));

    let plain = util::test_dir("perf2c-plain");
    assert_eq!(RunIntegration::target(&plain).await.unwrap_err(), GitError::NoStart(NoStart::NotGit));

    let unborn = util::test_dir("perf2c-unborn");
    git(&unborn, &["init", "-q", "-b", "main"]).await;
    assert_eq!(RunIntegration::target(&unborn).await.unwrap_err(), GitError::NoStart(NoStart::NoCommit));

    git(&ws, &["checkout", "-q", "--detach"]).await;
    assert!(RunIntegration::target(&ws).await.unwrap_err().to_string().contains("没有停在分支上"));
}

#[tokio::test]
async fn answers_cache_hits_on_read_and_reasks_after_write_and_clear() {
    let ws = make_repo("perf2c-cache-inval").await;
    let answers = Answers::of_one_check(Duration::from_secs(15));

    // list()/text() reuse cache within one read-only interval.
    let (first_untracked, cmds1) = started::during(answers.untracked(&ws)).await;
    assert!(first_untracked.unwrap().is_empty());
    assert!(!cmds1.is_empty());
    let (second_untracked, cmds2) = started::during(answers.untracked(&ws)).await;
    assert!(second_untracked.unwrap().is_empty());
    assert!(cmds2.is_empty(), "second untracked() in same Answers must hit cache: {cmds2:?}");

    // Write a new file and clear cache: must re-ask and see the new file.
    std::fs::write(ws.join("fresh.txt"), "new\n").unwrap();
    answers.clear();
    let (after_write, cmds3) = started::during(answers.untracked(&ws)).await;
    assert_eq!(after_write.unwrap(), vec!["fresh.txt".to_string()]);
    assert!(!cmds3.is_empty(), "must re-ask git after clear()");

    // Commit the file, clear cache, verify changed() sees the new commit.
    let before = answers.head(&ws).await.unwrap();
    git(&ws, &["add", "fresh.txt"]).await;
    git(&ws, &["commit", "-qm", "add fresh"]).await;
    answers.clear();
    let after = answers.head(&ws).await.unwrap();
    assert_ne!(before, after);
    let (changed1, c1) = started::during(answers.changed(&ws, &before, &after)).await;
    assert_eq!(changed1.unwrap(), vec!["fresh.txt".to_string()]);
    assert_eq!(c1.len(), 1);
    let (changed2, c2) = started::during(answers.changed(&ws, &before, &after)).await;
    assert_eq!(changed2.unwrap(), vec!["fresh.txt".to_string()]);
    assert!(c2.is_empty(), "second changed() in same Answers must hit cache: {c2:?}");
}

#[tokio::test]
async fn verify_staged_uses_one_raw_diff_and_catches_every_mismatch() {
    let ws = make_repo("perf2c-verify-raw").await;
    let base = Answers::never_reused().head(&ws).await.unwrap();

    let mut blobs = Blobs::new();
    for i in 1..=5 {
        let name = format!("f{i}.txt");
        let content = format!("content {i}\n");
        std::fs::write(ws.join(&name), &content).unwrap();
        let hash = git(&ws, &["hash-object", &name]).await.trim().to_string();
        blobs.insert(name, hash);
    }
    git(&ws, &["add", "."]).await;
    git(&ws, &["commit", "-qm", "five files"]).await;
    let tip = Answers::never_reused().head(&ws).await.unwrap();

    let (ok, cmds) = started::during(verify_staged(&ws, &base, &tip, &blobs)).await;
    assert!(ok.is_ok(), "{ok:?}");
    assert_eq!(cmds.len(), 1, "verify_staged for 5 files must use 1 git diff --raw -z, got {cmds:?}");

    // Tamper one expected blob (last file) to ensure every entry is checked.
    let mut bad_blob = blobs.clone();
    bad_blob.insert("f5.txt".into(), "0".repeat(39) + "1");
    assert_eq!(verify_staged(&ws, &base, &tip, &bad_blob).await.unwrap_err(), GitError::DeliveryChanged(vec!["f5.txt".into()]));

    // Extra unexpected file in commit (missing from blobs).
    let mut fewer = blobs.clone();
    fewer.remove("f3.txt");
    assert!(matches!(verify_staged(&ws, &base, &tip, &fewer).await, Err(GitError::DeliveryChanged(_))));
}

#[tokio::test]
async fn staging_edge_rename_matches_before_and_after() {
    let ws = make_repo("perf2c-edge-ren").await;
    let data = util::test_dir("perf2c-edge-ren-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let run = RunIntegration::open(&ws, "edge_rename").await.unwrap();
    let base = run.source_ref().await;
    let child = trees.prepare(&db, &ws, "s1", "t_ren", Some(&base)).await.unwrap();
    git(&child.execution_path, &["mv", "a.txt", "renamed.txt"]).await;
    let hash = git(&child.execution_path, &["hash-object", "renamed.txt"]).await.trim().to_string();
    let blobs: Blobs = [("a.txt".into(), "deleted".into()), ("renamed.txt".into(), hash)].into();
    let staged = stage_with_parity(&run, &child, &base, Some(blobs)).await;
    let mut files = staged.files.clone();
    files.sort();
    assert_eq!(files, ["a.txt", "renamed.txt"]);
    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn staging_edge_spaces_matches_before_and_after() {
    let ws = make_repo("perf2c-edge-spc").await;
    let data = util::test_dir("perf2c-edge-spc-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let run = RunIntegration::open(&ws, "edge_space").await.unwrap();
    let base = run.source_ref().await;
    let child = trees.prepare(&db, &ws, "s1", "t_spc", Some(&base)).await.unwrap();
    std::fs::create_dir_all(child.execution_path.join("dir with space")).unwrap();
    std::fs::write(child.execution_path.join("dir with space/my file.txt"), "sp\n").unwrap();
    let hash = git(&child.execution_path, &["hash-object", "dir with space/my file.txt"]).await.trim().to_string();
    let blobs: Blobs = [("dir with space/my file.txt".into(), hash)].into();
    let staged = stage_with_parity(&run, &child, &base, Some(blobs)).await;
    assert_eq!(staged.files, ["dir with space/my file.txt"]);
    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn staging_edge_non_ascii_matches_before_and_after() {
    let ws = make_repo("perf2c-edge-uni").await;
    let data = util::test_dir("perf2c-edge-uni-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let run = RunIntegration::open(&ws, "edge_unicode").await.unwrap();
    let base = run.source_ref().await;
    let child = trees.prepare(&db, &ws, "s1", "t_uni", Some(&base)).await.unwrap();
    std::fs::create_dir_all(child.execution_path.join("文档")).unwrap();
    std::fs::write(child.execution_path.join("文档/中文 文件.txt"), "你好\n").unwrap();
    let hash = git(&child.execution_path, &["hash-object", "文档/中文 文件.txt"]).await.trim().to_string();
    let blobs: Blobs = [("文档/中文 文件.txt".into(), hash)].into();
    let staged = stage_with_parity(&run, &child, &base, Some(blobs)).await;
    assert_eq!(staged.files, ["文档/中文 文件.txt"]);
    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn staging_edge_deletion_matches_before_and_after() {
    let ws = make_repo("perf2c-edge-del").await;
    let data = util::test_dir("perf2c-edge-del-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let run = RunIntegration::open(&ws, "edge_del").await.unwrap();
    let base = run.source_ref().await;
    let child = trees.prepare(&db, &ws, "s1", "t_del", Some(&base)).await.unwrap();
    std::fs::remove_file(child.execution_path.join("a.txt")).unwrap();
    let blobs: Blobs = [("a.txt".into(), "deleted".into())].into();
    let staged = stage_with_parity(&run, &child, &base, Some(blobs)).await;
    assert_eq!(staged.files, ["a.txt"]);
    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn staging_edge_mode_only_matches_before_and_after() {
    let ws = make_repo("perf2c-edge-mode").await;
    let data = util::test_dir("perf2c-edge-mode-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let run = RunIntegration::open(&ws, "edge_mode").await.unwrap();
    let base = run.source_ref().await;
    let child = trees.prepare(&db, &ws, "s1", "t_mode", Some(&base)).await.unwrap();
    git(&child.execution_path, &["update-index", "--chmod=+x", "a.txt"]).await;
    let hash = git(&child.execution_path, &["hash-object", "a.txt"]).await.trim().to_string();
    let blobs: Blobs = [("a.txt".into(), hash)].into();
    let staged = stage_with_parity(&run, &child, &base, Some(blobs)).await;
    assert_eq!(staged.files, ["a.txt"]);
    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn staging_edge_symlink_mode_rejected_by_verify_staged() {
    let ws = make_repo("perf2c-edge-link").await;
    let data = util::test_dir("perf2c-edge-link-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    let run = RunIntegration::open(&ws, "edge_link").await.unwrap();
    let base = run.source_ref().await;
    let child = trees.prepare(&db, &ws, "s1", "t_link", Some(&base)).await.unwrap();
    let blob_id = git(&child.execution_path, &["rev-parse", "HEAD:a.txt"]).await.trim().to_string();
    git(&child.execution_path, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob_id},sym.link")]).await;
    git(&child.execution_path, &["commit", "-qm", "add symlink"]).await;
    let tip = Answers::never_reused().head(&child.execution_path).await.unwrap();
    let blobs: Blobs = [("sym.link".into(), blob_id)].into();
    assert_eq!(
        verify_staged(&child.execution_path, &base, &tip, &blobs).await.unwrap_err(),
        GitError::DeliveryChanged(vec!["sym.link".into()])
    );
    run.close(false).await.unwrap();
    db.close();
}

#[tokio::test]
async fn review_checks_reask_after_check_command_modifies_worktree() {
    let ws = make_repo("perf2c-review-dirty").await;
    // Script that creates a dirty file during `npm run test` and exits 0.
    std::fs::write(
        ws.join("package.json"),
        r#"{"name":"demo","scripts":{"test":"node -e \"require('fs').writeFileSync('dirty.tmp','x')\""}}"#,
    )
    .unwrap();
    git(&ws, &["add", "package.json"]).await;
    git(&ws, &["commit", "-qm", "dirty test script"]).await;
    let base = Answers::never_reused().head(&ws).await.unwrap();

    review::clear_manifest_cache_for(&ws);
    let checks = run_trusted_checks(&ws, &base, &base, &["test".into()], &["test".into()], |_| true, Duration::from_secs(30)).await;
    assert_eq!(checks.len(), 1);
    // Because the check dirtied the work tree, post-check re-verification must invalidate cache and reject exit_code.
    assert_eq!(checks[0].exit_code, None, "dirty worktree after check must invalidate cached clean status: {:?}", checks[0]);
}

#[tokio::test]
async fn round_git_call_count_stays_within_budget() {
    let ws = make_repo("perf2c-budget").await;
    let data = util::test_dir("perf2c-budget-data");
    let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
    let trees = Worktrees::new(&data);
    review::clear_manifest_cache_for(&ws);

    let ((run, child), cmds) = started::during(async {
        // 1. Approve / open candidate
        let target = RunIntegration::target(&ws).await.unwrap();
        let run = RunIntegration::open_at(target, "perf2c_round").await.unwrap();
        let base = run.source_ref().await;

        // 2. Dispatch: prepare worker worktree and write 1 file
        let child = trees.prepare(&db, &ws, "s1", "t1", Some(&base)).await.unwrap();
        std::fs::write(child.execution_path.join("feat.ts"), "export const x = 1;\n").unwrap();
        let blob = Answers::never_reused().hash_object(&child.execution_path, "feat.ts", b"export const x = 1;\n").await.unwrap();
        let blobs: Blobs = [("feat.ts".into(), blob)].into();

        // 3. Stage into candidate (with verify_staged)
        let staged = run.stage(&child, &base, Some(&["feat.ts".into()]), Some(blobs)).await.unwrap();
        assert_eq!(staged.files, ["feat.ts"]);

        // 4. Preflight + trusted_commands + run_trusted_checks (package.json read once across all 3)
        let _pf = preflight(&run.execution_path, &base, &staged.sha).await;
        let cmds_list = trusted_commands(&run.execution_path, &base, &["test".into()]).await.unwrap();
        let checks = run_trusted_checks(
            &run.execution_path,
            &staged.sha,
            &base,
            &["test".into()],
            &["test".into()],
            |c| c == cmds_list.as_slice(),
            Duration::from_secs(30),
        )
        .await;
        assert_eq!(checks[0].exit_code, Some(0), "check failed: {:?}", checks[0]);
        (run, child)
    })
    .await;

    // 5. Cleanup worker worktree: verify git-common-dir is reused across remove + delete_branch.
    let ((), cleanup_cmds) = started::during(trees.cleanup_collected(&child)).await;
    let common_dir_in_cleanup = cleanup_cmds
        .iter()
        .filter(|(_, a)| a.first().map(String::as_str) == Some("rev-parse") && a.iter().any(|x| x == "--git-common-dir"))
        .count();
    assert_eq!(common_dir_in_cleanup, 1, "cleanup_collected must query --git-common-dir only once, got {common_dir_in_cleanup}");

    run.close(false).await.unwrap();
    db.close();

    // Verify specific eliminated duplicates:
    let rev_list_self = cmds
        .iter()
        .filter(|(_, a)| {
            a.first().map(String::as_str) == Some("rev-list") && a.windows(2).any(|w| w[1].strip_prefix('^') == Some(w[0].as_str()))
        })
        .count();
    assert_eq!(rev_list_self, 0, "must have 0 self rev-list calls");

    let pkg_ls_tree = cmds.iter().filter(|(_, a)| a.iter().any(|x| x == "ls-tree") && a.iter().any(|x| x == "package.json")).count();
    assert_eq!(pkg_ls_tree, 1, "package.json must be read once across preflight+trusted_commands+run_trusted_checks, got {pkg_ls_tree}");

    let config_calls = cmds.iter().filter(|(_, a)| a.first().map(String::as_str) == Some("config")).count();
    assert_eq!(config_calls, 1, "core.autocrlf + core.eol must be fetched in 1 config call, got {config_calls}");

    // Overall upper bound for approve -> prepare -> stage -> preflight -> trusted checks (hard cap to prevent regression).
    assert!(
        cmds.len() <= 45,
        "core round git calls regressed above budget (got {}, limit 45):\n{:#?}",
        cmds.len(),
        cmds.iter().map(|(_, a)| a.join(" ")).collect::<Vec<_>>()
    );
}
