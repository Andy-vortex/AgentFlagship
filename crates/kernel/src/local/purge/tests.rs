//! Real-git tests for `local::purge::plan` and `local::purge::verify` (LK3-1).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::plan::{
    BranchHidingEntry, DanglingOrStagedEntry, LostFoundEntry, LostUndo, MainHistoryEntry, MirrorFinding, OtherGitEntry, PackFileEntry,
    PlanInput, Presence, PurgeTarget, ReflogHidingEntry, StashHidingEntry, UnclearReason, UndecidedRun, UnmergedItem, UnmergedItemKind,
    UserBackupEntry, UserBackupKind, WorktreeCheckoutEntry, WorktreeUnmerged, WritebackHistoryEntry, build_plan,
};
use super::verify::{AfterSwapInput, BeforeSwapInput, CheckStatus, ExpectedConfig, verify_after_swap, verify_before_swap};
use crate::local::journal::{Direction, Journal, JournalOp, JournalState, OpKind, OpStatus, Phase, Traits};
use crate::local::mirror;
use crate::local::rules::Rules;
use crate::local::scan::{self, Native, ScanOptions, ScanReport};
use crate::process::pretend::{End, in_dir, pretend};
use crate::util::{TestDir, dir_link, test_dir};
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

async fn init_clean_mirror(dir: &Path) -> (Vec<u8>, Vec<u8>) {
    fs::create_dir_all(dir).unwrap();
    git_ok(dir, &["init", "--quiet", "--template=", "--object-format=sha1", "--initial-branch=main", "."]).await;
    let cfg_path = dir.join(".git/config");
    let from_init = fs::read_to_string(&cfg_path).unwrap();
    let cfg_text = mirror::expected_config(&from_init, dir);
    fs::write(&cfg_path, cfg_text.as_bytes()).unwrap();
    fs::create_dir_all(dir.join(".git/info")).unwrap();
    fs::create_dir_all(dir.join(".git").join(mirror::NO_HOOKS)).unwrap();
    fs::write(dir.join(".git").join(mirror::NO_IGNORES), b"").unwrap();
    fs::write(dir.join(".git").join(mirror::NO_ATTRIBUTES), b"").unwrap();
    fs::write(dir.join(".git/info/attributes"), mirror::ATTRIBUTES.as_bytes()).unwrap();
    let exclude = mirror::exclude_text(&ScanOptions::v1());
    fs::write(dir.join(".git/info/exclude"), exclude.as_bytes()).unwrap();
    (cfg_text.into_bytes(), exclude.into_bytes())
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

/// Strips `//` and `/* ... */` comments while preserving string literals and line numbers.
fn strip_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut in_str = false;
    let mut in_block = false;
    while i < bytes.len() {
        if in_block {
            if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block = false;
                i += 2;
                out.push_str("  ");
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        if in_str {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            if ch == '\\' && i + 1 < bytes.len() {
                let next = src[i + 1..].chars().next().unwrap();
                out.push(next);
                i += ch.len_utf8() + next.len_utf8();
            } else {
                if ch == '"' {
                    in_str = false;
                }
                i += ch.len_utf8();
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_block = true;
            i += 2;
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        if ch == '"' {
            in_str = true;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn collect_qualified_members<'a>(code: &'a str, prefix: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = code;
    while let Some(pos) = rest.find(prefix) {
        let before_ok = pos == 0 || {
            let b = rest.as_bytes()[pos - 1];
            !(b.is_ascii_alphanumeric() || b == b'_')
        };
        let after = &rest[pos + prefix.len()..];
        if before_ok {
            let end = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
            if end > 0 {
                out.push(&after[..end]);
            }
        }
        rest = after;
    }
    out
}

/// Whitelist-based source guard (LK3-1R): every non-test file in `local::purge` may ONLY use
/// whitelisted read-only `std::fs` / `File` APIs, whitelisted read-only helpers from outside the
/// module, and whitelisted read-only Git subcommands; `use ... as` aliasing and dynamic `.concat()`
/// command construction are forbidden.
#[test]
fn purge_module_has_no_way_to_write_or_delete() {
    let sources = [
        ("mod.rs", include_str!("mod.rs")),
        ("git_dir.rs", include_str!("git_dir.rs")),
        ("keep.rs", include_str!("keep.rs")),
        ("plan.rs", include_str!("plan.rs")),
        ("scan_places.rs", include_str!("scan_places.rs")),
        ("verify.rs", include_str!("verify.rs")),
    ];

    let allowed_fs = ["read", "read_to_string", "read_dir", "metadata", "symlink_metadata", "read_link"];
    let allowed_file = ["open"];
    let allowed_external_uses: &[&str] = &[
        "super::super::drift",
        "super::super::files",
        "super::super::journal",
        "super::super::mirror",
        "super::super::names::is_spelling",
        "super::super::publish",
        "super::super::registry",
        "super::super::rules",
        "super::super::scan",
        "super::super::unmerged",
        "super::super::watch",
        "super::super::writeback::volume_ignores_case",
        "crate::util",
    ];
    let allowed_external_calls: &[(&str, &[&str])] = &[
        ("unmerged::", &["ask", "ask_fed", "ask_work_tree", "look", "UnmergedError"]),
        ("journal::", &["read", "is_absent"]),
        ("drift::", &["look", "behind_a_link", "Now"]),
        ("files::", &["is_link"]),
        ("mirror::", &["ATTRIBUTES", "NO_ATTRIBUTES", "NO_HOOKS", "NO_IGNORES", "verify_config_bytes"]),
        ("registry::", &["in_place", "normalize"]),
        ("util::", &["hex"]),
        ("Watch::", &["alone"]),
        ("publish::", &["HISTORY", "REPLACED"]),
        ("names::", &["is_spelling"]),
        ("writeback::", &["volume_ignores_case"]),
    ];
    let allowed_git_subcommands = [
        "for-each-ref",
        "fsck",
        "log",
        "diff-tree",
        "diff-index",
        "ls-files",
        "ls-tree",
        "stash",
        "rev-list",
        "rev-parse",
        "cat-file",
        "verify-pack",
        "show",
        "status",
    ];

    for (name, raw) in sources {
        let code = strip_comments(raw);

        // 1. Forbid `std::process`, `Command`, `OpenOptions`, `.concat()`, `--lost-found`.
        for banned in ["std::process", "Command", "OpenOptions", ".concat()", "--lost-found"] {
            assert!(!code.contains(banned), "{name}: forbidden token {banned}");
        }

        // 2. Inspect every `use ...;` statement: forbid `as` aliasing, restrict `std::fs` to bare
        //    `use std::fs;`, and whitelist all external `crate::` / `super::super::` imports.
        let mut rest = code.as_str();
        while let Some(pos) = rest.find("use ") {
            let before_ok = pos == 0 || !rest.as_bytes()[pos - 1].is_ascii_alphanumeric();
            let after = &rest[pos + 4..];
            if before_ok {
                let end = after.find(';').unwrap_or(after.len());
                let stmt = after[..end].trim();
                assert!(
                    !stmt.contains(" as ") && !stmt.contains("\nas ") && !stmt.contains(" as\n"),
                    "{name}: forbidden `use ... as` aliasing: use {stmt};"
                );
                if stmt.starts_with("std::fs") {
                    assert_eq!(stmt, "std::fs", "{name}: only bare `use std::fs;` is allowed, got: use {stmt};");
                }
                if stmt.starts_with("super::super::") || stmt.starts_with("crate::") {
                    assert!(
                        allowed_external_uses.iter().any(|p| stmt == *p || stmt.starts_with(&format!("{p}::"))),
                        "{name}: external import not on read-only whitelist: use {stmt};"
                    );
                }
                rest = &after[end..];
            } else {
                rest = after;
            }
        }

        // 3. Forbid inline `crate::` or `super::super::` paths outside whitelisted modules.
        for prefix in ["crate::", "super::super::"] {
            let mut scan = code.as_str();
            while let Some(pos) = scan.find(prefix) {
                let full = &scan[pos..];
                let end = full.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':')).unwrap_or(full.len());
                let path = &full[..end];
                assert!(
                    allowed_external_uses.iter().any(|p| path == *p || path.starts_with(&format!("{p}::"))),
                    "{name}: external path not on read-only whitelist: {path}"
                );
                scan = &full[end.max(1)..];
            }
        }

        // 4. Whitelist `fs::*` and `File::*` members.
        for member in collect_qualified_members(&code, "fs::") {
            assert!(allowed_fs.contains(&member), "{name}: fs::{member} is not on the read-only whitelist");
        }
        for member in collect_qualified_members(&code, "File::") {
            assert!(allowed_file.contains(&member), "{name}: File::{member} is not on the read-only whitelist");
        }

        // 5. Whitelist every qualified external module call.
        for (mod_prefix, allowed_members) in allowed_external_calls {
            for member in collect_qualified_members(&code, mod_prefix) {
                assert!(allowed_members.contains(&member), "{name}: {mod_prefix}{member} is not on the read-only helper whitelist");
            }
        }

        // 6. Whitelist every Git subcommand passed to `unmerged::ask*`.
        for call_pat in ["unmerged::ask(", "unmerged::ask_fed(", "unmerged::ask_work_tree("] {
            let mut scan = code.as_str();
            while let Some(pos) = scan.find(call_pat) {
                let after = &scan[pos + call_pat.len()..];
                let call_end = after.find(").await").unwrap_or(after.len());
                let call_body = &after[..call_end];
                // Allow `&commit_args` / `&path_args` inside `check_log_clean` (whose callers only pass `&["log", ...]`).
                if call_body.contains("&commit_args") || call_body.contains("&path_args") {
                    assert_eq!(name, "verify.rs", "{name}: dynamic git args only allowed in verify.rs check_log_clean");
                    scan = &after[call_end..];
                    continue;
                }
                let Some(arr_pos) = call_body.find("&[") else {
                    panic!("{name}: git call must pass literal `&[...]` args: {call_pat}{call_body}");
                };
                let arr_rest = &call_body[arr_pos + 2..];
                let arr_trimmed = arr_rest.trim_start();
                let Some(q_rest) = arr_trimmed.strip_prefix('"') else {
                    panic!("{name}: git subcommand must be a string literal: {call_pat}{call_body}");
                };
                let Some(q_end) = q_rest.find('"') else {
                    panic!("{name}: unterminated git subcommand literal");
                };
                let subcmd = &q_rest[..q_end];
                assert!(allowed_git_subcommands.contains(&subcmd), "{name}: git subcommand {subcmd:?} is not on the read-only whitelist");
                if subcmd == "stash" {
                    assert!(
                        q_rest[q_end + 1..].trim_start().starts_with(", \"list\""),
                        "{name}: git stash may only be called with \"list\": {call_body}"
                    );
                }
                scan = &after[call_end..];
            }
        }
    }
}

/// P2: Old content surviving ONLY in reflog (main reflog and member worktree reflog).
#[tokio::test]
async fn finds_old_content_hidden_only_in_reflog() {
    let f = fixture("lk31-p2").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    write_file(&f.mirror, "secret.txt", "top-secret-p2\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "initial with secret"]).await;
    let secret_blob = git_ok(&f.mirror, &["rev-parse", "HEAD:secret.txt"]).await.trim().to_string();

    // Add a member worktree pointing at the commit with secret.txt so its own HEAD reflog has it.
    let wt = f._root.join("wt-p2");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "HEAD"]).await;

    // Rewrite main to an orphan commit without secret.txt; expire main reflog? No, test BOTH:
    // keep secret in main reflog and in worktree reflog, then remove secret from worktree checkout.
    git_ok(&f.mirror, &["checkout", "--orphan", "clean-main"]).await;
    git_ok(&f.mirror, &["rm", "-rf", "."]).await;
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "keep.txt"]).await;
    git_ok(&f.mirror, &["commit", "-m", "clean orphan"]).await;
    git_ok(&f.mirror, &["branch", "-M", "clean-main", "main"]).await;
    git_ok(&wt, &["checkout", "--detach", "main"]).await;

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "proj-p2",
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
    assert!(plan.targets.items().iter().any(|t| t.path == "secret.txt" && t.blob_oids.contains(&secret_blob)), "{:?}", plan.targets);
    assert!(
        matches!(plan.hiding.reflogs, Presence::Present { ref items } if items.iter().any(|e| e.matched_paths.contains(&"secret.txt".to_string()))),
        "reflogs must detect secret.txt: {:?}",
        plan.hiding.reflogs
    );
    assert!(
        plan.hiding.reflogs.items().iter().any(|e| e.source.starts_with("worktree:")),
        "member worktree reflog must also be detected: {:?}",
        plan.hiding.reflogs
    );

    // Pre-swap verification on the dirty old mirror MUST be non-compliant.
    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &f.mirror,
        purged_oids: &[secret_blob],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
        expected_exclude: b"",
        expected_config: ExpectedConfig::ForMirror(&f.mirror),
    })
    .await;
    assert!(!before.report.all_compliant, "old mirror with reflog secret must fail verification: {before:?}");
    assert!(matches!(before.report.get("purged_objects_absent").unwrap().status, CheckStatus::NonCompliant { .. }));
}

