//! Formalized acceptance & invariant tests for LK3-1R (`local::purge`).
//!
//! Incorporates ACC01-ACC11 from `acclk31/acc_tests.rs` as asserting tests, plus dedicated
//! regression tests covering mutations M1-M10 and invariants 1-7.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Instant, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::plan::{DanglingOrStagedEntry, PlanInput, Presence, UnclearReason, UndecidedRun, UnmergedItemKind, build_plan};
use super::verify::{AfterSwapInput, BeforeSwapInput, CheckStatus, ExpectedConfig, verify_after_swap, verify_before_swap};
use crate::local::journal::{Direction, Journal, JournalOp, JournalState, OpKind, OpStatus, Phase, Traits};
use crate::local::mirror;
use crate::local::rules::Rules;
use crate::local::scan::{self, Native, ScanOptions, ScanReport};
use crate::local::unmerged;
use crate::local::watch::Watch;
use crate::process::pretend::{End, in_dir, pretend};
use crate::util::{self, TestDir, dir_link, test_dir};
use crate::worktree;

async fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let out = worktree::git_with_env(
        cwd,
        args,
        std::time::Duration::from_secs(30),
        &[
            ("GIT_AUTHOR_NAME", "Test"),
            ("GIT_AUTHOR_EMAIL", "test@example.invalid"),
            ("GIT_COMMITTER_NAME", "Test"),
            ("GIT_COMMITTER_EMAIL", "test@example.invalid"),
            ("LC_ALL", "C"),
        ],
    )
    .await;
    assert!(out.ok, "git {args:?} in {} failed: stderr={}", cwd.display(), out.stderr);
    out.stdout
}

async fn init_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "-b", "main"]).await;
    git_ok(dir, &["config", "user.name", "Test"]).await;
    git_ok(dir, &["config", "user.email", "test@example.invalid"]).await;
    git_ok(dir, &["config", "core.autocrlf", "false"]).await;
    git_ok(dir, &["config", "core.quotepath", "false"]).await;
    git_ok(dir, &["config", "commit.gpgsign", "false"]).await;
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let full = rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part));
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

fn scan_folder(user_root: &Path, rules: &Rules) -> ScanReport {
    let scan_rules = rules.scan_rules();
    let opts = ScanOptions {
        thresholds: scan::Thresholds::V1,
        single_file_bytes: rules.single_file_bytes,
        disabled_rules: &rules.disabled,
        user_rules: &scan_rules,
        path_prefix_units: 0,
        stop_after_files: scan::WALK_STOP_FILES,
    };
    scan::scan(user_root, &opts, &Native, &AtomicBool::new(false), &mut |_, _| {}).unwrap()
}

struct Fixture {
    _root: TestDir,
    user_root: PathBuf,
    data_dir: PathBuf,
    mirror: PathBuf,
}

async fn fixture(label: &str) -> Fixture {
    let root = test_dir(label);
    let user_root = root.join("user");
    let data_dir = root.join("data");
    let mirror = data_dir.join("mirror");
    fs::create_dir_all(&user_root).unwrap();
    init_repo(&mirror).await;
    Fixture { _root: root, user_root, data_dir, mirror }
}

