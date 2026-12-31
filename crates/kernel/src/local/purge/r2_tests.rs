//! LK31R2 tests: strict content verification for `.git/config`, `info/exclude`, `description`,
//! `COMMIT_EDITMSG`, `hooks/*.sample`, `.git/index` vs `main` tree, and `scan_other_git_entries`
//! symmetry. All tests use real temporary Git repositories.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::plan::{PlanInput, build_plan};
use super::verify::{BeforeSwapInput, CheckStatus, verify_before_swap};
use crate::local::rules::Rules;
use crate::local::scan::{self, Native, ScanOptions, ScanReport};
use crate::process::pretend::{End, in_dir, pretend};
use crate::util::{TestDir, test_dir};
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

async fn make_clean(label: &str) -> (TestDir, PathBuf) {
    let root = test_dir(label);
    let repo = root.join("new-mirror");
    init_repo(&repo).await;
    write_file(&repo, "keep.txt", "keep\n");
    git_ok(&repo, &["add", "."]).await;
    git_ok(&repo, &["commit", "-m", "clean"]).await;
    (root, repo)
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

/// Real-git probe: prints actual `.git/config`, `.git/description`, `.git/info/exclude`,
/// `.git/COMMIT_EDITMSG`, and `hooks/*.sample` sizes on the host platform, and asserts that a
/// freshly built 1-commit repository passes `verify_before_swap`.
#[tokio::test]
async fn r2_fresh_repo_passes_and_records_real_git_facts() {
    let (_r, repo) = make_clean("lk31r2-fresh").await;
    let config = fs::read_to_string(repo.join(".git/config")).unwrap();
    let description = fs::read_to_string(repo.join(".git/description")).unwrap();
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    let commit_msg = fs::read_to_string(repo.join(".git/COMMIT_EDITMSG")).unwrap();

    let mut samples: Vec<(String, u64)> = Vec::new();
    for entry in fs::read_dir(repo.join(".git/hooks")).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let len = entry.metadata().unwrap().len();
        samples.push((name, len));
    }
    samples.sort();
    let max_sample = samples.iter().map(|(_, n)| *n).max().unwrap_or(0);
    eprintln!("R2_REAL_CONFIG:\n{config}---END_CONFIG---");
    eprintln!("R2_REAL_DESCRIPTION: {description:?}");
    eprintln!("R2_REAL_EXCLUDE_LINES: {}", exclude.lines().count());
    eprintln!("R2_REAL_COMMIT_EDITMSG: {commit_msg:?}");
    eprintln!("R2_REAL_HOOK_SAMPLES ({}, max={}B): {samples:?}", samples.len(), max_sample);

    let res = verify_before_swap(&BeforeSwapInput {
        new_mirror: &repo,
        purged_oids: &[],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
    })
    .await;
    assert!(res.report.all_compliant, "fresh clean repo must pass verify_before_swap: {res:?}");
}

