//! ACCDLV2B independent adversarial verification tests (read-only product code).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, watch};

use super::complexity::Level;
use super::git_run::{GitError, RunIntegration};
use super::lineup::Pinned;
use super::managed::{Run, TaskState};
use super::position_accept_tests::Env;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, prompt, receipt_with};
use super::recovery_matrix_tests::git;
use super::stopping::Stops;
use super::worker::Job;
use super::{finish, orphans, position_limits, readback, recovery, recovery_ops, runs};
use crate::worktree::{Answers, Context, Preserved, Worktrees};

async fn run_git_ok(dir: &Path, args: &[&str]) -> String {
    let out = crate::worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?} failed: {}", out.stderr);
    out.stdout.trim().to_string()
}

async fn make_repo_with_lf(tag: &str, name: &str, content: &[u8]) -> (crate::util::TestDir, String) {
    let dir = crate::util::test_dir(tag);
    run_git_ok(&dir, &["init", "-b", "main"]).await;
    run_git_ok(&dir, &["config", "user.name", "Test"]).await;
    run_git_ok(&dir, &["config", "user.email", "test@example.invalid"]).await;
    run_git_ok(&dir, &["config", "core.autocrlf", "false"]).await;
    if let Some(parent) = dir.join(name).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(dir.join(name), content).unwrap();
    run_git_ok(&dir, &["add", "--", name]).await;
    run_git_ok(&dir, &["commit", "-m", "init"]).await;
    let sha = run_git_ok(&dir, &["rev-parse", "HEAD"]).await;
    (dir, sha)
}

async fn setup_member_wt(tag: &str) -> (crate::util::TestDir, crate::util::TestDir, Context, String) {
    let ws = crate::util::test_dir(&format!("{tag}-ws"));
    run_git_ok(&ws, &["init", "-b", "main"]).await;
    run_git_ok(&ws, &["config", "user.name", "Test"]).await;
    run_git_ok(&ws, &["config", "user.email", "test@example.invalid"]).await;
    run_git_ok(&ws, &["config", "core.autocrlf", "false"]).await;
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src/a.txt"), "init\n").unwrap();
    run_git_ok(&ws, &["add", "--", "src/a.txt"]).await;
    run_git_ok(&ws, &["commit", "-m", "init"]).await;
    std::fs::write(ws.join("src/a.txt"), "second\n").unwrap();
    run_git_ok(&ws, &["add", "--", "src/a.txt"]).await;
    run_git_ok(&ws, &["commit", "-m", "second"]).await;
    let base = run_git_ok(&ws, &["rev-parse", "HEAD"]).await;
    let wt_root = crate::util::test_dir(&format!("{tag}-wt"));
    let wt_path = wt_root.join("worktrees").join("s1").join("t1");
    let branch = format!("agentoffice/{tag}");
    run_git_ok(&ws, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]).await;
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: wt_path,
        branch_name: Some(branch),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    (ws, wt_root, ctx, base)
}

async fn run_receipt(wt_root: &Path, ctx: &Context, thread_id: &str, scope: &[&str], targets: &[&str]) -> Value {
    let worktrees = Worktrees::new(wt_root);
    let thread = json!({"id": thread_id, "title": "修改 a.txt", "attempt": 1, "maxAttempts": 6});
    let task = json!({"id": "t1", "role": "implement", "writeScope": scope, "targetFiles": targets});
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    receipt_with(
        ReceiptInput {
            thread: &thread,
            task: &task,
            ctx: Some(ctx),
            exit: &exit,
            log: "done",
            aborted: false,
            checkpoint: false,
            started_at: crate::util::now_ms() - 100,
            agent: "codex",
            goal: "修改 a.txt",
            prior: &[],
            assistant: "已修改",
        },
        &worktrees,
        ReceiptMeta { timeout_s: 600, ..Default::default() },
    )
    .await
}

fn make_readback_input<'a>(thread: &'a Value, task: &'a Value, ctx: &'a Context, exit: &'a Exit) -> ReceiptInput<'a> {
    ReceiptInput {
        thread,
        task,
        ctx: Some(ctx),
        exit,
        log: "",
        aborted: false,
        checkpoint: false,
        started_at: 0,
        agent: "codex",
        goal: "edit",
        prior: &[],
        assistant: "",
    }
}

// =========================================================================
// Q1: Blobs dual-value ("raw|normalized") JSON round-trip & old/new mix
// =========================================================================

#[tokio::test]
async fn q1_blobs_dual_value_and_legacy_single_value_mix_in_verify_staged() {
    let (ws, _) = make_repo_with_lf("accdlv2b-q1", "src/a.txt", b"a\n").await;
    std::fs::write(ws.join("src/b.txt"), b"b\n").unwrap();
    run_git_ok(&ws, &["add", "--", "src/b.txt"]).await;
    run_git_ok(&ws, &["commit", "-m", "add b"]).await;
    run_git_ok(&ws, &["config", "core.autocrlf", "true"]).await;
    let integ = RunIntegration::open(&ws, "run-q1").await.unwrap();
    let base = integ.source_ref().await;
    let wt_dir = crate::util::test_dir("accdlv2b-q1-wt");
    let work_path = wt_dir.join("child");
    run_git_ok(&ws, &["worktree", "add", "-b", "agentoffice/q1", &work_path.to_string_lossy(), &base]).await;

    // a.txt gets CRLF (dual blob "raw|norm"), b.txt gets LF (single legacy-style blob).
    std::fs::write(work_path.join("src/a.txt"), b"a1\r\na2\r\n").unwrap();
    std::fs::write(work_path.join("src/b.txt"), b"b1\nb2\n").unwrap();
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: work_path.clone(),
        branch_name: Some("agentoffice/q1".into()),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let thread = json!({"id": "th-q1"});
    let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/a.txt", "src/b.txt"]});
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    let files = vec![json!({"path": "src/a.txt", "status": "modified"}), json!({"path": "src/b.txt", "status": "modified"})];
    readback::readback(&make_readback_input(&thread, &task, &ctx, &exit), &ctx, &files).await.unwrap();
    let blobs = readback::take_blobs("th-q1").unwrap();
    assert!(blobs["src/a.txt"].contains('|'), "CRLF under autocrlf=true should record dual blob: {:?}", blobs["src/a.txt"]);
    assert!(!blobs["src/b.txt"].contains('|'), "LF file should record single blob: {:?}", blobs["src/b.txt"]);

    // Simulate DB JSON round-trip (as in position_limits::stage -> position_limits::recollect).
    let stored = json!(blobs);
    let restored: readback::Blobs = serde_json::from_value(stored).unwrap();
    assert_eq!(restored, blobs);

    let staged = integ.stage(&ctx, &base, Some(&["src".into()]), Some(restored)).await;
    assert!(staged.is_ok(), "mixed dual and legacy blobs must stage cleanly: {staged:?}");
    let _ = integ.close(false).await;
}