/// P3: Old content hidden ONLY in stash (created from a member worktree, shared via refs/stash).
#[tokio::test]
async fn finds_old_content_hidden_only_in_stash() {
    let f = fixture("lk31-p3").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "clean base"]).await;

    let wt = f._root.join("wt-p3");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "HEAD"]).await;
    write_file(&wt, "stashed-secret.txt", "secret-in-stash\n");
    git_ok(&wt, &["stash", "push", "-u", "-m", "wip secret"]).await;

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "proj-p3",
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
    assert!(
        matches!(plan.hiding.stash, Presence::Present { ref items } if items.iter().any(|s| s.matched_paths.contains(&"stashed-secret.txt".to_string()))),
        "stash must detect stashed-secret.txt: {:?}",
        plan.hiding.stash
    );
    assert!(
        plan.unmerged.items.items().iter().any(|i| i.kind == UnmergedItemKind::Stash && !i.can_write_back),
        "stash must be listed as non-writable-back unmerged item: {:?}",
        plan.unmerged.items
    );

    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &f.mirror,
        purged_oids: &[],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
        expected_exclude: b"",
        expected_config: ExpectedConfig::ForMirror(&f.mirror),
    })
    .await;
    assert!(!before.report.all_compliant);
    assert!(matches!(before.report.get("no_stash").unwrap().status, CheckStatus::NonCompliant { .. }));
}