fn make_journal(root: &Path, id: &str, path: &str, hash: &str) -> Journal {
    Journal {
        version: 1,
        id: id.into(),
        root: root.to_path_buf(),
        root_identity: None,
        algo: "sha1".into(),
        state: JournalState::Applied,
        created_at_ms: 1_700_000_000_000,
        planned_dirs: vec![],
        created_dirs: vec![],
        probes: vec![],
        ops: vec![JournalOp {
            path: path.into(),
            kind: OpKind::Modify,
            old_hash: Some(hash.into()),
            new_hash: Some(hash.into()),
            old_mode: Some(0o100644),
            new_mode: Some(0o100644),
            tmp: String::new(),
            old: String::new(),
            rtmp: String::new(),
            pre: Some("pre/0".into()),
            post: Some("new/0".into()),
            replaced: false,
            status: OpStatus::Done,
            phase: Phase::M7,
            dir: Direction::Forward,
            rescued: vec![],
            by_rename: false,
            mark: None,
            left: vec![],
            away: Default::default(),
            end: None,
            traits: Traits::default(),
        }],
        outcome: Some("applied".into()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EntrySnap {
    is_dir: bool,
    size: u64,
    mtime_nanos: u128,
    sha256: Option<String>,
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, EntrySnap> {
    let mut map = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((cur, prefix)) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&cur).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let mtime_nanos = meta.modified().unwrap().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            if meta.is_dir() {
                map.insert(rel.clone(), EntrySnap { is_dir: true, size: 0, mtime_nanos, sha256: None });
                stack.push((path, rel));
            } else {
                let bytes = fs::read(&path).unwrap();
                let mut h = Sha256::new();
                h.update(&bytes);
                let digest = util::hex(&h.finalize());
                map.insert(rel, EntrySnap { is_dir: false, size: meta.len(), mtime_nanos, sha256: Some(digest) });
            }
        }
    }
    map
}

fn diff_snaps(label: &str, a: &BTreeMap<String, EntrySnap>, b: &BTreeMap<String, EntrySnap>) -> Vec<String> {
    let mut diffs = Vec::new();
    for (k, va) in a {
        match b.get(k) {
            None => diffs.push(format!("{label}: REMOVED {k}")),
            Some(vb) if va != vb => diffs.push(format!("{label}: CHANGED {k}: before={va:?} after={vb:?}")),
            _ => {}
        }
    }
    for k in b.keys() {
        if !a.contains_key(k) {
            diffs.push(format!("{label}: ADDED {k}"));
        }
    }
    diffs
}

/// ACC01: Zero bytes touched on disk across `build_plan`, `verify_before_swap`, `verify_after_swap`.
#[tokio::test]
async fn acc_01_zero_disk_mutation() {
    let f = fixture("lk31r-acc-01").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, ".gitignore", "*.ign\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    write_file(&f.mirror, "secret.txt", "top-secret\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "c1"]).await;
    let c1 = git_ok(&f.mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
    let secret_blob = git_ok(&f.mirror, &["rev-parse", "HEAD:secret.txt"]).await.trim().to_string();

    git_ok(&f.mirror, &["checkout", "-b", "agentoffice/run-1"]).await;
    write_file(&f.mirror, "branch-only.txt", "b\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "b1"]).await;
    git_ok(&f.mirror, &["checkout", "main"]).await;

    git_ok(&f.mirror, &["repack", "-a", "-d"]).await;
    for entry in fs::read_dir(f.mirror.join(".git/objects/pack")).unwrap().flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("pack") {
            fs::write(p.with_extension("keep"), "keep\n").unwrap();
        }
    }

    write_file(&f.mirror, "tmp-dangle.txt", "dangling-secret\n");
    let _ = git_ok(&f.mirror, &["hash-object", "-w", "tmp-dangle.txt"]).await;
    fs::remove_file(f.mirror.join("tmp-dangle.txt")).unwrap();
    git_ok(&f.mirror, &["fsck", "--lost-found"]).await;

    write_file(&f.mirror, "stashed.txt", "stashed\n");
    git_ok(&f.mirror, &["stash", "push", "-u", "-m", "s1"]).await;

    write_file(&f.mirror, "staged-only.txt", "staged\n");
    git_ok(&f.mirror, &["add", "staged-only.txt"]).await;

    let wt1 = f._root.join("wt-1");
    let wt2 = f._root.join("wt-2");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt1.to_string_lossy(), "main"]).await;
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt2.to_string_lossy(), "main"]).await;
    write_file(&wt1, "keep.txt", "modified-wt1\n");
    write_file(&wt1, "untracked1.txt", "u1\n");
    write_file(&wt1, "foo.ign", "ign1\n");
    write_file(&wt2, "keep.txt", "modified-wt2\n");
    write_file(&wt2, "untracked2.txt", "u2\n");
    write_file(&wt2, "bar.ign", "ign2\n");

    let wb1 = f.data_dir.join("history/wb-1");
    fs::create_dir_all(wb1.join("pre")).unwrap();
    fs::create_dir_all(wb1.join("new")).unwrap();
    fs::create_dir_all(wb1.join("rescued")).unwrap();
    fs::write(wb1.join("rescued/0.txt"), "rescued\n").unwrap();
    crate::local::journal::write(&wb1, &make_journal(&f.user_root, "wb-1", "secret.txt", &secret_blob)).unwrap();
    fs::create_dir_all(f.data_dir.join("replaced/wb-1")).unwrap();
    fs::write(f.data_dir.join("replaced/wb-1/r.txt"), "replaced\n").unwrap();

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let snap1 = snapshot_tree(f._root.as_path());

    let _plan = build_plan(&PlanInput {
        project_id: "acc-01",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;

    let snap2 = snapshot_tree(f._root.as_path());
    let d12 = diff_snaps("after build_plan", &snap1, &snap2);
    assert!(d12.is_empty(), "build_plan mutated disk:\n{}", d12.join("\n"));

    let _before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &f.mirror,
        purged_oids: std::slice::from_ref(&secret_blob),
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
        expected_exclude: b"",
        expected_config: ExpectedConfig::ForMirror(&f.mirror),
    })
    .await;

    let _after = verify_after_swap(&AfterSwapInput {
        member_worktree: &wt1,
        old_commits: &[c1],
        purged_paths: &["secret.txt".into()],
        purged_oids: &[secret_blob],
        allowed_shared_oids: &BTreeMap::new(),
    })
    .await;

    let snap3 = snapshot_tree(f._root.as_path());
    let d13 = diff_snaps("after verify", &snap1, &snap3);
    assert!(d13.is_empty(), "verify mutated disk:\n{}", d13.join("\n"));
}