/// Item 1: every `.git/config` hole must be rejected as `NonCompliant` (or `Unclear` when unreadable).
#[tokio::test]
async fn r2_config_holes_rejected() {
    let base_valid = "\
[core]
\trepositoryformatversion = 0
\tfilemode = false
\tbare = false
\tlogallrefupdates = true
\tsymlinks = false
\tignorecase = true
\tautocrlf = false
\tquotepath = false
[user]
\tname = Test
\temail = test@example.invalid
[commit]
\tgpgsign = false
";

    let bad_cases: &[(&str, &str)] = &[
        ("key-without-equals", &format!("{base_valid}[core]\n\tbare\n")),
        ("section-trailing-comment", "[core] ; trailing comment\n\trepositoryformatversion = 0\n\tbare = false\n"),
        ("section-trailing-kv", "[core] bare = true\n\trepositoryformatversion = 0\n"),
        ("core-unknown-pager", &format!("{base_valid}[core]\n\tpager = cat\n")),
        ("core-unknown-editor", &format!("{base_valid}[core]\n\teditor = vi\n")),
        ("core-unknown-askpass", &format!("{base_valid}[core]\n\taskPass = /bin/true\n")),
        ("core-unknown-gitproxy", &format!("{base_valid}[core]\n\tgitProxy = /bin/true\n")),
        ("core-unknown-untrackedcache", &format!("{base_valid}[core]\n\tuntrackedCache = true\n")),
        ("user-unknown-key", &format!("{base_valid}[user]\n\tsigningkey = ABCDEF\n")),
        ("commit-unknown-key", &format!("{base_valid}[commit]\n\ttemplate = /tmp/t\n")),
        ("commit-gpgsign-true", "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[commit]\n\tgpgsign = true\n"),
        ("value-line-continuation", "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[user]\n\tname = Test \\\n\tExtra\n"),
        ("value-quoted", "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[user]\n\tname = \"Test\"\n"),
    ];

    let (_r, repo) = make_clean("lk31r2-cfg-holes").await;
    let cfg_path = repo.join(".git/config");
    for (label, content) in bad_cases {
        fs::write(&cfg_path, content).unwrap();
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        let item = res.report.get("git_dir_whitelist").unwrap();
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "config hole {label} must be NonCompliant, got: {item:?}");
    }

    // Key-value before any section: git itself rejects it (Unclear) and parser rejects it directly.
    let kv_before_section = "bare = false\n[core]\n\trepositoryformatversion = 0\n";
    assert!(super::git_dir::check_clean_git_config(kv_before_section).is_some());
    fs::write(&cfg_path, kv_before_section).unwrap();
    let res_kv = verify_before_swap(&BeforeSwapInput {
        new_mirror: &repo,
        purged_oids: &[],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
    })
    .await;
    assert!(!res_kv.report.all_compliant);
    assert!(matches!(
        res_kv.report.get("git_dir_whitelist").unwrap().status,
        CheckStatus::NonCompliant { .. } | CheckStatus::Unclear { .. }
    ));

    // Non-UTF-8 (unreadable as UTF-8 text) config -> Unclear.
    fs::write(&cfg_path, [0xffu8, 0xfe, 0x00, 0x80]).unwrap();
    let res = verify_before_swap(&BeforeSwapInput {
        new_mirror: &repo,
        purged_oids: &[],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
    })
    .await;
    let item = res.report.get("git_dir_whitelist").unwrap();
    assert!(matches!(item.status, CheckStatus::Unclear { .. }), "unreadable config must be Unclear, got: {item:?}");
}

/// Item 1: `.git/config` produced by `git init -b main` on Windows (measured on this host), Linux,
/// and macOS (documented `git init` keys; not run on real Linux/macOS here, CI will run them) must
/// all be accepted as `Compliant`.
#[tokio::test]
async fn r2_config_three_platforms_compliant() {
    let (_r, repo) = make_clean("lk31r2-cfg-platforms").await;
    let cfg_path = repo.join(".git/config");

    // 1. Real Windows config from `git init -b main` + module `git config` calls.
    let windows_real = fs::read_to_string(&cfg_path).unwrap();

    // 2. Linux `git init` documented keys (not run on real Linux here; CI will run on Linux).
    let linux_doc = "\
[core]
\trepositoryformatversion = 0
\tfilemode = true
\tbare = false
\tlogallrefupdates = true
\tautocrlf = false
\tquotepath = false
[user]
\tname = Test
\temail = test@example.invalid
[commit]
\tgpgsign = false
";

    // 3. macOS `git init` documented keys (not run on real macOS here; CI will run on macOS).
    let macos_doc = "\
[core]
\trepositoryformatversion = 0
\tfilemode = true
\tbare = false
\tlogallrefupdates = true
\tignorecase = true
\tprecomposeunicode = true
\tautocrlf = false
\tquotepath = false
[user]
\tname = Test
\temail = test@example.invalid
[commit]
\tgpgsign = false
";

    for (label, content) in [("windows-real", windows_real.as_str()), ("linux-doc", linux_doc), ("macos-doc", macos_doc)] {
        fs::write(&cfg_path, content).unwrap();
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        let item = res.report.get("git_dir_whitelist").unwrap();
        assert!(matches!(item.status, CheckStatus::Compliant), "platform config {label} must be Compliant, got: {item:?}");
    }
}