/// P4: Old content ONLY staged (`git add`, never committed) in a member worktree.
#[tokio::test]
async fn finds_old_content_only_staged_never_committed() {
    let f = fixture("lk31-p4").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "clean base"]).await;

    let wt = f._root.join("wt-p4");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt.to_string_lossy(), "HEAD"]).await;
    write_file(&wt, "staged-only.txt", "staged-secret-p4\n");
    git_ok(&wt, &["add", "staged-only.txt"]).await;
    let blob_oid = git_ok(&wt, &["hash-object", "staged-only.txt"]).await.trim().to_string();
    // Remove working copy file so it's ONLY in the worktree index!
    fs::remove_file(wt.join("staged-only.txt")).unwrap();

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "proj-p4",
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
    assert!(plan.targets.items().iter().any(|t| t.path == "staged-only.txt" && t.blob_oids.contains(&blob_oid)), "{:?}", plan.targets);
    assert!(
        plan.hiding.dangling_and_staged.items().iter().any(|e| matches!(
            e,
            DanglingOrStagedEntry::StagedEntry { path, blob_oid: oid, .. } if path == "staged-only.txt" && oid == &blob_oid
        )),
        "{:?}",
        plan.hiding.dangling_and_staged
    );

    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &f.mirror,
        purged_oids: &[blob_oid],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
        expected_exclude: b"",
        expected_config: ExpectedConfig::ForMirror(&f.mirror),
    })
    .await;
    assert!(!before.report.all_compliant);
    assert!(matches!(before.report.get("purged_objects_absent").unwrap().status, CheckStatus::NonCompliant { .. }));
}