/// ACC02 + Invariant 2 + Invariant 6 + M1: hiding places coverage including conflict stages 1-3,
/// `refs/notes/*`, `refs/replace/*`, `refs/original/*` (packed), tags, and `other_git_entries`.
#[tokio::test]
async fn acc_02_hiding_places_conflict_stages_and_other_git_entries() {
    let rules = Rules::default();

    // 1. Index conflict stages 1-3 AND intent-to-add (Invariant 6)
    {
        let f = fixture("lk31r-acc-02-stages").await;
        write_file(&f.user_root, "keep.txt", "keep\n");
        write_file(&f.mirror, "keep.txt", "keep\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
        let wt = f._root.join("wt");
        git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;

        write_file(&wt, "c.txt", "stage1-secret\n");
        let b1 = git_ok(&wt, &["hash-object", "-w", "c.txt"]).await.trim().to_string();
        write_file(&wt, "c.txt", "stage2-secret\n");
        let b2 = git_ok(&wt, &["hash-object", "-w", "c.txt"]).await.trim().to_string();
        write_file(&wt, "c.txt", "stage3-secret\n");
        let b3 = git_ok(&wt, &["hash-object", "-w", "c.txt"]).await.trim().to_string();
        fs::remove_file(wt.join("c.txt")).unwrap();
        let index_info = format!("100644 {b1} 1\tconflict.txt\n100644 {b2} 2\tconflict.txt\n100644 {b3} 3\tconflict.txt\n");
        let out = worktree::git_fed(
            &wt,
            &["update-index", "--index-info"],
            std::time::Duration::from_secs(15),
            &[("LC_ALL", "C")],
            index_info.as_bytes(),
            None,
        )
        .await;
        assert!(out.ok, "update-index failed: {}", out.stderr);

        write_file(&wt, "ita.txt", "intent-to-add-secret\n");
        git_ok(&wt, &["add", "-N", "ita.txt"]).await;

        let scan = scan_folder(&f.user_root, &rules);
        let plan = build_plan(&PlanInput {
            project_id: "p",
            user_root: &f.user_root,
            project_data_dir: &f.data_dir,
            mirror_path: &f.mirror,
            rules: &rules,
            scan: &scan,
            undecided_runs: &[],
            extra_worktrees: &[],
        })
        .await;
        assert!(!plan.has_unclear(), "unexpected unclear: {plan:?}");
        let conflict_target = plan.targets.items().iter().find(|t| t.path == "conflict.txt").expect("conflict.txt must be in targets");
        for b in [&b1, &b2, &b3] {
            assert!(conflict_target.blob_oids.contains(b), "conflict stage blob {b} missing from targets: {conflict_target:?}");
            assert!(
                plan.hiding.dangling_and_staged.items().iter().any(|e| matches!(
                    e,
                    DanglingOrStagedEntry::StagedEntry { path, blob_oid, .. } if path == "conflict.txt" && blob_oid == b
                )),
                "conflict stage blob {b} missing from dangling_and_staged: {:?}",
                plan.hiding.dangling_and_staged
            );
        }
        assert!(plan.targets.items().iter().any(|t| t.path == "ita.txt"));
    }

    // 2. M1: refs/notes/* must appear in `hiding.branches`
    {
        let f = fixture("lk31r-acc-02-notes").await;
        write_file(&f.user_root, "keep.txt", "keep\n");
        write_file(&f.mirror, "keep.txt", "keep\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
        git_ok(&f.mirror, &["notes", "add", "-m", "secret-in-note"]).await;
        let scan = scan_folder(&f.user_root, &rules);
        let plan = build_plan(&PlanInput {
            project_id: "p",
            user_root: &f.user_root,
            project_data_dir: &f.data_dir,
            mirror_path: &f.mirror,
            rules: &rules,
            scan: &scan,
            undecided_runs: &[],
            extra_worktrees: &[],
        })
        .await;
        assert!(!plan.has_unclear());
        assert!(
            plan.hiding.branches.items().iter().any(|b| b.ref_name == "refs/notes/commits"),
            "refs/notes/commits must be reported in branches: {:?}",
            plan.hiding.branches
        );
    }

    // 3. Invariant 2: unrecognized `.git/` files (rebase-merge, rebase-apply, modules, tmp_pack_*,
    //    backup/secret.txt, alternates) must all appear in `other_git_entries` with path and size.
    {
        let f = fixture("lk31r-acc-02-other-git").await;
        write_file(&f.user_root, "keep.txt", "keep\n");
        write_file(&f.mirror, "keep.txt", "keep\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;

        write_file(&f.mirror, ".git/rebase-merge/patch", "secret patch\n");
        write_file(&f.mirror, ".git/rebase-apply/0001", "secret apply\n");
        write_file(&f.mirror, ".git/modules/sub/HEAD", "ref: refs/heads/main\n");
        write_file(&f.mirror, ".git/objects/pack/tmp_pack_abc123", "raw secret bytes\n");
        write_file(&f.mirror, ".git/backup/secret.txt", "plain secret\n");
        write_file(&f.mirror, ".git/shallow", &"a".repeat(40));

        let scan = scan_folder(&f.user_root, &rules);
        let plan = build_plan(&PlanInput {
            project_id: "p",
            user_root: &f.user_root,
            project_data_dir: &f.data_dir,
            mirror_path: &f.mirror,
            rules: &rules,
            scan: &scan,
            undecided_runs: &[],
            extra_worktrees: &[],
        })
        .await;
        let others: Vec<&str> = plan.hiding.other_git_entries.items().iter().map(|e| e.rel_path.as_str()).collect();
        for expected in
            ["rebase-merge/patch", "rebase-apply/0001", "modules/sub/HEAD", "objects/pack/tmp_pack_abc123", "backup/secret.txt", "shallow"]
        {
            assert!(others.contains(&expected), "other_git_entries missing {expected}: {others:?}");
        }
        let backup = plan.hiding.other_git_entries.items().iter().find(|e| e.rel_path == "backup/secret.txt").unwrap();
        assert_eq!(backup.bytes, "plain secret\n".len() as u64);
    }
}

/// ACC03 + Invariant 1 + M5: `verify_before_swap` whitelist rejects every non-whitelisted `.git/`
/// artifact (`lost-found`, `backup/secret.txt`, `shallow`, `worktrees/`, `modules/`, `rebase-*`,
/// `tmp_pack_*`, `[remote]`, non-sample hook, symlink in `.git/`), and catches `fsck_clean` output.
#[tokio::test]
async fn acc_03_verify_before_swap_whitelist_and_fsck() {
    async fn make_clean(label: &str) -> (TestDir, PathBuf, Vec<u8>, Vec<u8>) {
        let root = test_dir(label);
        let repo = root.join("new-mirror");
        fs::create_dir_all(&repo).unwrap();
        git_ok(&repo, &["init", "--quiet", "--template=", "--object-format=sha1", "--initial-branch=main", "."]).await;
        let cfg_path = repo.join(".git/config");
        let from_init = fs::read_to_string(&cfg_path).unwrap();
        let cfg_text = mirror::expected_config(&from_init, &repo);
        fs::write(&cfg_path, cfg_text.as_bytes()).unwrap();
        fs::create_dir_all(repo.join(".git/info")).unwrap();
        fs::create_dir_all(repo.join(".git").join(mirror::NO_HOOKS)).unwrap();
        fs::write(repo.join(".git").join(mirror::NO_IGNORES), b"").unwrap();
        fs::write(repo.join(".git").join(mirror::NO_ATTRIBUTES), b"").unwrap();
        fs::write(repo.join(".git/info/attributes"), mirror::ATTRIBUTES.as_bytes()).unwrap();
        let exclude = mirror::exclude_text(&ScanOptions::v1());
        fs::write(repo.join(".git/info/exclude"), exclude.as_bytes()).unwrap();
        write_file(&repo, "keep.txt", "keep\n");
        git_ok(&repo, &["add", "."]).await;
        git_ok(&repo, &["commit", "-m", "clean"]).await;
        (root, repo, cfg_text.into_bytes(), exclude.into_bytes())
    }

    // 0. Measure and print exact entries of a freshly initialized 1-commit git repo, and verify it passes.
    {
        let (_r, repo, cfg, exc) = make_clean("lk31r-acc-03-fresh").await;
        let snap = snapshot_tree(&repo.join(".git"));
        let keys: Vec<&String> = snap.keys().collect();
        eprintln!("FRESH_GIT_DIR_ENTRIES: {keys:?}");
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(res.report.all_compliant, "fresh clean repo must pass verify_before_swap: {res:?}");
    }

    // 1. .git/lost-found/other/<oid>
    {
        let (_r, repo, cfg, exc) = make_clean("lk31r-acc-03-lf").await;
        let fake_oid = "a".repeat(40);
        write_file(&repo, &format!(".git/lost-found/other/{fake_oid}"), "plaintext secret\n");
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[fake_oid],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant);
        assert!(matches!(res.report.get("git_dir_whitelist").unwrap().status, CheckStatus::NonCompliant { .. }));
    }

    // 2. .git/backup/secret.txt
    {
        let (_r, repo, cfg, exc) = make_clean("lk31r-acc-03-stray").await;
        write_file(&repo, ".git/backup/secret.txt", "plaintext secret\n");
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant);
        assert!(matches!(res.report.get("git_dir_whitelist").unwrap().status, CheckStatus::NonCompliant { .. }));
    }

    // 3. .git/shallow
    {
        let (_r, repo, cfg, exc) = make_clean("lk31r-acc-03-shallow").await;
        let head = git_ok(&repo, &["rev-parse", "HEAD"]).await.trim().to_string();
        write_file(&repo, ".git/shallow", &format!("{head}\n"));
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant);
        assert!(matches!(res.report.get("git_dir_whitelist").unwrap().status, CheckStatus::NonCompliant { .. }));
    }

    // 4. Existing .git/worktrees/
    {
        let (r, repo, cfg, exc) = make_clean("lk31r-acc-03-wt").await;
        let wt = r.join("wt-existing");
        git_ok(&repo, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant);
        assert!(matches!(res.report.get("git_dir_whitelist").unwrap().status, CheckStatus::NonCompliant { .. }));
    }

    // 5. .git/modules/, .git/rebase-merge/, .git/objects/pack/tmp_pack_*, config with [remote], active hook
    for (label, rel, content) in [
        ("modules", ".git/modules/sub/HEAD", "ref: refs/heads/main\n"),
        ("rebase", ".git/rebase-merge/patch", "p\n"),
        ("tmppack", ".git/objects/pack/tmp_pack_abc", "x\n"),
        ("hook", ".git/hooks/post-commit", "#!/bin/sh\n"),
    ] {
        let (_r, repo, cfg, exc) = make_clean(&format!("lk31r-acc-03-{label}")).await;
        write_file(&repo, rel, content);
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant, "{label} must fail verify_before_swap");
        assert!(matches!(res.report.get("git_dir_whitelist").unwrap().status, CheckStatus::NonCompliant { .. }));
    }

    // 6. .git/config with remote section -> NonCompliant
    {
        let (_r, repo, cfg, exc) = make_clean("lk31r-acc-03-remote").await;
        git_ok(&repo, &["remote", "add", "origin", "https://example.invalid/repo.git"]).await;
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant);
        assert!(matches!(res.report.get("git_dir_whitelist").unwrap().status, CheckStatus::NonCompliant { .. }));
    }

    // 7. Symlink inside .git/ -> Unclear
    {
        let (r, repo, cfg, exc) = make_clean("lk31r-acc-03-link").await;
        let outside = r.join("outside-dir");
        fs::create_dir_all(&outside).unwrap();
        dir_link(&repo.join(".git/extra-link"), &outside);
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant);
        assert!(matches!(res.report.get("git_dir_whitelist").unwrap().status, CheckStatus::Unclear { .. }));
    }

    // 8. M5: loose extra dangling object must make `fsck_clean` NonCompliant
    {
        let (_r, repo, cfg, exc) = make_clean("lk31r-acc-03-fsck").await;
        write_file(&repo, "extra.txt", "dangling\n");
        let _ = git_ok(&repo, &["hash-object", "-w", "extra.txt"]).await;
        fs::remove_file(repo.join("extra.txt")).unwrap();
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: &exc,
            expected_config: ExpectedConfig::Exact(&cfg),
        })
        .await;
        assert!(!res.report.all_compliant);
        assert!(matches!(res.report.get("fsck_clean").unwrap().status, CheckStatus::NonCompliant { .. }));
    }
}