// =========================================================================
// Q2: Normalization width, .gitattributes modes, hash-object no-write
// =========================================================================

#[tokio::test]
async fn q2_eol_only_change_after_readback_passes_while_one_byte_body_change_fails() {
    let (ws, _) = make_repo_with_lf("accdlv2b-q2-eol", "src/note.txt", b"line1\nline2\n").await;
    run_git_ok(&ws, &["config", "core.autocrlf", "true"]).await;
    let integ = RunIntegration::open(&ws, "run-q2-eol").await.unwrap();
    let base = integ.source_ref().await;

    // Case A: readback CRLF, then rewrite as LF before stage -> same normalized blob -> passes.
    let wt1 = crate::util::test_dir("accdlv2b-q2-eol-wt1");
    let p1 = wt1.join("c1");
    run_git_ok(&ws, &["worktree", "add", "-b", "agentoffice/q2-a", &p1.to_string_lossy(), &base]).await;
    std::fs::write(p1.join("src/note.txt"), b"line1\r\nline2\r\nline3\r\n").unwrap();
    let ctx1 = Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: p1.clone(),
        branch_name: Some("agentoffice/q2-a".into()),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let th1 = json!({"id": "th-q2-a"});
    let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/note.txt"]});
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    let files = vec![json!({"path": "src/note.txt", "status": "modified"})];
    readback::readback(&make_readback_input(&th1, &task, &ctx1, &exit), &ctx1, &files).await.unwrap();
    let blobs1 = readback::take_blobs("th-q2-a").unwrap();
    std::fs::write(p1.join("src/note.txt"), b"line1\nline2\nline3\n").unwrap();
    assert!(integ.stage(&ctx1, &base, Some(&["src".into()]), Some(blobs1)).await.is_ok(), "CRLF->LF under autocrlf=true should pass");

    // Case B: readback LF, then rewrite as CRLF before stage -> same normalized blob -> passes.
    let base2 = integ.source_ref().await;
    let wt2 = crate::util::test_dir("accdlv2b-q2-eol-wt2");
    let p2 = wt2.join("c2");
    run_git_ok(&ws, &["worktree", "add", "-b", "agentoffice/q2-b", &p2.to_string_lossy(), &base2]).await;
    std::fs::write(p2.join("src/note.txt"), b"line1\nline2\nline4\n").unwrap();
    let ctx2 = Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: p2.clone(),
        branch_name: Some("agentoffice/q2-b".into()),
        base_commit: Some(base2.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let th2 = json!({"id": "th-q2-b"});
    readback::readback(&make_readback_input(&th2, &task, &ctx2, &exit), &ctx2, &files).await.unwrap();
    let blobs2 = readback::take_blobs("th-q2-b").unwrap();
    std::fs::write(p2.join("src/note.txt"), b"line1\r\nline2\r\nline4\r\n").unwrap();
    assert!(integ.stage(&ctx2, &base2, Some(&["src".into()]), Some(blobs2)).await.is_ok(), "LF->CRLF under autocrlf=true should pass");

    // Case C: 1-byte body change after readback -> MUST fail with DeliveryChanged.
    let base3 = integ.source_ref().await;
    let wt3 = crate::util::test_dir("accdlv2b-q2-eol-wt3");
    let p3 = wt3.join("c3");
    run_git_ok(&ws, &["worktree", "add", "-b", "agentoffice/q2-c", &p3.to_string_lossy(), &base3]).await;
    std::fs::write(p3.join("src/note.txt"), b"line1\r\nline2\r\nline5\r\n").unwrap();
    let ctx3 = Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: p3.clone(),
        branch_name: Some("agentoffice/q2-c".into()),
        base_commit: Some(base3.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let th3 = json!({"id": "th-q2-c"});
    readback::readback(&make_readback_input(&th3, &task, &ctx3, &exit), &ctx3, &files).await.unwrap();
    let blobs3 = readback::take_blobs("th-q2-c").unwrap();
    std::fs::write(p3.join("src/note.txt"), b"line1\r\nline2\r\nline6\r\n").unwrap();
    let err = integ.stage(&ctx3, &base3, Some(&["src".into()]), Some(blobs3)).await.unwrap_err();
    assert!(matches!(err, GitError::DeliveryChanged(_)), "1-byte body change must be refused: {err:?}");
    let _ = integ.close(false).await;
}

#[tokio::test]
async fn q2_gitattributes_minus_text_binary_eol_crlf_and_missing_filter() {
    // 1. -text and binary: git does NOT normalize EOL, so changing CRLF->LF after readback MUST fail.
    let (ws, _) = make_repo_with_lf("accdlv2b-q2-attr", ".gitattributes", b"*.txt -text\n*.dat binary\n*.crlf text eol=crlf\n").await;
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src/a.txt"), b"a\r\n").unwrap();
    std::fs::write(ws.join("src/b.dat"), b"b\r\n").unwrap();
    std::fs::write(ws.join("src/c.crlf"), b"c\n").unwrap();
    run_git_ok(&ws, &["add", "--", "src/a.txt", "src/b.dat", "src/c.crlf"]).await;
    run_git_ok(&ws, &["commit", "-m", "add files"]).await;
    let integ = RunIntegration::open(&ws, "run-q2-attr").await.unwrap();
    let base = integ.source_ref().await;

    let wt = crate::util::test_dir("accdlv2b-q2-attr-wt");
    let p = wt.join("c1");
    run_git_ok(&ws, &["worktree", "add", "-b", "agentoffice/q2-attr1", &p.to_string_lossy(), &base]).await;
    std::fs::write(p.join("src/a.txt"), b"a2\r\n").unwrap();
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: p.clone(),
        branch_name: Some("agentoffice/q2-attr1".into()),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let th = json!({"id": "th-q2-attr1"});
    let task = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/a.txt"]});
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    readback::readback(&make_readback_input(&th, &task, &ctx, &exit), &ctx, &[json!({"path": "src/a.txt", "status": "modified"})])
        .await
        .unwrap();
    let blobs = readback::take_blobs("th-q2-attr1").unwrap();
    assert!(!blobs["src/a.txt"].contains('|'), "-text must not produce dual blob");
    std::fs::write(p.join("src/a.txt"), b"a2\n").unwrap();
    let err = integ.stage(&ctx, &base, Some(&["src".into()]), Some(blobs)).await.unwrap_err();
    assert!(matches!(err, GitError::DeliveryChanged(_)), "-text must refuse post-readback EOL change: {err:?}");

    // binary
    let p_bin = wt.join("c_bin");
    run_git_ok(&ws, &["worktree", "add", "-b", "agentoffice/q2-bin", &p_bin.to_string_lossy(), &base]).await;
    std::fs::write(p_bin.join("src/b.dat"), b"b2\r\n").unwrap();
    let ctx_bin = Context { execution_path: p_bin.clone(), branch_name: Some("agentoffice/q2-bin".into()), ..ctx.clone() };
    let th_bin = json!({"id": "th-q2-bin"});
    let task_bin = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/b.dat"]});
    readback::readback(
        &make_readback_input(&th_bin, &task_bin, &ctx_bin, &exit),
        &ctx_bin,
        &[json!({"path": "src/b.dat", "status": "modified"})],
    )
    .await
    .unwrap();
    let blobs_bin = readback::take_blobs("th-q2-bin").unwrap();
    assert!(!blobs_bin["src/b.dat"].contains('|'), "binary must not produce dual blob");
    std::fs::write(p_bin.join("src/b.dat"), b"b2\n").unwrap();
    let err_bin = integ.stage(&ctx_bin, &base, Some(&["src".into()]), Some(blobs_bin)).await.unwrap_err();
    assert!(matches!(err_bin, GitError::DeliveryChanged(_)), "binary must refuse post-readback EOL change: {err_bin:?}");

    // text eol=crlf
    let p_crlf = wt.join("c_crlf");
    run_git_ok(&ws, &["worktree", "add", "-b", "agentoffice/q2-crlf", &p_crlf.to_string_lossy(), &base]).await;
    std::fs::write(p_crlf.join("src/c.crlf"), b"c1\r\nc2\r\n").unwrap();
    let ctx_crlf = Context { execution_path: p_crlf.clone(), branch_name: Some("agentoffice/q2-crlf".into()), ..ctx.clone() };
    let th_crlf = json!({"id": "th-q2-crlf"});
    let task_crlf = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/c.crlf"]});
    readback::readback(
        &make_readback_input(&th_crlf, &task_crlf, &ctx_crlf, &exit),
        &ctx_crlf,
        &[json!({"path": "src/c.crlf", "status": "modified"})],
    )
    .await
    .unwrap();
    let blobs_crlf = readback::take_blobs("th-q2-crlf").unwrap();
    assert!(blobs_crlf["src/c.crlf"].contains('|'), "text eol=crlf should produce dual blob");
    assert!(integ.stage(&ctx_crlf, &base, Some(&["src".into()]), Some(blobs_crlf)).await.is_ok(), "text eol=crlf must stage cleanly");

    // 2a. Custom clean filter with missing binary and required=false (Git default): Git falls back to raw bytes.
    let (ws_f, _) = make_repo_with_lf("accdlv2b-q2-filter", ".gitattributes", b"*.flt filter=missingclean\n").await;
    std::fs::create_dir_all(ws_f.join("src")).unwrap();
    std::fs::write(ws_f.join("src/x.flt"), b"init\n").unwrap();
    run_git_ok(&ws_f, &["add", "--", "src/x.flt"]).await;
    run_git_ok(&ws_f, &["commit", "-m", "add flt"]).await;
    run_git_ok(&ws_f, &["config", "filter.missingclean.clean", "nonexistent_filter_binary_accdlv2b"]).await;
    let base_f = run_git_ok(&ws_f, &["rev-parse", "HEAD"]).await;
    let wt_f = crate::util::test_dir("accdlv2b-q2-filter-wt");
    let p_f = wt_f.join("c");
    run_git_ok(&ws_f, &["worktree", "add", "-b", "agentoffice/q2-flt", &p_f.to_string_lossy(), &base_f]).await;
    std::fs::write(p_f.join("src/x.flt"), b"updated\n").unwrap();
    let ctx_f = Context {
        is_git_worktree: true,
        workspace_path: ws_f.to_path_buf(),
        execution_path: p_f.clone(),
        branch_name: Some("agentoffice/q2-flt".into()),
        base_commit: Some(base_f),
        shared_links: vec![],
        setup_notes: vec![],
    };
    let th_f = json!({"id": "th-q2-flt"});
    let task_f = json!({"id": "t1", "role": "implement", "writeScope": ["src"], "targetFiles": ["src/x.flt"]});
    readback::readback(&make_readback_input(&th_f, &task_f, &ctx_f, &exit), &ctx_f, &[json!({"path": "src/x.flt", "status": "modified"})])
        .await
        .expect("optional missing filter falls back to raw hash in Git");

    // 2b. Custom clean filter with required=true: Git exits non-zero -> readback fails truthfully.
    run_git_ok(&ws_f, &["config", "filter.missingclean.required", "true"]).await;
    let err_f = readback::readback(
        &make_readback_input(&th_f, &task_f, &ctx_f, &exit),
        &ctx_f,
        &[json!({"path": "src/x.flt", "status": "modified"})],
    )
    .await
    .unwrap_err();
    assert!(err_f.contains("无法计算规范化校验值"), "required missing clean filter must fail readback truthfully: {err_f}");
    let _ = integ.close(false).await;
}

#[tokio::test]
async fn q2_hash_object_does_not_write_object_database() {
    let (ws, _) = make_repo_with_lf("accdlv2b-q2-nowrite", "src/a.txt", b"a\n").await;
    let probe = b"unique-probe-not-written-accdlv2b-987654321\r\n";
    let hash = Answers::within(std::time::Duration::from_secs(15)).hash_object(&ws, "src/probe.txt", probe).await.unwrap();
    assert_eq!(hash.len(), 40);
    let check = crate::worktree::git(&ws, &["cat-file", "-e", &hash]).await;
    assert!(!check.ok, "hash_object must not write to .git/objects, but cat-file -e succeeded for {hash}");
}

// =========================================================================
// Q3: Member self-commit shapes
// =========================================================================

#[tokio::test]
async fn q3_member_self_commit_shapes() {
    // 1. Multiple commits + uncommitted change -> PASSED and stages cleanly.
    {
        let (ws, wt_root, ctx, base) = setup_member_wt("q3-multi").await;
        let integ = RunIntegration::open(&ws, "run-q3-multi").await.unwrap();
        std::fs::write(ctx.execution_path.join("src/a.txt"), "v1\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "c1"]).await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "v2\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "c2"]).await;
        std::fs::write(ctx.execution_path.join("src/b.txt"), "uncommitted\n").unwrap();
        let rec = run_receipt(&wt_root, &ctx, "th-q3-multi", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("PASSED"), "{rec}");
        assert_eq!(rec["filesChanged"], json!(2), "{rec}");
        let blobs = readback::take_blobs("th-q3-multi");
        let staged = integ.stage(&ctx, &base, Some(&["src".into()]), blobs).await;
        assert!(staged.is_ok(), "multi-commit + uncommitted must stage: {staged:?}");
        let _ = integ.close(false).await;
    }

    // 2. Commit then revert back to base (net diff empty) -> NEEDS_REWORK.
    {
        let (_ws, wt_root, ctx, _base) = setup_member_wt("q3-revert").await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "temp\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "c1"]).await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "second\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "revert"]).await;
        let rec = run_receipt(&wt_root, &ctx, "th-q3-revert", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("NEEDS_REWORK"), "{rec}");
    }

    // 3. Commit then git reset --soft HEAD~1 (staged diff remains) -> PASSED; git reset --hard -> NEEDS_REWORK.
    {
        let (_ws, wt_root, ctx, _base) = setup_member_wt("q3-reset-soft").await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "soft\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "c1"]).await;
        run_git_ok(&ctx.execution_path, &["reset", "--soft", "HEAD~1"]).await;
        let rec = run_receipt(&wt_root, &ctx, "th-q3-soft", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("PASSED"), "reset --soft leaves staged diff: {rec}");

        run_git_ok(&ctx.execution_path, &["reset", "--hard", "HEAD"]).await;
        let rec2 = run_receipt(&wt_root, &ctx, "th-q3-hard", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec2["status"], json!("NEEDS_REWORK"), "reset --hard leaves empty diff: {rec2}");
    }

    // 4. git commit --amend on base_commit -> FAILED (drift); --amend on own commit -> PASSED.
    {
        let (_ws, wt_root, ctx, _base) = setup_member_wt("q3-amend-base").await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "amended base\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "--amend", "-m", "amended base"]).await;
        let rec = run_receipt(&wt_root, &ctx, "th-q3-amend-base", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("FAILED"), "amending base must drift: {rec}");
        assert!(rec["summary"].as_str().unwrap_or_default().contains("改写了提交历史"), "{rec}");
        assert!(ctx.execution_path.is_dir());
    }
    {
        let (_ws, wt_root, ctx, _base) = setup_member_wt("q3-amend-own").await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "own1\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "own1"]).await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "own2\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "--amend", "-m", "own2"]).await;
        let rec = run_receipt(&wt_root, &ctx, "th-q3-amend-own", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("PASSED"), "amending own commit keeps base as ancestor: {rec}");
    }

    // 5. git stash -> NEEDS_REWORK (net diff empty).
    {
        let (_ws, wt_root, ctx, _base) = setup_member_wt("q3-stash").await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "stashed\n").unwrap();
        run_git_ok(&ctx.execution_path, &["stash", "push", "-m", "wip"]).await;
        let rec = run_receipt(&wt_root, &ctx, "th-q3-stash", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("NEEDS_REWORK"), "git stash leaves empty diff: {rec}");
    }

    // 6. Detached HEAD -> FAILED (drift), worktree kept.
    {
        let (_ws, wt_root, ctx, _base) = setup_member_wt("q3-detach").await;
        run_git_ok(&ctx.execution_path, &["checkout", "--detach"]).await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "detached\n").unwrap();
        let rec = run_receipt(&wt_root, &ctx, "th-q3-detach", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("FAILED"), "{rec}");
        assert!(rec["summary"].as_str().unwrap_or_default().contains("游离 HEAD"), "{rec}");
        assert!(ctx.execution_path.is_dir());
    }

    // 7. Delete and recreate dispatch branch at HEAD~1 -> FAILED (drift).
    {
        let (_ws, wt_root, ctx, _base) = setup_member_wt("q3-recreate").await;
        let branch = ctx.branch_name.as_deref().unwrap();
        run_git_ok(&ctx.execution_path, &["checkout", "--detach", "HEAD~1"]).await;
        run_git_ok(&ctx.execution_path, &["branch", "-D", branch]).await;
        run_git_ok(&ctx.execution_path, &["checkout", "-b", branch]).await;
        std::fs::write(ctx.execution_path.join("src/a.txt"), "recreated\n").unwrap();
        let rec = run_receipt(&wt_root, &ctx, "th-q3-recreate", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("FAILED"), "{rec}");
        assert!(rec["summary"].as_str().unwrap_or_default().contains("改写了提交历史"), "{rec}");
    }

    // 8. Out-of-scope file committed in c1 then deleted in c2: receipt sees clean net diff, stage catches via assert_history_scope.
    {
        let (ws, wt_root, ctx, base) = setup_member_wt("q3-oos-hist").await;
        let integ = RunIntegration::open(&ws, "run-q3-oos-hist").await.unwrap();
        std::fs::write(ctx.execution_path.join("outside.txt"), "secret\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "--", "outside.txt"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "oos"]).await;
        std::fs::remove_file(ctx.execution_path.join("outside.txt")).unwrap();
        std::fs::write(ctx.execution_path.join("src/a.txt"), "ok\n").unwrap();
        run_git_ok(&ctx.execution_path, &["add", "-A"]).await;
        run_git_ok(&ctx.execution_path, &["commit", "-m", "cleanup oos"]).await;
        let rec = run_receipt(&wt_root, &ctx, "th-q3-oos-hist", &["src"], &["src/a.txt"]).await;
        assert_eq!(rec["status"], json!("PASSED"), "net diff has only src/a.txt: {rec}");
        let blobs = readback::take_blobs("th-q3-oos-hist");
        let err = integ.stage(&ctx, &base, Some(&["src".into()]), blobs).await.unwrap_err();
        assert!(matches!(err, GitError::OutOfScope { .. }), "stage history check must catch reverted OOS commit: {err:?}");
        let _ = integ.close(false).await;
    }
}