/// P5: Old content surviving as plaintext in `.git/lost-found/`.
#[tokio::test]
async fn finds_old_content_in_lost_found_plaintext() {
    let f = fixture("lk31-p5").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "clean base"]).await;

    // Create a dangling blob and run `fsck --lost-found` in test setup to simulate P5.
    write_file(&f.mirror, "tmp-lf.txt", "lost-found-secret-p5\n");
    let blob_oid = git_ok(&f.mirror, &["hash-object", "-w", "tmp-lf.txt"]).await.trim().to_string();
    fs::remove_file(f.mirror.join("tmp-lf.txt")).unwrap();
    git_ok(&f.mirror, &["fsck", "--lost-found"]).await;
    git_ok(&f.mirror, &["gc", "--prune=now"]).await;
    assert!(f.mirror.join(".git/lost-found/other").join(&blob_oid).is_file());

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "proj-p5",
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
    assert!(
        plan.hiding.lost_found.items().iter().any(|e| e.oid.as_deref() == Some(blob_oid.as_str())),
        "lost_found must report plaintext file: {:?}",
        plan.hiding.lost_found
    );
    assert!(plan.extra_purge_oids.contains(&blob_oid));
}

/// P6: Old content protected inside a `.pack` file with a `.keep` file even after `gc --prune=now`.
#[tokio::test]
async fn finds_old_content_in_pack_with_keep_file() {
    let f = fixture("lk31-p6").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    write_file(&f.mirror, "packed-secret.txt", "secret-in-keep-pack\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "with packed secret"]).await;
    let secret_blob = git_ok(&f.mirror, &["rev-parse", "HEAD:packed-secret.txt"]).await.trim().to_string();

    // Repack and add `.keep` to every pack.
    git_ok(&f.mirror, &["repack", "-a", "-d"]).await;
    let pack_dir = f.mirror.join(".git/objects/pack");
    let mut kept_pack = None;
    for entry in fs::read_dir(&pack_dir).unwrap().flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("pack") {
            fs::write(p.with_extension("keep"), "test keep\n").unwrap();
            kept_pack = Some(p.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    let kept_pack = kept_pack.expect("repack must produce a .pack file");

    // Replace main with an orphan commit without packed-secret.txt, expire reflogs, run gc.
    git_ok(&f.mirror, &["checkout", "--orphan", "clean-main"]).await;
    git_ok(&f.mirror, &["rm", "-rf", "."]).await;
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "keep.txt"]).await;
    git_ok(&f.mirror, &["commit", "-m", "clean orphan"]).await;
    git_ok(&f.mirror, &["branch", "-M", "clean-main", "main"]).await;
    git_ok(&f.mirror, &["reflog", "expire", "--expire=now", "--expire-unreachable=now", "--all"]).await;
    git_ok(&f.mirror, &["gc", "--prune=now"]).await;

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "proj-p6",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;

    // `unmerged::look` legitimately flags the expired reflog on `refs/heads/main`, while targets and pack_files are clear.
    assert!(!plan.targets.is_unclear(), "targets unexpected unclear: {:?}", plan.targets);
    assert!(!plan.hiding.pack_files.is_unclear(), "pack_files unexpected unclear: {:?}", plan.hiding.pack_files);
    assert!(plan.targets.items().iter().any(|t| t.path == "packed-secret.txt" && t.blob_oids.contains(&secret_blob)), "{:?}", plan.targets);
    assert!(
        plan.hiding.pack_files.items().iter().any(|p| p.pack_name == kept_pack && p.has_keep && p.matched_oids.contains(&secret_blob)),
        "pack_files must report .keep pack containing secret blob: {:?}",
        plan.hiding.pack_files
    );

    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &f.mirror,
        purged_oids: &[secret_blob],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &["keep.txt".into()],
        expected_exclude: b"",
        expected_config: ExpectedConfig::ForMirror(&f.mirror),
    })
    .await;
    assert!(!before.report.all_compliant);
    assert!(matches!(before.report.get("purged_objects_absent").unwrap().status, CheckStatus::NonCompliant { .. }));
    assert!(matches!(before.report.get("object_set_matches_main").unwrap().status, CheckStatus::NonCompliant { .. }));
}