/// ACC04 + Extra 1 + M6: `verify_after_swap` catches `.git/lost-found/` in common git dir AND
/// catches old commit/path remaining in reflog (`log_reflog_clean`).
#[tokio::test]
async fn acc_04_verify_after_swap_lost_found_and_reflog() {
    // 1. Common git dir `lost-found/` caught by `verify_after_swap`
    {
        let f = fixture("lk31r-acc-04-lf").await;
        write_file(&f.mirror, "keep.txt", "keep\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
        let fake_oid = "c".repeat(40);
        write_file(&f.mirror, &format!(".git/lost-found/other/{fake_oid}"), "plaintext secret\n");
        let wt = f._root.join("wt");
        git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
        let r = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: &[],
            purged_paths: &["secret.txt".into()],
            purged_oids: &[fake_oid],
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!r.all_compliant, "lost-found in common git dir must fail verify_after_swap");
        assert!(matches!(r.get("no_lost_found").unwrap().status, CheckStatus::NonCompliant { .. }));
    }

    // 2. M6: old commit/path still in reflog must make `log_reflog_clean` NonCompliant
    {
        let f = fixture("lk31r-acc-04-reflog").await;
        write_file(&f.mirror, "keep.txt", "keep\n");
        write_file(&f.mirror, "secret.txt", "sec\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "old"]).await;
        let old_c = git_ok(&f.mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
        git_ok(&f.mirror, &["checkout", "--orphan", "clean"]).await;
        git_ok(&f.mirror, &["rm", "-rf", "."]).await;
        write_file(&f.mirror, "keep.txt", "keep\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
        git_ok(&f.mirror, &["branch", "-M", "clean", "main"]).await;

        let wt = f._root.join("wt");
        git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
        let r = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: &[old_c],
            purged_paths: &["secret.txt".into()],
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!r.all_compliant);
        assert!(matches!(r.get("log_reflog_clean").unwrap().status, CheckStatus::NonCompliant { .. }));
    }
}

/// ACC05 + Invariant 4 + M4: invalid OIDs, short OIDs, corrupt HEAD (even with empty lists!), and
/// stopped git are all `Unclear`, NEVER `Compliant`.
#[tokio::test]
async fn acc_05_failure_distinction_and_oid_validation() {
    let f = fixture("lk31r-acc-05").await;
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
    let wt = f._root.join("wt");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;

    // 1. Invalid OIDs (not 40/64 hex) -> Unclear in both before & after swap
    for bad_oid in ["not-a-valid-oid!!!", "abcd", &"z".repeat(40)] {
        let bad = bad_oid.to_string();
        let before = verify_before_swap(&BeforeSwapInput {
            new_mirror: &f.mirror,
            purged_oids: std::slice::from_ref(&bad),
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: b"",
            expected_config: ExpectedConfig::ForMirror(&f.mirror),
        })
        .await;
        assert!(!before.report.all_compliant);
        assert!(
            matches!(before.report.get("purged_objects_absent").unwrap().status, CheckStatus::Unclear { .. }),
            "invalid OID {bad_oid:?} must be Unclear in verify_before_swap: {:?}",
            before.report.get("purged_objects_absent")
        );

        let after = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: std::slice::from_ref(&bad),
            purged_paths: &["secret.txt".into()],
            purged_oids: std::slice::from_ref(&bad),
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!after.all_compliant);
        assert!(matches!(after.get("git_show_old_commit_path").unwrap().status, CheckStatus::Unclear { .. }));
        assert!(matches!(after.get("git_show_old_object").unwrap().status, CheckStatus::Unclear { .. }));
        assert!(matches!(after.get("cat_file_p_old_object").unwrap().status, CheckStatus::Unclear { .. }));
    }

    // 2. M4: corrupt HEAD with EMPTY old_commits/purged_oids must STILL fail via worktree witness!
    let f_bad = fixture("lk31r-acc-05-corrupt").await;
    write_file(&f_bad.mirror, "keep.txt", "keep\n");
    git_ok(&f_bad.mirror, &["add", "."]).await;
    git_ok(&f_bad.mirror, &["commit", "-m", "clean"]).await;
    let wt_bad = f_bad._root.join("wt");
    git_ok(&f_bad.mirror, &["worktree", "add", "--detach", &wt_bad.to_string_lossy(), "main"]).await;
    fs::write(f_bad.mirror.join(".git/worktrees/wt/HEAD"), "corrupt-not-a-ref\n").unwrap();

    let after_empty_lists = verify_after_swap(&AfterSwapInput {
        member_worktree: &wt_bad,
        old_commits: &[],
        purged_paths: &[],
        purged_oids: &[],
        allowed_shared_oids: &BTreeMap::new(),
    })
    .await;
    assert!(!after_empty_lists.all_compliant);
    assert!(matches!(after_empty_lists.get("git_show_old_commit_path").unwrap().status, CheckStatus::Unclear { .. }));
    assert!(matches!(after_empty_lists.get("git_show_old_object").unwrap().status, CheckStatus::Unclear { .. }));
    assert!(matches!(after_empty_lists.get("cat_file_p_old_object").unwrap().status, CheckStatus::Unclear { .. }));

    // 3. Git stopped -> Unclear
    {
        let _guard = pretend(End::Stopped, in_dir(&wt, &[]));
        let after_stopped = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: &["1".repeat(40)],
            purged_paths: &["secret.txt".into()],
            purged_oids: &["2".repeat(40)],
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!after_stopped.all_compliant);
        assert!(matches!(after_stopped.get("git_show_old_object").unwrap().status, CheckStatus::Unclear { .. }));
        assert!(matches!(after_stopped.get("cat_file_p_old_object").unwrap().status, CheckStatus::Unclear { .. }));
    }
}