// =========================================================================
// Q4: Drift end-to-end through finish::finish -> worktree & branch stay, recovery visibility
// =========================================================================

#[tokio::test]
async fn q4_drift_end_to_end_keeps_worktree_and_branch_and_reports_in_chat() {
    let e = Env::new().await;
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/a.txt"), "init\n").unwrap();
    git(&e.f.workspace, &["add", "--", "src/a.txt"]);
    git(&e.f.workspace, &["commit", "-m", "init"]);
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, "run_drift_e2e").await.unwrap());
    let base = integ.source_ref().await;
    let worktrees = Worktrees::new(&e.f.root);
    let ctx = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th_drift", Some(&base)).await.unwrap();
    run_git_ok(&ctx.execution_path, &["checkout", "-b", "member-drift-branch"]).await;
    std::fs::write(ctx.execution_path.join("src/a.txt"), "member work on other branch\n").unwrap();

    let rec = run_receipt(&e.f.root, &ctx, "th_drift", &["src"], &["src/a.txt"]).await;
    assert_eq!(rec["status"], json!("FAILED"));
    let drift_summary = rec["summary"].as_str().unwrap_or_default().to_string();
    assert!(drift_summary.contains("member-drift-branch") && drift_summary.contains("原样保留"), "{drift_summary}");

    let task = json!({
        "id": "t1",
        "title": "修改 a.txt",
        "executionSpec": "修改 src/a.txt",
        "role": "implement",
        "agentId": "codex",
        "writeScope": ["src"],
        "targetFiles": ["src/a.txt"],
        "dependsOn": [],
        "acceptanceCriteria": ["a.txt 已更新"],
    });
    let (_tx, abort) = watch::channel(false);
    let mut states = HashMap::new();
    states.insert("t1".into(), TaskState::Failed);
    let mut run = Run {
        run_id: "run_drift_e2e".into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 a.txt".into(),
        thread_ids: vec!["th_drift".into()],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
        supervisor_id: "claude".into(),
        tasks: vec![task],
        threads: vec![("t1".into(), "th_drift".into())],
        states,
        commits: HashMap::new(),
        locks: Map::new(),
        levels: HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: Map::new(),
        integration: Some(integ.clone()),
        allow_auto_publish: true,
        abort,
        candidate_sha: base.clone(),
        disable_prerequisites: false,
        stops: Arc::new(Stops::default()),
        not_begun: None,
        unstarted: vec![],
    };
    run.attempts_mut().push(json!({
        "id": "att_drift",
        "threadId": "th_drift",
        "taskId": "t1",
        "agentId": "codex",
        "input": base,
        "dependencies": {},
        "path": ctx.execution_path.to_string_lossy(),
        "branch": ctx.branch_name,
        "startedAt": 1000,
        "exitedAt": 2000,
        "receipt": "FAILED",
        "exitCode": 0,
    }));
    let sid = e.f.session_id.clone();
    let summary_for_db = drift_summary.clone();
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, latest_line, created_at, updated_at)
                 VALUES ('th_drift', ?, 'codex', 'Codex', '修改 a.txt', 'FAILED', ?, 10, 10)",
                rusqlite::params![sid, summary_for_db],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    finish::finish(&e.state, Arc::new(Mutex::new(run))).await;

    // Worktree and both branches stay intact after finish::finish!
    assert!(ctx.execution_path.join("src/a.txt").is_file(), "drifted worktree must remain after finish");
    assert_eq!(std::fs::read_to_string(ctx.execution_path.join("src/a.txt")).unwrap(), "member work on other branch\n");
    let answers = Answers::never_reused();
    assert!(answers.tip(&e.f.workspace, "refs/heads/member-drift-branch").await.unwrap().is_some(), "member branch must remain");
    assert!(
        answers.tip(&e.f.workspace, &format!("refs/heads/{}", ctx.branch_name.as_deref().unwrap())).await.unwrap().is_some(),
        "dispatch branch must remain"
    );

    let stored = e.state.db.call(|conn| runs::get_run(conn, "run_drift_e2e")).await.unwrap().unwrap();
    assert_eq!(stored["phase"], json!("BLOCKED"));
    // Recovery does not show drifted FAILED runs (only chat summary carries latest_line).
    assert!(!recovery::visible(&e.state, &stored));
    let summary = stored["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("member-drift-branch"), "chat feedback must include thread drift line: {summary}");
}