/// Member worktree checkout, failed candidate branch vs undecided candidate branch, write-back history,
/// rescued & replaced backups, and per-worktree uncommitted / untracked / ignored files.
#[tokio::test]
async fn finds_worktree_checkouts_branches_unmerged_files_and_writeback_backups() {
    let f = fixture("lk31-multi").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, ".gitignore", "*.ignored\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    write_file(&f.mirror, "old.txt", "old-secret\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "initial"]).await;
    let old_blob = git_ok(&f.mirror, &["rev-parse", "HEAD:old.txt"]).await.trim().to_string();

    // Failed round candidate branch (with its own unmerged commit) & undecided round candidate branch.
    git_ok(&f.mirror, &["checkout", "-b", "agentoffice/run-failed"]).await;
    write_file(&f.mirror, "failed-work.txt", "failed-attempt\n");
    git_ok(&f.mirror, &["add", "failed-work.txt"]).await;
    git_ok(&f.mirror, &["commit", "-m", "failed run"]).await;
    git_ok(&f.mirror, &["checkout", "main"]).await;
    git_ok(&f.mirror, &["branch", "agentoffice/run-waiting"]).await;
    let waiting_sha = git_ok(&f.mirror, &["rev-parse", "refs/heads/agentoffice/run-waiting"]).await.trim().to_string();

    // Two member worktrees with checked-out old.txt + uncommitted, untracked, and ignored files.
    let wt1 = f._root.join("wt-1");
    let wt2 = f._root.join("wt-2");
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt1.to_string_lossy(), "HEAD"]).await;
    git_ok(&f.mirror, &["worktree", "add", "--detach", &wt2.to_string_lossy(), "HEAD"]).await;
    write_file(&wt1, "keep.txt", "modified-in-wt1\n");
    write_file(&wt1, "untracked-wt1.txt", "new\n");
    write_file(&wt1, "cache.ignored", "ignored-in-wt1\n");
    write_file(&wt2, "untracked-wt2.txt", "new2\n");

    // Write-back history: wb-1 touches old.txt (will lose undo), wb-2 touches only keep.txt (stays undoable).
    let wb1 = f.data_dir.join("history/wb-1");
    let wb2 = f.data_dir.join("history/wb-2");
    fs::create_dir_all(wb1.join("pre")).unwrap();
    fs::create_dir_all(wb1.join("new")).unwrap();
    fs::create_dir_all(wb1.join("rescued")).unwrap();
    fs::write(wb1.join("rescued/0-user.txt"), "user-version\n").unwrap();
    fs::create_dir_all(f.data_dir.join("replaced/wb-1")).unwrap();
    fs::write(f.data_dir.join("replaced/wb-1/replaced.txt"), "user-replaced\n").unwrap();

    let make_journal = |id: &str, path: &str, hash: &str| Journal {
        version: 1,
        id: id.into(),
        root: f.user_root.clone(),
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
    };
    crate::local::journal::write(&wb1, &make_journal("wb-1", "old.txt", &old_blob)).unwrap();
    crate::local::journal::write(&wb2, &make_journal("wb-2", "keep.txt", "1".repeat(40).as_str())).unwrap();

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);
    let undecided = vec![UndecidedRun {
        run_id: "r-wait".into(),
        goal: "等待决定".into(),
        branch: Some("agentoffice/run-waiting".into()),
        candidate_sha: Some(waiting_sha),
    }];
    let plan = build_plan(&PlanInput {
        project_id: "proj-multi",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &undecided,
        extra_worktrees: &[],
    })
    .await;

    assert!(!plan.has_unclear(), "unexpected unclear: {plan:?}");
    // Candidate branches: failed cannot write back, waiting can write back.
    assert!(
        plan.unmerged
            .items
            .items()
            .iter()
            .any(|i| i.kind == UnmergedItemKind::CandidateBranch && i.label == "agentoffice/run-failed" && !i.can_write_back)
    );
    assert!(
        plan.unmerged
            .items
            .items()
            .iter()
            .any(|i| i.kind == UnmergedItemKind::CandidateBranch && i.label == "agentoffice/run-waiting" && i.can_write_back)
    );
    // Worktree checkouts have old.txt.
    assert_eq!(plan.hiding.worktree_checkouts.items().len(), 2, "{:?}", plan.hiding.worktree_checkouts);
    // Per-worktree uncommitted / untracked / ignored files.
    let wt1_u = plan.unmerged.worktrees.items().iter().find(|w| w.uncommitted.contains(&"keep.txt".to_string())).expect("wt1 unmerged");
    assert!(wt1_u.untracked.contains(&"untracked-wt1.txt".to_string()));
    assert!(wt1_u.ignored.contains(&"cache.ignored".to_string()));
    assert!(plan.unmerged.worktrees.items().iter().any(|w| w.untracked.contains(&"untracked-wt2.txt".to_string())));
    // Write-back history & lost undos: only wb-1, not wb-2.
    assert_eq!(plan.hiding.writeback_history.items().len(), 1);
    assert_eq!(plan.hiding.writeback_history.items()[0].record_id, "wb-1");
    assert!(plan.hiding.writeback_history.items()[0].has_pre && plan.hiding.writeback_history.items()[0].has_new);
    assert_eq!(plan.lost_undos.items().len(), 1);
    assert_eq!(plan.lost_undos.items()[0].record_id, "wb-1");
    // Rescued and replaced.
    assert!(plan.hiding.rescued_and_replaced.items().iter().any(|u| u.kind == UserBackupKind::Rescued && u.rel_path == "0-user.txt"));
    assert!(
        plan.hiding.rescued_and_replaced.items().iter().any(|u| u.kind == UserBackupKind::Replaced && u.rel_path == "wb-1/replaced.txt")
    );
}