/// Item 2: content verification for `info/exclude`, `description`, `COMMIT_EDITMSG`, and
/// `hooks/*.sample` (known names + size limit + readability).
#[tokio::test]
async fn r2_git_dir_content_checks() {
    // 1. info/exclude: non-comment line -> NonCompliant; comments/blanks only -> Compliant; invalid UTF-8 -> Unclear.
    {
        let (_r, repo) = make_clean("lk31r2-exclude").await;
        let p = repo.join(".git/info/exclude");
        fs::write(&p, "# comment\n\nsecret.txt\n").unwrap();
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        let item = res.report.get("git_dir_whitelist").unwrap();
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "info/exclude non-comment must be NonCompliant: {item:?}");

        fs::write(&p, "# comment 1\n\n# comment 2\n").unwrap();
        let res_ok = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(res_ok.report.all_compliant, "comment-only info/exclude must be Compliant: {res_ok:?}");

        fs::write(&p, [0xffu8, 0xfe]).unwrap();
        let res_unclear = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(matches!(res_unclear.report.get("git_dir_whitelist").unwrap().status, CheckStatus::Unclear { .. }));
    }

    // 2. description: modified -> NonCompliant; empty -> Compliant; invalid UTF-8 -> Unclear.
    {
        let (_r, repo) = make_clean("lk31r2-desc").await;
        let p = repo.join(".git/description");
        fs::write(&p, "custom secret repo description\n").unwrap();
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        let item = res.report.get("git_dir_whitelist").unwrap();
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "custom description must be NonCompliant: {item:?}");

        fs::write(&p, "").unwrap();
        let res_empty = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(res_empty.report.all_compliant, "empty description must be Compliant: {res_empty:?}");

        fs::write(&p, [0xffu8, 0xfe]).unwrap();
        let res_unclear = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(matches!(res_unclear.report.get("git_dir_whitelist").unwrap().status, CheckStatus::Unclear { .. }));
    }

    // 3. COMMIT_EDITMSG: mismatch -> NonCompliant; trailing whitespace allowed -> Compliant; invalid UTF-8 -> Unclear.
    {
        let (_r, repo) = make_clean("lk31r2-commitmsg").await;
        let p = repo.join(".git/COMMIT_EDITMSG");
        fs::write(&p, "old leaked commit message\n").unwrap();
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        let item = res.report.get("git_dir_whitelist").unwrap();
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "mismatched COMMIT_EDITMSG must be NonCompliant: {item:?}");

        fs::write(&p, "clean\n\n").unwrap();
        let res_ok = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(res_ok.report.all_compliant, "matching COMMIT_EDITMSG must be Compliant: {res_ok:?}");

        fs::write(&p, [0xffu8, 0xfe]).unwrap();
        let res_unclear = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(matches!(res_unclear.report.get("git_dir_whitelist").unwrap().status, CheckStatus::Unclear { .. }));
    }

    // 4. hooks/*.sample: unknown sample name -> NonCompliant; oversized known sample -> NonCompliant.
    {
        let (_r, repo) = make_clean("lk31r2-hooks").await;
        write_file(&repo, ".git/hooks/x.sample", "#!/bin/sh\necho secret\n");
        let res_unknown = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        let item = res_unknown.report.get("git_dir_whitelist").unwrap();
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "unknown hooks/x.sample must be NonCompliant: {item:?}");
        fs::remove_file(repo.join(".git/hooks/x.sample")).unwrap();

        // Known sample name exceeding size limit (16 KiB) -> NonCompliant.
        let big = "a".repeat(20 * 1024);
        write_file(&repo, ".git/hooks/pre-commit.sample", &big);
        let res_big = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        let item_big = res_big.report.get("git_dir_whitelist").unwrap();
        assert!(matches!(item_big.status, CheckStatus::NonCompliant { .. }), "oversized hook sample must be NonCompliant: {item_big:?}");
    }
}