// =========================================================================
// Q5: cleanup_preserving failure blocks next prepare; ref name collisions
// =========================================================================

#[tokio::test]
async fn q5_cleanup_preserving_ref_failure_leaves_dir_and_reports_kept_in_place() {
    let e = Env::new().await;
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/a.txt"), "init\n").unwrap();
    git(&e.f.workspace, &["add", "--", "src/a.txt"]);
    git(&e.f.workspace, &["commit", "-m", "init"]);
    let base = run_git_ok(&e.f.workspace, &["rev-parse", "HEAD"]).await;

    let worktrees = Worktrees::new(&e.f.root);
    let ctx = worktrees.prepare(&e.state.db, &e.f.workspace, &e.f.session_id, "th-pin-fail", Some(&base)).await.unwrap();
    std::fs::write(ctx.execution_path.join("src/a.txt"), "member commit\n").unwrap();
    run_git_ok(&ctx.execution_path, &["add", "--", "src/a.txt"]).await;
    run_git_ok(&ctx.execution_path, &["commit", "-m", "member commit"]).await;

    // Create a D/F ref conflict so `update-ref refs/agentoffice/kept/<run>/<att>` fails.
    let prefix_dir = crate::worktree::kept_ref_prefix("run-df");
    let conflict_ref = prefix_dir.trim_end_matches('/');
    run_git_ok(&e.f.workspace, &["update-ref", conflict_ref, &base]).await;

    let preserved = worktrees.cleanup_preserving(&ctx, "run-df", "att-1").await;
    assert!(
        matches!(preserved, Preserved::KeptInPlace { pinned: None, ref why, .. } if why.contains("没能把上一次的提交另存为保留引用")),
        "update-ref failure must report KeptInPlace with Chinese reason: {preserved:?}"
    );
    // Worktree and branch are kept intact so member commit is not lost.
    assert!(ctx.execution_path.is_dir(), "worktree must remain when update-ref fails");
    let branch = ctx.branch_name.as_deref().unwrap();
    assert!(
        Answers::never_reused().tip(&e.f.workspace, &format!("refs/heads/{branch}")).await.unwrap().is_some(),
        "member branch must remain when update-ref fails"
    );
}