/// Clean rebuilt repository passes BOTH `verify_before_swap` and `verify_after_swap` (including Chinese,
/// spaces, quotes, and shared content exception).
#[tokio::test]
async fn clean_rebuilt_repo_passes_before_and_after_swap_with_unicode_and_shared_content() {
    let f = fixture("lk31-clean").await;
    let keep_cn = "文档/说明 '最终版' v1.txt";
    let purge_cn = "私人/秘密 日记 '草稿'.txt";
    let shared_keep = "公开/同内容.txt";
    let shared_purge = "私人/同内容副本.txt";

    // Old mirror had all four files.
    write_file(&f.mirror, keep_cn, "normal-content\n");
    write_file(&f.mirror, purge_cn, "only-secret-content\n");
    write_file(&f.mirror, shared_keep, "shared-bytes-123\n");
    write_file(&f.mirror, shared_purge, "shared-bytes-123\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "old commit"]).await;
    let old_commit = git_ok(&f.mirror, &["rev-parse", "HEAD"]).await.trim().to_string();
    let purge_blob = git_ok(&f.mirror, &["rev-parse", &format!("HEAD:{purge_cn}")]).await.trim().to_string();
    let shared_blob = git_ok(&f.mirror, &["rev-parse", &format!("HEAD:{shared_purge}")]).await.trim().to_string();

    // User folder now only has keep_cn and shared_keep.
    write_file(&f.user_root, keep_cn, "normal-content\n");
    write_file(&f.user_root, shared_keep, "shared-bytes-123\n");
    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);

    let plan = build_plan(&PlanInput {
        project_id: "proj-clean",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;
    assert!(!plan.has_unclear(), "{plan:?}");
    let shared_target = plan.targets.items().iter().find(|t| t.path == shared_purge).expect("shared_purge target");
    assert_eq!(shared_target.shared_content.len(), 1);
    assert_eq!(shared_target.shared_content[0].blob_oid, shared_blob);
    assert_eq!(shared_target.shared_content[0].still_included_at, vec![shared_keep.to_string()]);

    // Build a clean new repository with only keep_cn and shared_keep (1 commit, empty template).
    let new_mirror = f._root.join("new-mirror");
    let (cfg_bytes, exc_bytes) = init_clean_mirror(&new_mirror).await;
    write_file(&new_mirror, keep_cn, "normal-content\n");
    write_file(&new_mirror, shared_keep, "shared-bytes-123\n");
    git_ok(&new_mirror, &["add", "."]).await;
    git_ok(&new_mirror, &["commit", "-m", "rebuilt clean"]).await;

    let mut allowed_shared = BTreeMap::new();
    allowed_shared.insert(shared_blob.clone(), vec![shared_keep.to_string()]);

    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &new_mirror,
        purged_oids: &[purge_blob.clone(), shared_blob.clone(), old_commit.clone()],
        allowed_shared_oids: &allowed_shared,
        expected_files: &[keep_cn.to_string(), shared_keep.to_string()],
        expected_exclude: &exc_bytes,
        expected_config: ExpectedConfig::Exact(&cfg_bytes),
    })
    .await;
    assert!(before.report.all_compliant, "clean new repo must pass all before-swap checks: {before:?}");
    assert_eq!(before.shared_exceptions.len(), 1);
    assert_eq!(before.shared_exceptions[0].oid, shared_blob);

    // Check out a member worktree from the clean new mirror and run `verify_after_swap`.
    let member_wt = f._root.join("member-wt");
    git_ok(&new_mirror, &["worktree", "add", "--detach", &member_wt.to_string_lossy(), "main"]).await;
    let after = verify_after_swap(&AfterSwapInput {
        member_worktree: &member_wt,
        old_commits: &[old_commit],
        purged_paths: &[purge_cn.to_string(), shared_purge.to_string()],
        purged_oids: &[purge_blob, shared_blob],
        allowed_shared_oids: &allowed_shared,
    })
    .await;
    assert!(after.all_compliant, "clean member worktree must pass all after-swap checks: {after:?}");
}