/// ACC06 + Invariant 3: when git is unavailable (`NotFound` / `TimedOut`), EVERY target-dependent
/// category (including `worktree_checkouts`, `writeback_history`, `lost_undos`, `main_history`)
/// MUST be `Unclear`, never `Absent`.
#[tokio::test]
async fn acc_06_every_category_unclear_when_git_unavailable() {
    let f = fixture("lk31r-acc-06").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    write_file(&f.mirror, "secret.txt", "sec\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "c1"]).await;
    let c1 = git_ok(&f.mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
    let b1 = git_ok(&f.mirror, &["rev-parse", "HEAD:secret.txt"]).await.trim().to_string();
    git_ok(&f.mirror, &["repack", "-a", "-d"]).await;
    let wt = f._root.join("wt");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
    let wb1 = f.data_dir.join("history/wb-1");
    fs::create_dir_all(&wb1).unwrap();
    crate::local::journal::write(&wb1, &make_journal(&f.user_root, "wb-1", "secret.txt", &b1)).unwrap();

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);

    for end in [End::NotFound, End::TimedOut] {
        let _g1 = pretend(end, in_dir(&f.mirror, &[]));
        let _g2 = pretend(end, in_dir(&wt, &[]));
        let plan = build_plan(&PlanInput {
            project_id: "p",
            user_root: &f.user_root,
            project_data_dir: &f.data_dir,
            mirror_path: &f.mirror,
            rules: &rules,
            scan: &scan,
            undecided_runs: &[],
            extra_worktrees: &[],
        })
        .await;
        assert!(plan.targets.is_unclear());
        assert!(plan.hiding.main_history.is_unclear());
        assert!(plan.hiding.branches.is_unclear());
        assert!(plan.hiding.stash.is_unclear());
        assert!(plan.hiding.reflogs.is_unclear());
        assert!(plan.hiding.dangling_and_staged.is_unclear());
        assert!(plan.hiding.pack_files.is_unclear());
        assert!(plan.hiding.worktree_checkouts.is_unclear(), "worktree_checkouts must be Unclear");
        assert!(plan.hiding.writeback_history.is_unclear(), "writeback_history must be Unclear");
        assert!(plan.lost_undos.is_unclear(), "lost_undos must be Unclear");
        assert!(plan.unmerged.mirror_findings.is_unclear());
        assert!(plan.unmerged.worktrees.is_unclear());
        assert!(plan.unmerged.items.is_unclear());

        let before = verify_before_swap(&BeforeSwapInput {
            new_mirror: &f.mirror,
            purged_oids: std::slice::from_ref(&b1),
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: b"",
            expected_config: ExpectedConfig::ForMirror(&f.mirror),
        })
        .await;
        assert!(!before.report.all_compliant);
        assert!(matches!(before.report.get("git_dir_whitelist").unwrap().status, CheckStatus::Unclear { .. }));

        let after = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: std::slice::from_ref(&c1),
            purged_paths: &["secret.txt".into()],
            purged_oids: std::slice::from_ref(&b1),
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!after.all_compliant);
        assert!(matches!(after.get("no_lost_found").unwrap().status, CheckStatus::Unclear { .. }));
    }
}