/// Item 3: `.git/index` must match `refs/heads/main` tree entry-for-entry (path, oid, mode, stage 0 only).
#[tokio::test]
async fn r2_index_matches_main_tree() {
    // 1. Extra staged path sharing the SAME blob as `keep.txt` (so object set still matches main!) -> NonCompliant.
    {
        let (_r, repo) = make_clean("lk31r2-idx-extra").await;
        write_file(&repo, "old-secret-name.txt", "keep\n");
        git_ok(&repo, &["add", "old-secret-name.txt"]).await;
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(!res.report.all_compliant);
        let item = res.report.get("index_matches_main").expect("index_matches_main check must exist");
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "extra index path must be NonCompliant: {item:?}");
    }

    // 2. Missing entry in index (`git rm --cached keep.txt`) -> NonCompliant.
    {
        let (_r, repo) = make_clean("lk31r2-idx-missing").await;
        git_ok(&repo, &["rm", "--cached", "keep.txt"]).await;
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(!res.report.all_compliant);
        let item = res.report.get("index_matches_main").expect("index_matches_main check must exist");
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "missing index path must be NonCompliant: {item:?}");
    }

    // 3. Mode mismatch in index (100755 vs 100644) -> NonCompliant.
    {
        let (_r, repo) = make_clean("lk31r2-idx-mode").await;
        git_ok(&repo, &["update-index", "--chmod=+x", "keep.txt"]).await;
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(!res.report.all_compliant);
        let item = res.report.get("index_matches_main").expect("index_matches_main check must exist");
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "mode mismatch in index must be NonCompliant: {item:?}");
    }

    // 4. Non-zero conflict stage (stage 1) -> NonCompliant.
    {
        let (_r, repo) = make_clean("lk31r2-idx-stage").await;
        let blob = git_ok(&repo, &["rev-parse", "HEAD:keep.txt"]).await.trim().to_string();
        let line = format!("100644 {blob} 1\tkeep.txt\n");
        let out = worktree::git_fed(
            &repo,
            &["update-index", "--index-info"],
            std::time::Duration::from_secs(15),
            &[("LC_ALL", "C")],
            line.as_bytes(),
            None,
        )
        .await;
        assert!(out.ok, "update-index failed: {}", out.stderr);
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(!res.report.all_compliant);
        let item = res.report.get("index_matches_main").expect("index_matches_main check must exist");
        assert!(matches!(item.status, CheckStatus::NonCompliant { .. }), "non-zero stage in index must be NonCompliant: {item:?}");
    }

    // 5. Git unavailable -> Unclear.
    {
        let (_r, repo) = make_clean("lk31r2-idx-unclear").await;
        let _guard = pretend(End::NotFound, in_dir(&repo, &[]));
        let res = verify_before_swap(&BeforeSwapInput {
            new_mirror: &repo,
            purged_oids: &[],
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
        })
        .await;
        assert!(!res.report.all_compliant);
        let item = res.report.get("index_matches_main").expect("index_matches_main check must exist");
        assert!(matches!(item.status, CheckStatus::Unclear { .. }), "git unavailable must make index_matches_main Unclear: {item:?}");
    }
}

/// Item 4: `scan_other_git_entries` lists files whose contents are NOT read by any other category
/// (`COMMIT_EDITMSG`, `info/exclude`, `description`, `config`, `hooks/*.sample`,
/// `worktrees/<id>/COMMIT_EDITMSG`, `worktrees/<id>/refs/**`, non-HEAD `worktrees/<id>/logs/**`),
/// while excluding files whose contents ARE inspected by dedicated categories (`packed-refs`,
/// `index`, `worktrees/<id>/index`, `worktrees/<id>/logs/HEAD`).
#[tokio::test]
async fn r2_other_git_entries_symmetry() {
    let root = test_dir("lk31r2-other-sym");
    let user_root = root.join("user");
    let data_dir = root.join("data");
    let mirror = data_dir.join("mirror");
    fs::create_dir_all(&user_root).unwrap();
    init_repo(&mirror).await;

    write_file(&user_root, "keep.txt", "keep\n");
    write_file(&mirror, "keep.txt", "keep\n");
    git_ok(&mirror, &["add", "."]).await;
    git_ok(&mirror, &["commit", "-m", "initial"]).await;
    git_ok(&mirror, &["pack-refs", "--all"]).await;

    let wt = root.join("wt-1");
    git_ok(&mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "main"]).await;
    // Create a worktree COMMIT_EDITMSG and a valid per-worktree ref file.
    let head_sha = git_ok(&mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
    let wt_git_dir = mirror.join(".git/worktrees/wt-1");
    fs::write(wt_git_dir.join("COMMIT_EDITMSG"), "old wt commit msg\n").unwrap();
    write_file(&wt_git_dir, "refs/worktree/extra", &format!("{head_sha}\n"));

    let rules = Rules::default();
    let scan = scan_folder(&user_root, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "p-sym",
        user_root: &user_root,
        project_data_dir: &data_dir,
        mirror_path: &mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;
    assert!(!plan.has_unclear(), "unexpected unclear: {plan:?}");

    let others: Vec<&str> = plan.hiding.other_git_entries.items().iter().map(|e| e.rel_path.as_str()).collect();
    for must_list in [
        "COMMIT_EDITMSG",
        "config",
        "description",
        "info/exclude",
        "hooks/pre-commit.sample",
        "worktrees/wt-1/COMMIT_EDITMSG",
        "worktrees/wt-1/refs/worktree/extra",
    ] {
        assert!(others.contains(&must_list), "other_git_entries must list unread file {must_list}: {others:?}");
    }
    for must_not_list in ["packed-refs", "index", "worktrees/wt-1/index", "worktrees/wt-1/logs/HEAD"] {
        assert!(!others.contains(&must_not_list), "other_git_entries must NOT list owned file {must_not_list}: {others:?}");
    }
}