#[test]
fn q5_kept_ref_name_avoids_collisions_on_special_chars_and_truncation() {
    assert_ne!(crate::worktree::kept_ref_name("run:1", "att/1"), crate::worktree::kept_ref_name("run/1", "att:1"));
    let long_a = format!("{}A", "r".repeat(64));
    let long_b = format!("{}B", "r".repeat(64));
    assert_ne!(crate::worktree::kept_ref_name(&long_a, "att1"), crate::worktree::kept_ref_name(&long_b, "att1"));
}

// =========================================================================
// Q6: End-to-end ordinary stage refusal through finish::finish -> recovery::inspect
// =========================================================================

#[tokio::test]
async fn q6_repro_bug_ordinary_stage_refused_through_finish_breaks_recovery_inspect() {
    let e = Env::new().await;
    std::fs::create_dir_all(e.f.workspace.join("src")).unwrap();
    std::fs::write(e.f.workspace.join("src/note.txt"), "base\n").unwrap();
    git(&e.f.workspace, &["add", "--", "src/note.txt"]);
    git(&e.f.workspace, &["commit", "-m", "add note"]);
    let integ = Arc::new(RunIntegration::open(&e.f.workspace, "run_p_e2e").await.unwrap());
    let base = integ.source_ref().await;
    let wt_path = e.f.root.join("worktrees").join(&e.f.session_id).join("e2e-refused");
    let branch = "agentoffice/e2e-refused".to_string();
    git(&e.f.workspace, &["worktree", "add", "-b", &branch, &wt_path.to_string_lossy(), &base]);
    std::fs::write(wt_path.join("src/note.txt"), "member work\n").unwrap();
    let ctx = Context {
        is_git_worktree: true,
        workspace_path: e.f.workspace.clone(),
        execution_path: wt_path.clone(),
        branch_name: Some(branch.clone()),
        base_commit: Some(base.clone()),
        shared_links: vec![],
        setup_notes: vec![],
    };

    let task = json!({
        "id": "t1",
        "title": "修改 note.txt",
        "executionSpec": "修改 src/note.txt",
        "role": "implement",
        "agentId": "codex",
        "writeScope": ["src"],
        "targetFiles": ["src/note.txt"],
        "dependsOn": [],
        "acceptanceCriteria": ["note.txt 已更新"],
    });
    let job = Job {
        thread_id: "th_e2e".into(),
        task: task.clone(),
        agent: json!({"id": "codex", "displayName": "Codex", "kind": "cli"}),
        pinned: Pinned::for_test(json!({"agent": "codex"})),
        level: Level::Medium,
        base: base.clone(),
    };
    let (_tx, abort) = watch::channel(false);
    let mut states = HashMap::new();
    states.insert("t1".into(), TaskState::Failed);
    let mut run = Run {
        run_id: "run_p_e2e".into(),
        session_id: e.f.session_id.clone(),
        user_goal: "修改 note.txt".into(),
        thread_ids: vec!["th_e2e".into()],
        feedback_emitted: false,
        workspace: e.f.workspace.to_string_lossy().into_owned(),
        workspace_key: e.f.workspace.to_string_lossy().into_owned(),
        policy: e.state.db.call(|conn| super::store::read_policy(conn)).await.unwrap(),
        supervisor_id: "claude".into(),
        tasks: vec![task.clone()],
        threads: vec![("t1".into(), "th_e2e".into())],
        states,
        commits: HashMap::new(),
        locks: Map::new(),
        levels: HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: Map::new(),
        integration: Some(integ.clone()),
        allow_auto_publish: true,
        abort,
        candidate_sha: base.clone(),
        disable_prerequisites: false,
        stops: Arc::new(Stops::default()),
        not_begun: None,
        unstarted: vec![],
    };
    run.evidence.insert("schemaVersion".into(), json!(1));
    run.evidence.insert("planId".into(), json!("p_e2e"));
    run.evidence.insert("revisionCount".into(), json!(0));
    run.evidence.insert("attachmentIds".into(), json!([]));
    run.evidence.insert("disablePrerequisites".into(), json!(false));
    run.evidence.insert("tasks".into(), json!([task.clone()]));
    run.evidence.insert("repository".into(), json!(integ.repository));
    run.evidence.insert("originalBranch".into(), json!(integ.original_branch));
    run.evidence.insert("originalSha".into(), json!(integ.original_head));
    run.evidence.insert("policy".into(), run.policy.clone());
    run.attempts_mut().push(json!({
        "id": "att_e2e",
        "threadId": "th_e2e",
        "taskId": "t1",
        "agentId": "codex",
        "input": base,
        "dependencies": {},
        "path": wt_path.to_string_lossy(),
        "branch": branch,
        "startedAt": 1000,
        "exitedAt": 2000,
        "receipt": "PASSED",
        "exitCode": 0,
    }));
    let run_ref = Arc::new(Mutex::new(run));

    // Persist thread and approved plan card before finish::finish runs.
    let sid = e.f.session_id.clone();
    let original_sha = integ.original_head.clone();
    let plan_payload = json!({
        "planId": "p_e2e",
        "runId": "run_p_e2e",
        "status": "APPROVED",
        "revisionCount": 0,
        "originalGoal": "修改 note.txt",
        "attachmentIds": [],
        "disablePrerequisites": false,
        "planMarkdown": "方案",
        "proposedTasks": [task.clone()],
        "graphVersion": 1,
        "previousStageSha": original_sha,
    });
    e.state
        .db
        .call(move |conn| {
            conn.execute(
                "INSERT INTO thread_nodes (id, session_id, agent_id, agent_name, title, status, created_at, updated_at)
                 VALUES ('th_e2e', ?, 'codex', 'Codex', '修改 note.txt', 'FAILED', 10, 10)",
                rusqlite::params![sid],
            )?;
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m_e2e', ?, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?, 11)",
                rusqlite::params![sid, plan_payload.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    // Trigger real readback + post-readback tamper -> position_limits::stage fails and records carry_on::REFUSED.
    let th_val = json!({"id": "th_e2e"});
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    readback::readback(&make_readback_input(&th_val, &task, &ctx, &exit), &ctx, &[json!({"path": "src/note.txt", "status": "modified"})])
        .await
        .unwrap();
    std::fs::write(wt_path.join("src/note.txt"), "hook modified\n").unwrap();
    let receipt = json!({"status": "PASSED", "files": [{"path": "src/note.txt", "status": "modified"}]});
    let _ = position_limits::stage(&e.state, &run_ref, &job, "att_e2e", &receipt, &integ, &ctx, false).await.unwrap_err();

    // Now run the REAL finish::finish end-to-end!
    finish::finish(&e.state, run_ref).await;

    // Invariant P: finish::report keeps the candidate worktree intact for stage_refused runs.
    assert!(integ.execution_path.is_dir(), "finish::report must keep candidate worktree for stage_refused");
    assert!(wt_path.is_dir(), "member worktree must remain intact");

    let stored = e.state.db.call(|conn| runs::get_run(conn, "run_p_e2e")).await.unwrap().unwrap();
    assert_eq!(stored["phase"], json!("BLOCKED"));
    assert!(recovery::visible(&e.state, &stored));

    // When recovery::inspect runs on the real stored run, card shows folder, branch, reason, diff, and ["end"].
    let seen = e.preview(&stored).await;
    let card_reason = seen["reason"].as_str().unwrap_or_default();
    assert!(
        !card_reason.starts_with("现场需核对，已暂停操作。"),
        "recovery card must not degrade after real finish::finish: {card_reason}"
    );
    assert!(card_reason.contains(&wt_path.to_string_lossy().to_string()), "card must show folder: {card_reason}");
    assert!(card_reason.contains(&branch), "card must show branch: {card_reason}");
    assert!(card_reason.contains("提交进去的内容和成员写下的不一样"), "card must show refusal reason: {card_reason}");
    assert_eq!(seen["actions"], json!(["end"]), "card must offer end action: {seen}");
    let row0 = &seen["tasks"][0];
    assert!(row0["diff"].as_str().unwrap_or_default().contains("hook modified"), "task row must carry diff: {row0}");

    // Simulate kernel restart: startup reconcile & orphan scan must NOT delete candidate or member worktree.
    let refs = e.state.db.call(|conn| orphans::referenced(conn)).await.unwrap();
    let cand_dir_name = integ.execution_path.parent().unwrap().file_name().unwrap().to_string_lossy().to_string();
    assert!(
        refs.iter().any(|r| r.contains(&cand_dir_name)),
        "stage_refused candidate {cand_dir_name} must be accounted for in DB references so startup orphan scan skips it"
    );
    recovery_ops::reconcile(&e.state).await;
    assert!(integ.execution_path.is_dir(), "candidate must survive restart reconcile");
    assert!(wt_path.is_dir(), "member worktree must survive restart reconcile");

    // Re-inspect after restart: everything promised is still readable.
    let stored_after = e.state.db.call(|conn| runs::get_run(conn, "run_p_e2e")).await.unwrap().unwrap();
    let seen_after = e.preview(&stored_after).await;
    assert!(seen_after["reason"].as_str().unwrap_or_default().contains(&wt_path.to_string_lossy().to_string()));
    assert!(seen_after["tasks"][0]["diff"].as_str().unwrap_or_default().contains("hook modified"));

    // User clicks "保留现场并结束" (end): run becomes ENDED, leaves recovery, member worktree & branch stay.
    let end_req = json!({
        "action": "end",
        "revision": stored_after["revision"],
        "expectedSha": stored_after["candidateSha"],
        "idempotencyKey": "k-end-q6",
    });
    let res = recovery_ops::confirm(&e.state, &e.f.session_id, "run_p_e2e", &end_req).await.unwrap();
    assert_eq!(res["ok"], json!(true));
    let ended = e.state.db.call(|conn| runs::get_run(conn, "run_p_e2e")).await.unwrap().unwrap();
    assert_eq!(ended["phase"], json!("ENDED"));
    assert!(!recovery::visible(&e.state, &ended));
    assert!(wt_path.join("src/note.txt").is_file(), "member worktree must stay after end");
    assert!(
        Answers::never_reused().tip(&e.f.workspace, &format!("refs/heads/{branch}")).await.unwrap().is_some(),
        "member branch must stay after end"
    );
}

// =========================================================================
// Q8: Table-driven parity between finish::relay_exhausted and recovery::retries_left
// =========================================================================

#[test]
fn q8_three_cli_exits_exhausts_both_finish_and_recovery_table_driven() {
    for saved in [None, Some(1), Some(2), Some(3), Some(4), Some(6)] {
        for cli_exits in 0..=4usize {
            for other in 0..=6usize {
                let mut attempts = Vec::new();
                for _ in 0..other {
                    attempts.push(json!({"taskId": "t1"}));
                }
                for _ in 0..cli_exits {
                    attempts.push(json!({"taskId": "t1", "checkpoint": {"kind": "cli-exit", "model": "m"}}));
                }
                let left = recovery::retries_left(&attempts, saved);
                let exhausted = finish::relay_exhausted(&attempts, saved);
                assert_eq!(
                    exhausted,
                    left == 0,
                    "finish::relay_exhausted must match recovery::retries_left==0 for saved={saved:?}, cli_exits={cli_exits}, other={other} (left={left}, exhausted={exhausted})"
                );
            }
        }
    }
    // Concrete regression check: 3 cli-exits with default limit (6) -> exhausted in BOTH places!
    let three_exits = vec![
        json!({"taskId": "t1", "checkpoint": {"kind": "cli-exit", "model": "m"}}),
        json!({"taskId": "t1", "checkpoint": {"kind": "cli-exit", "model": "m"}}),
        json!({"taskId": "t1", "checkpoint": {"kind": "cli-exit", "model": "m"}}),
    ];
    assert_eq!(recovery::retries_left(&three_exits, None), 0);
    assert!(finish::relay_exhausted(&three_exits, None));
}

// =========================================================================
// Q9: Worker prompt constraint across writing vs read-only roles
// =========================================================================

#[test]
fn q9_prompt_carries_no_git_commit_only_for_writing_tasks() {
    let blocks = super::worker_prompt::Blocks::default();
    let needle = "请只修改工作树文件，不要自己 git commit、不要换分支、不要改写历史。";
    let thread_first = json!({"title": "实现", "executionSpec": "写代码", "targetFiles": ["src/a.txt"]});
    let thread_rework = json!({"title": "实现", "executionSpec": "写代码", "targetFiles": ["src/a.txt"], "reworkReason": "缺文件"});
    let impl_task = json!({"role": "implement", "writeScope": ["src"]});
    let docs_task = json!({"role": "docs", "writeScope": ["docs"]});
    let verify_task = json!({"role": "verify", "writeScope": ["src"]});
    let design_task = json!({"role": "design", "writeScope": ["src"]});
    let empty_scope_task = json!({"role": "implement", "writeScope": []});

    // Writing tasks (first, rework, revision) MUST contain the constraint.
    assert!(prompt(&thread_first, &impl_task, Level::Medium, "", false, &blocks).contains(needle));
    assert!(prompt(&thread_rework, &impl_task, Level::Medium, "", false, &blocks).contains(needle));
    assert!(prompt(&thread_first, &impl_task, Level::Medium, "", true, &blocks).contains(needle));
    assert!(prompt(&thread_first, &docs_task, Level::High, "", false, &blocks).contains(needle));

    // Read-only / non-writing tasks do NOT contain the constraint.
    assert!(!prompt(&thread_first, &verify_task, Level::Medium, "", false, &blocks).contains(needle));
    assert!(!prompt(&thread_first, &design_task, Level::Medium, "", false, &blocks).contains(needle));
    assert!(!prompt(&thread_first, &empty_scope_task, Level::Medium, "", false, &blocks).contains(needle));
}