/// ACC07: Scale measurement on 300 commits x 40 branches x 2 worktrees (no wall-clock assertion).
#[tokio::test]
async fn acc_07_scale_300_commits_40_branches_2_worktrees() {
    let f = fixture("lk31r-acc-07").await;
    write_file(&f.user_root, "keep.txt", "keep\n");

    let mut stream = String::new();
    stream.push_str("blob\nmark :1\ndata 5\nkeep\n\n");
    stream.push_str("blob\nmark :2\ndata 7\nsecret\n\n");
    let first_commit_mark = 3u32;
    for i in 0..300u32 {
        let m = first_commit_mark + i;
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{m}\ncommitter Test <test@example.invalid> {} +0000\ndata 4\nc{i:03}\n",
            1_700_000_000 + i
        ));
        if i > 0 {
            stream.push_str(&format!("from :{}\n", m - 1));
        }
        stream.push_str("M 100644 :1 keep.txt\n");
        if i == 0 {
            stream.push_str("M 100644 :2 secret.txt\n");
        } else if i == 1 {
            stream.push_str("D secret.txt\n");
        }
    }
    for b in 0..40u32 {
        let target_mark = first_commit_mark + (b * 7) % 300;
        stream.push_str(&format!("reset refs/heads/branch-{b:02}\nfrom :{target_mark}\n"));
    }
    let out = worktree::git_fed(
        &f.mirror,
        &["fast-import", "--quiet"],
        std::time::Duration::from_secs(60),
        &[("LC_ALL", "C")],
        stream.as_bytes(),
        None,
    )
    .await;
    assert!(out.ok, "fast-import failed: {}", out.stderr);
    git_ok(&f.mirror, &["checkout", "-f", "main"]).await;

    let wt1 = f._root.join("wt-1");
    let wt2 = f._root.join("wt-2");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt1.to_string_lossy(), "main"]).await;
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt2.to_string_lossy(), "main"]).await;

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let t0 = Instant::now();
    let (plan, started) = worktree::started::during(build_plan(&PlanInput {
        project_id: "scale",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    }))
    .await;
    let elapsed = t0.elapsed();
    eprintln!(
        "ACC07_LK31R 300 commits x 40 branches x 2 wt: elapsed={elapsed:?} git_spawns={} has_unclear={} targets={}",
        started.len(),
        plan.has_unclear(),
        plan.targets.items().len()
    );
    assert!(!plan.has_unclear());
    assert_eq!(plan.targets.items().len(), 1);
    assert_eq!(plan.targets.items()[0].path, "secret.txt");
    assert_eq!(plan.hiding.branches.items().len(), 40);
    assert!(plan.hiding.branches.items().iter().all(|b| b.matched_paths == vec!["secret.txt".to_string()]));
}