/// Empty project and project with nothing to purge.
#[tokio::test]
async fn empty_project_and_nothing_to_purge() {
    // 1. Empty project (1 empty initial commit, 0 files, empty template).
    let root_empty = test_dir("lk31-empty");
    let user_empty = root_empty.join("user");
    let data_empty = root_empty.join("data");
    let mirror_empty = data_empty.join("mirror");
    fs::create_dir_all(&user_empty).unwrap();
    let (cfg_empty, exc_empty) = init_clean_mirror(&mirror_empty).await;
    git_ok(&mirror_empty, &["commit", "--allow-empty", "-m", "empty"]).await;
    let rules = Rules::default();
    let scan = scan_folder(&user_empty, &rules);
    let plan = build_plan(&PlanInput {
        project_id: "proj-empty",
        user_root: &user_empty,
        project_data_dir: &data_empty,
        mirror_path: &mirror_empty,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;
    assert!(!plan.has_unclear(), "{plan:?}");
    assert!(plan.targets.is_clear_absent());
    assert!(plan.hiding.main_history.is_clear_absent());

    let before = verify_before_swap(&BeforeSwapInput {
        new_mirror: &mirror_empty,
        purged_oids: &[],
        allowed_shared_oids: &BTreeMap::new(),
        expected_files: &[],
        expected_exclude: &exc_empty,
        expected_config: ExpectedConfig::Exact(&cfg_empty),
    })
    .await;
    assert!(before.report.all_compliant, "{before:?}");

    // 2. Nothing to purge (every historical file is still included).
    let f_same = fixture("lk31-same").await;
    write_file(&f_same.user_root, "a.txt", "same\n");
    write_file(&f_same.mirror, "a.txt", "same\n");
    git_ok(&f_same.mirror, &["add", "."]).await;
    git_ok(&f_same.mirror, &["commit", "-m", "a"]).await;
    let scan_same = scan_folder(&f_same.user_root, &rules);
    let plan_same = build_plan(&PlanInput {
        project_id: "proj-same",
        user_root: &f_same.user_root,
        project_data_dir: &f_same.data_dir,
        mirror_path: &f_same.mirror,
        rules: &rules,
        scan: &scan_same,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;
    assert!(!plan_same.has_unclear(), "{plan_same:?}");
    assert!(plan_same.targets.is_clear_absent());
    assert!(plan_same.hiding.main_history.is_clear_absent());
}

/// Every "Unclear" (说不清) path: missing git, timed-out git, unreadable/corrupt journal, symlink
/// directory, and missing user folder. None may ever be reported as `Absent` or `Compliant`.
#[tokio::test]
async fn unclear_paths_never_report_absent_or_compliant() {
    let f = fixture("lk31-unclear").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "init"]).await;
    let old_commit = git_ok(&f.mirror, &["rev-parse", "HEAD"]).await.trim().to_string();

    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);

    // 1. Git missing (`NotFound`) -> plan is Unclear, verify_before_swap and verify_after_swap are Unclear (NOT Compliant!).
    {
        let _guard = pretend(End::NotFound, in_dir(&f.mirror, &[]));
        let plan = build_plan(&PlanInput {
            project_id: "proj-missing-git",
            user_root: &f.user_root,
            project_data_dir: &f.data_dir,
            mirror_path: &f.mirror,
            rules: &rules,
            scan: &scan,
            undecided_runs: &[],
            extra_worktrees: &[],
        })
        .await;
        assert!(plan.has_unclear(), "missing git must produce Unclear");
        assert!(plan.targets.is_unclear(), "targets must be Unclear, not Absent: {:?}", plan.targets);
        assert!(plan.hiding.stash.is_unclear());

        let before = verify_before_swap(&BeforeSwapInput {
            new_mirror: &f.mirror,
            purged_oids: std::slice::from_ref(&old_commit),
            allowed_shared_oids: &BTreeMap::new(),
            expected_files: &["keep.txt".into()],
            expected_exclude: b"",
            expected_config: ExpectedConfig::ForMirror(&f.mirror),
        })
        .await;
        assert!(!before.report.all_compliant);
        assert!(matches!(before.report.get("purged_objects_absent").unwrap().status, CheckStatus::Unclear { .. }));

        let after = verify_after_swap(&AfterSwapInput {
            member_worktree: &f.mirror,
            old_commits: std::slice::from_ref(&old_commit),
            purged_paths: &["secret.txt".into()],
            purged_oids: std::slice::from_ref(&old_commit),
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!after.all_compliant, "missing git MUST NOT make verify_after_swap pass: {after:?}");
        assert!(matches!(after.get("git_show_old_object").unwrap().status, CheckStatus::Unclear { .. }));
        assert!(matches!(after.get("cat_file_p_old_object").unwrap().status, CheckStatus::Unclear { .. }));
    }

    // 2. Git timed out (`TimedOut`) -> verify_after_swap must report Unclear (never treat silence as "object absent").
    {
        let _guard = pretend(End::TimedOut, in_dir(&f.mirror, &[]));
        let after = verify_after_swap(&AfterSwapInput {
            member_worktree: &f.mirror,
            old_commits: std::slice::from_ref(&old_commit),
            purged_paths: &["secret.txt".into()],
            purged_oids: std::slice::from_ref(&old_commit),
            allowed_shared_oids: &BTreeMap::new(),
        })
        .await;
        assert!(!after.all_compliant);
        assert!(matches!(after.get("git_show_old_commit_path").unwrap().status, CheckStatus::Unclear { .. }));
        assert!(matches!(after.get("git_show_old_object").unwrap().status, CheckStatus::Unclear { .. }));
        assert!(matches!(after.get("cat_file_p_old_object").unwrap().status, CheckStatus::Unclear { .. }));
    }

    // 3. Corrupt journal.json + symlinked lost-found + missing user folder -> all reported as Unclear.
    let bad_hist = f.data_dir.join("history/wb-corrupt");
    fs::create_dir_all(&bad_hist).unwrap();
    fs::write(bad_hist.join("journal.json"), "{not valid json").unwrap();
    let outside = f._root.join("outside-dir");
    fs::create_dir_all(&outside).unwrap();
    dir_link(&f.mirror.join(".git/lost-found"), &outside);

    let missing_user = f._root.join("gone-user");
    let plan = build_plan(&PlanInput {
        project_id: "proj-corrupt",
        user_root: &missing_user,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    })
    .await;
    assert!(!plan.user_folder_in_place);
    assert!(plan.targets.is_unclear(), "missing user folder must make targets Unclear");
    assert!(plan.hiding.lost_found.is_unclear(), "symlinked lost-found must be Unclear");
    assert!(plan.hiding.writeback_history.is_unclear(), "corrupt journal.json must be Unclear");
    assert!(plan.lost_undos.is_unclear(), "corrupt journal.json must make lost_undos Unclear");
}

/// Digest determinism and sensitivity: identical facts give the same digest; changing ANY single
/// category changes the digest.
#[tokio::test]
async fn digest_is_deterministic_and_sensitive_to_every_category() {
    let f = fixture("lk31-digest").await;
    write_file(&f.user_root, "keep.txt", "keep\n");
    write_file(&f.mirror, "keep.txt", "keep\n");
    git_ok(&f.mirror, &["add", "."]).await;
    git_ok(&f.mirror, &["commit", "-m", "init"]).await;
    let rules = Rules::default();
    let scan = scan_folder(&f.user_root, &rules);

    let input = PlanInput {
        project_id: "proj-digest",
        user_root: &f.user_root,
        project_data_dir: &f.data_dir,
        mirror_path: &f.mirror,
        rules: &rules,
        scan: &scan,
        undecided_runs: &[],
        extra_worktrees: &[],
    };
    let base = build_plan(&input).await;
    let again = build_plan(&input).await;
    assert_eq!(base.digest.len(), 64);
    assert_eq!(base.digest, again.digest, "same facts must yield identical digest");

    type PlanMutation = (&'static str, Box<dyn Fn(&mut super::plan::PurgePlan)>);
    // Mutate every single category one at a time and assert the digest changes every time.
    let mutations: Vec<PlanMutation> = vec![
        (
            "targets",
            Box::new(|p| {
                p.targets = Presence::Present {
                    items: vec![PurgeTarget { path: "x".into(), blob_oids: vec!["a".repeat(40)], shared_content: vec![] }],
                }
            }),
        ),
        ("extra_purge_oids", Box::new(|p| p.extra_purge_oids.push("b".repeat(40)))),
        ("old_commits", Box::new(|p| p.old_commits.push("c".repeat(40)))),
        (
            "main_history",
            Box::new(|p| {
                p.hiding.main_history =
                    Presence::Present { items: vec![MainHistoryEntry { commit_oid: "1".repeat(40), path: "x".into(), blob_oid: None }] }
            }),
        ),
        (
            "branches",
            Box::new(|p| {
                p.hiding.branches = Presence::Present {
                    items: vec![BranchHidingEntry { ref_name: "refs/heads/b".into(), tip_oid: "2".repeat(40), matched_paths: vec![] }],
                }
            }),
        ),
        (
            "stash",
            Box::new(|p| {
                p.hiding.stash = Presence::Present {
                    items: vec![StashHidingEntry {
                        commit_oid: "3".repeat(40),
                        selector: "stash@{0}".into(),
                        message: "m".into(),
                        matched_paths: vec![],
                    }],
                }
            }),
        ),
        (
            "reflogs",
            Box::new(|p| {
                p.hiding.reflogs = Presence::Present {
                    items: vec![ReflogHidingEntry {
                        source: "main".into(),
                        commit_oid: "4".repeat(40),
                        selector: "HEAD@{0}".into(),
                        matched_paths: vec![],
                    }],
                }
            }),
        ),
        (
            "dangling_and_staged",
            Box::new(|p| {
                p.hiding.dangling_and_staged = Presence::Present {
                    items: vec![DanglingOrStagedEntry::StagedEntry { where_at: "main".into(), path: "x".into(), blob_oid: "5".repeat(40) }],
                }
            }),
        ),
        (
            "lost_found",
            Box::new(|p| {
                p.hiding.lost_found = Presence::Present { items: vec![LostFoundEntry { rel_path: "other/x".into(), oid: None, bytes: 1 }] }
            }),
        ),
        (
            "pack_files",
            Box::new(|p| {
                p.hiding.pack_files = Presence::Present {
                    items: vec![PackFileEntry { pack_name: "p.pack".into(), has_keep: true, bytes: 1, matched_oids: vec![] }],
                }
            }),
        ),
        (
            "worktree_checkouts",
            Box::new(|p| {
                p.hiding.worktree_checkouts =
                    Presence::Present { items: vec![WorktreeCheckoutEntry { worktree_path: "w".into(), matched_paths: vec!["x".into()] }] }
            }),
        ),
        (
            "writeback_history",
            Box::new(|p| {
                p.hiding.writeback_history = Presence::Present {
                    items: vec![WritebackHistoryEntry {
                        record_id: "wb-1".into(),
                        created_at_ms: 1,
                        matched_paths: vec!["x".into()],
                        has_pre: true,
                        has_new: false,
                    }],
                }
            }),
        ),
        (
            "rescued_and_replaced",
            Box::new(|p| {
                p.hiding.rescued_and_replaced = Presence::Present {
                    items: vec![UserBackupEntry { kind: UserBackupKind::Replaced, record_id: None, rel_path: "r".into() }],
                }
            }),
        ),
        (
            "other_git_entries",
            Box::new(|p| {
                p.hiding.other_git_entries =
                    Presence::Present { items: vec![OtherGitEntry { rel_path: "backup/secret.txt".into(), bytes: 12 }] }
            }),
        ),
        (
            "unmerged.mirror_findings",
            Box::new(|p| {
                p.unmerged.mirror_findings =
                    Presence::Present { items: vec![MirrorFinding { kind: "k".into(), text: "t".into(), detail: None }] }
            }),
        ),
        (
            "unmerged.worktrees",
            Box::new(|p| {
                p.unmerged.worktrees = Presence::Present {
                    items: vec![WorktreeUnmerged {
                        worktree_path: "w".into(),
                        uncommitted: vec!["a".into()],
                        untracked: vec![],
                        ignored: vec![],
                        can_write_back: false,
                    }],
                }
            }),
        ),
        (
            "unmerged.items",
            Box::new(|p| {
                p.unmerged.items = Presence::Present {
                    items: vec![UnmergedItem {
                        kind: UnmergedItemKind::Stash,
                        label: "s".into(),
                        detail: "d".into(),
                        can_write_back: false,
                    }],
                }
            }),
        ),
        (
            "lost_undos",
            Box::new(|p| {
                p.lost_undos = Presence::Present {
                    items: vec![LostUndo { record_id: "wb-1".into(), created_at_ms: 1, matched_paths: vec!["x".into()] }],
                }
            }),
        ),
        (
            "unclear_vs_absent",
            Box::new(|p| p.hiding.stash = Presence::Unclear { partial: vec![], reasons: vec![UnclearReason::new("stash", "err")] }),
        ),
    ];

    for (label, mutate) in mutations {
        let mut copy = base.clone();
        mutate(&mut copy);
        let d = copy.compute_digest();
        assert_ne!(d, base.digest, "changing {label} MUST change the digest");
    }
}

/// Unparseable git output must return an explicit `UnclearReason`, and `-z` parsing handles quotes
/// and embedded newlines in filenames.
#[test]
fn raw_log_parser_handles_quotes_newlines_and_rejects_unparseable_output() {
    let sha = "a".repeat(40);
    let blob = "b".repeat(40);
    let zero = "0".repeat(40);
    let odd_path = "dir/with \"quote\" and\nnewline 中文.txt";
    let valid = format!("COMMIT:{sha}\n:000000 100644 {zero} {blob} A\0{odd_path}\0");
    let (commits, by_commit) = super::scan_places::parse_raw_commit_log(&valid, "test").unwrap();
    assert!(commits.contains(&sha));
    assert!(by_commit[&sha][odd_path].contains(&blob));

    // Malformed commit header, truncated diff entry, or garbage line -> Err(UnclearReason).
    for bad in ["COMMIT:not-a-sha\0", &format!("COMMIT:{sha}\n:100644 100644 {blob} {blob} M"), "garbage output without prefix\0"] {
        assert!(super::scan_places::parse_raw_commit_log(bad, "test").is_err(), "expected parse error for {bad:?}");
    }
}