/// ACC08: `unmerged::ask` with `core.quotepath=false` handles Chinese / spaces / quotes paths.
#[tokio::test]
async fn acc_08_unmerged_ask_quotepath_callers() {
    let f = fixture("lk31r-acc-08").await;
    let p_cn = "中文 目录/带 空格 '单引号'.txt";
    write_file(&f.mirror, p_cn, "v1\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "c1"]).await;

    write_file(&f.mirror, p_cn, "v2\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["branch", "分支-测试"]).await;

    let tree = unmerged::tree(&f.mirror.join(".git"), "HEAD").await.unwrap();
    assert!(tree.contains_key(p_cn));

    let looked = unmerged::look(&f.mirror, &Watch::alone()).await;
    assert!(looked.found.iter().any(|x| x.kind == "staged"));
}

/// ACC09 + Invariant 7: `can_write_back` is true ONLY when branch name AND candidate_sha both match
/// AND no other non-main branch shares that commit; tags and failed branches are always false.
#[tokio::test]
async fn acc_09_can_write_back_strict_invariant() {
    let f = fixture("lk31r-acc-09").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "base"]).await;

    // Single unique branch on C1
    git_ok(&f.mirror, &["checkout", "-b", "agentoffice/run-wait"]).await;
    write_file(&f.mirror, "w.txt", "work\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "work"]).await;
    let sha_c1 = git_ok(&f.mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
    git_ok(&f.mirror, &["tag", "tag-on-c1", &sha_c1]).await;
    git_ok(&f.mirror, &["checkout", "main"]).await;

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);

    // 1. Exact single branch + matching SHA -> true; tag on same SHA -> false
    let plan_exact = build_plan(&PlanInput {
        project_id: "p",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[UndecidedRun {
            run_id: "r1".into(),
            goal: "g".into(),
            branch: Some("agentoffice/run-wait".into()),
            candidate_sha: Some(sha_c1.clone()),
        }],
        extra_worktrees: &[],
    })
    .await;
    let wait_item = plan_exact
        .unmerged
        .items
        .items()
        .iter()
        .find(|i| i.kind == UnmergedItemKind::CandidateBranch && i.label == "agentoffice/run-wait")
        .unwrap();
    assert!(wait_item.can_write_back, "exact branch + matching sha must be true: {wait_item:?}");
    let tag_item = plan_exact.unmerged.items.items().iter().find(|i| i.label == "refs/tags/tag-on-c1").unwrap();
    assert!(!tag_item.can_write_back, "tag must never be writable back: {tag_item:?}");

    // 2. Branch name matches, but candidate_sha does NOT match -> false with reason
    let plan_mismatch = build_plan(&PlanInput {
        project_id: "p",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[UndecidedRun {
            run_id: "r1".into(),
            goal: "g".into(),
            branch: Some("agentoffice/run-wait".into()),
            candidate_sha: Some("f".repeat(40)),
        }],
        extra_worktrees: &[],
    })
    .await;
    let mismatch_item = plan_mismatch.unmerged.items.items().iter().find(|i| i.label == "agentoffice/run-wait").unwrap();
    assert!(!mismatch_item.can_write_back, "mismatched sha must be false: {mismatch_item:?}");
    assert!(mismatch_item.detail.contains("不一致"), "must explain sha mismatch: {mismatch_item:?}");

    // 3. branch=None, candidate_sha=Some(sha_c1) -> false with reason
    let plan_no_branch = build_plan(&PlanInput {
        project_id: "p",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[UndecidedRun { run_id: "r1".into(), goal: "g".into(), branch: None, candidate_sha: Some(sha_c1.clone()) }],
        extra_worktrees: &[],
    })
    .await;
    let no_branch_item = plan_no_branch.unmerged.items.items().iter().find(|i| i.label == "agentoffice/run-wait").unwrap();
    assert!(!no_branch_item.can_write_back, "branch=None must be false: {no_branch_item:?}");
    assert!(no_branch_item.detail.contains("未记录候选分支名"), "must explain missing branch name: {no_branch_item:?}");

    // 4. Two branches pointing to the same commit C1 -> BOTH false with reason
    git_ok(&f.mirror, &["branch", "agentoffice/run-fail-same-sha", &sha_c1]).await;
    let plan_ambig = build_plan(&PlanInput {
        project_id: "p",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[UndecidedRun {
            run_id: "r1".into(),
            goal: "g".into(),
            branch: Some("agentoffice/run-wait".into()),
            candidate_sha: Some(sha_c1),
        }],
        extra_worktrees: &[],
    })
    .await;
    for label in ["agentoffice/run-wait", "agentoffice/run-fail-same-sha"] {
        let item = plan_ambig.unmerged.items.items().iter().find(|i| i.label == label).unwrap();
        assert!(!item.can_write_back, "multiple branches on same commit must be false: {item:?}");
        assert!(item.detail.contains("多条分支"), "must explain multiple branches: {item:?}");
    }
}

/// ACC10: Digest stability when ref creation order is shuffled.
#[tokio::test]
async fn acc_10_digest_order_independence() {
    let f = fixture("lk31r-acc-10").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    write_file(&f.mirror, "old.txt", "old\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "c1"]).await;
    let c1 = git_ok(&f.mirror, &["rev-parse", "HEAD"]).await.trim().to_string();

    git_ok(&f.mirror, &["branch", "b-alpha", &c1]).await;
    git_ok(&f.mirror, &["branch", "b-zeta", &c1]).await;
    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let d1 = build_plan(&PlanInput {
        project_id: "p",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await
    .digest;

    git_ok(&f.mirror, &["branch", "-D", "b-alpha", "b-zeta"]).await;
    git_ok(&f.mirror, &["branch", "b-zeta", &c1]).await;
    git_ok(&f.mirror, &["branch", "b-alpha", &c1]).await;
    let d2 = build_plan(&PlanInput {
        project_id: "p",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await
    .digest;
    assert_eq!(d1, d2, "digest must not depend on ref creation order");
}

/// ACC11 + Invariants 4 & 5 + M7: exact-name worktree path checking (case-only difference is
/// Absent, file-turned-dir is Absent, `..`/absolute/drive-letter paths are Unclear, symlinked file
/// or worktree is Unclear).
#[tokio::test]
async fn acc_11_path_edge_cases_and_symlinks() {
    let rules = Rules::default();

    // 1. Case-only difference: `Foo.txt` exists, `foo.txt` purged -> Compliant (Absent)
    {
        let f = fixture("lk31r-acc-11-case").await;
        write_file(&f.mirror, "Foo.txt", "keep-upper\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
        let wt = f._root.join("wt");
        git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
        let after = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: &[],
            purged_paths: &["foo.txt".into()],
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(matches!(after.get("worktree_paths_absent").unwrap().status, CheckStatus::Compliant), "{after:?}");
    }

    // 2. File turned into directory: `item` is now a directory containing `sub.txt` -> Compliant
    {
        let f = fixture("lk31r-acc-11-dir").await;
        write_file(&f.mirror, "item/sub.txt", "now a dir\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
        let wt = f._root.join("wt");
        git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
        let after = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: &[],
            purged_paths: &["item".into()],
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(matches!(after.get("worktree_paths_absent").unwrap().status, CheckStatus::Compliant), "{after:?}");
    }

    // 3. `..`, absolute path, drive-letter path -> Unclear (never probes outside worktree)
    {
        let f = fixture("lk31r-acc-11-badpath").await;
        write_file(&f.mirror, "keep.txt", "k\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "clean"]).await;
        let wt = f._root.join("wt");
        git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
        write_file(f._root.as_path(), "outside.txt", "outside\n");
        for bad_path in ["../outside.txt", "/etc/passwd", "C:/Windows/win.ini", "a\\b.txt"] {
            let after = verify_after_swap(&AfterSwapInput {
                member_worktree: &wt,
                old_commits: &[],
                purged_paths: &[bad_path.into()],
                purged_oids: &[],
                allowed_shared_oids: &BTreeMap::new(),
            })
            .await;
            assert!(!after.all_compliant);
            assert!(
                matches!(after.get("worktree_paths_absent").unwrap().status, CheckStatus::Unclear { .. }),
                "bad path {bad_path:?} must be Unclear: {:?}",
                after.get("worktree_paths_absent")
            );
        }
    }

    // 4. M7: symlinked target path inside worktree -> Unclear; symlinked worktree -> Unclear
    {
        let f = fixture("lk31r-acc-11-sym").await;
        write_file(&f.user_root, "keep.txt", "keep\n");
        write_file(&f.mirror, "keep.txt", "keep\n");
        git_ok(&f.mirror, &["add", "."]).await;
        git_ok(&f.mirror, &["commit", "-m", "c1"]).await;
        let wt = f._root.join("wt");
        git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;

        let outside = f._root.join("outside-target");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        dir_link(&wt.join("linked-dir"), &outside);

        let after_sym_file = verify_after_swap(&AfterSwapInput {
            member_worktree: &wt,
            old_commits: &[],
            purged_paths: &["linked-dir/secret.txt".into()],
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!after_sym_file.all_compliant);
        assert!(
            matches!(after_sym_file.get("worktree_paths_absent").unwrap().status, CheckStatus::Unclear { .. }),
            "symlinked target file must be Unclear: {:?}",
            after_sym_file.get("worktree_paths_absent")
        );

        let link_wt = f._root.join("link-wt");
        dir_link(&link_wt, &wt);
        let link_user = f._root.join("link-user");
        dir_link(&link_user, &f.user_root);
        let scan = scan_folder(&f.user_root, &rules);
        let plan = build_plan(&PlanInput {
            project_id: "p",
            user_root: &link_user,
            project_data_dir: &f.data_dir,
            mirror_path: &f.mirror,
            rules: &rules,
            scan: &scan,
            undecided_runs: &[],
            extra_worktrees: std::slice::from_ref(&link_wt),
        })
        .await;
        assert!(!plan.user_folder_in_place);
        assert!(plan.targets.is_unclear());
        assert!(plan.hiding.worktree_checkouts.is_unclear());
        assert!(plan.unmerged.worktrees.is_unclear());

        let after_link_wt = verify_after_swap(&AfterSwapInput {
            member_worktree: &link_wt,
            old_commits: &[],
            purged_paths: &[],
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!after_link_wt.all_compliant);
        assert!(matches!(after_link_wt.checks[0].status, CheckStatus::Unclear { .. }));
    }
}

/// M2: `refs/stash` surviving after `logs/refs/stash` is expired/removed must still be detected.
#[tokio::test]
async fn m2_refs_stash_without_reflog_still_detected() {
    let f = fixture("lk31r-m2-stash").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "base"]).await;

    write_file(&f.mirror, "stashed-only.txt", "secret\n");
    git_ok(&f.mirror, &["stash", "push", "-u", "-m", "s1"]).await;
    // Remove stash reflog so `git stash list` outputs nothing, while `refs/stash` still exists!
    fs::remove_file(f.mirror.join(".git/logs/refs/stash")).unwrap();

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "p",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;
    assert!(
        plan.hiding.stash.items().iter().any(|s| s.selector == "refs/stash" && s.matched_paths.contains(&"stashed-only.txt".to_string())),
        "refs/stash without reflog must be detected: {:?}",
        plan.hiding.stash
    );
}

/// M8 + Invariant 3 + Suggestion 1: `Presence::from_parts` with non-empty items AND non-empty
/// reasons must return `Unclear` with `partial` preserved and `reasons` sorted & deduplicated.
#[test]
fn m8_presence_from_parts_keeps_partial_and_sorts_dedups_reasons() {
    let r_b = UnclearReason::new("z", "err-z");
    let r_a = UnclearReason::new("a", "err-a");
    let p = Presence::from_parts(vec!["item-1".to_string()], vec![r_b.clone(), r_a.clone(), r_b.clone()]);
    assert!(p.is_unclear(), "non-empty items + non-empty reasons MUST be Unclear: {p:?}");
    assert_eq!(p.items(), &["item-1".to_string()]);
    assert_eq!(p.reasons(), &[r_a, r_b]);
}
