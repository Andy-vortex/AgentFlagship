//! The words about kept commits, and their commands as a user pastes them: run by a real shell, in a folder that has
//! nothing to do with the repository.

use std::path::PathBuf;

use super::*;
use crate::util::{TestDir, test_dir};

/// The shells a user of this system pastes into.
#[cfg(windows)]
pub(in super::super) const SHELLS: [&str; 2] = ["powershell", "cmd"];
#[cfg(not(windows))]
pub(in super::super) const SHELLS: [&str; 1] = ["sh"];

/// Pastes `command` into `shell`, which stands in the folder `at`: what it printed, or what it complained of.
pub(in super::super) fn paste(shell: &str, at: &Path, command: &str) -> Result<String, String> {
    let mut started = std::process::Command::new(shell);
    match shell {
        #[cfg(windows)]
        "cmd" => {
            use std::os::windows::process::CommandExt;
            started.args(["/D", "/S", "/C"]).raw_arg(format!("\"{command}\""));
        }
        "powershell" => {
            started.args(["-NoProfile", "-NonInteractive", "-Command"]).arg(format!("{command}; exit $LASTEXITCODE"));
        }
        _ => {
            started.args(["-c", command]);
        }
    }
    let out = started.current_dir(at).stdin(std::process::Stdio::null()).output().unwrap();
    let complaint = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() { Ok(String::from_utf8_lossy(&out.stdout).into_owned()) } else { Err(format!("{shell}: {complaint}")) }
}

/// The commands behind `label`, in the order of the text.
pub(in super::super) fn commands(text: &str, label: &str) -> Vec<String> {
    let fenced = |rest: &str| match rest.strip_prefix("`` ") {
        Some(rest) => rest.split(" ``").next().unwrap().to_string(),
        None => rest.strip_prefix('`').and_then(|r| r.split('`').next()).unwrap_or_else(|| panic!("no code: {rest}")).to_string(),
    };
    text.split(label).skip(1).map(fenced).collect()
}

async fn git(dir: &Path, args: &[&str]) -> String {
    let out = worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?}: {out:?}");
    out.stdout.trim_end().to_string()
}

/// A repository in a folder of this name, with one commit on `main` and two that only refs of the run `run-q` lead to.
async fn repository(name: &str) -> (TestDir, PathBuf, Vec<(String, String)>) {
    let root = test_dir("kept-refs");
    let dir = root.join(name);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "base\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.name", "T"],
        &["config", "user.email", "t@example.invalid"],
        &["config", "commit.gpgsign", "false"],
        &["config", "core.autocrlf", "false"],
        &["add", "."],
        &["commit", "-q", "-m", "first"],
    ] {
        git(&dir, args).await;
    }
    let mut kept = Vec::new();
    for attempt in ["att-1", "att-2"] {
        std::fs::write(dir.join("a.txt"), format!("{attempt}\n")).unwrap();
        git(&dir, &["commit", "-qam", attempt]).await;
        let tip = git(&dir, &["rev-parse", "HEAD"]).await;
        let reference = worktree::kept_ref_name("run-q", attempt);
        git(&dir, &["update-ref", &reference, &tip]).await;
        git(&dir, &["reset", "-q", "--hard", "HEAD~1"]).await;
        kept.push((reference, tip));
    }
    (root, dir, kept)
}

fn record(kept: &[(String, String)]) -> Value {
    json!(
        kept.iter()
            .enumerate()
            .map(|(n, (name, tip))| json!({"attempt": n + 1, "attemptId": format!("att-{}", n + 1),
        "taskId": "t1", "ref": name, "sha": tip}))
            .collect::<Vec<_>>()
    )
}

/// Names of folders that a shell may read as something else.
fn folders() -> Vec<&'static str> {
    let mut all = vec!["有 空格 和中文", "it's (1) & co", "$HOME", "a`b “引号” ‘单’", "50% %PATH%"];
    if cfg!(not(windows)) {
        all.push("a\"b");
    }
    all
}

/// B5, a Git project: each command works from another folder in each shell it is said to be for, both of a run one after
/// the other, and what is checked out in the repository stays.
#[tokio::test]
async fn the_commands_of_a_git_project_work_as_pasted_in_any_folder() {
    let elsewhere = test_dir("kept-refs-elsewhere");
    for name in folders() {
        for shell in SHELLS {
            let (_root, dir, kept) = repository(name).await;
            let text = kept_refs_note(&json!({"workspace": dir.to_string_lossy(), KEPT_REFS: record(&kept)})).unwrap();
            if shell == "cmd" && text.contains("请在 PowerShell 里运行") {
                continue;
            }
            std::fs::write(dir.join("a.txt"), "没提交的\n").unwrap();
            let branches = async || git(&dir, &["for-each-ref", "--format=%(objectname)", "refs/heads/recovered-*"]).await;
            let (get, delete) = (commands(&text, "取回："), commands(&text, "不要了可删："));
            assert_eq!((get.len(), delete.len()), (2, 2), "{text}");
            for command in &get {
                paste(shell, &elsewhere, command).unwrap_or_else(|why| panic!("{name}: {command}\n{why}"));
            }
            let mut found: Vec<String> = branches().await.lines().map(str::to_string).collect();
            let mut tips: Vec<String> = kept.iter().map(|(_, tip)| tip.clone()).collect();
            found.sort();
            tips.sort();
            assert_eq!(found, tips, "{name} in {shell}: {text}");
            assert_eq!(git(&dir, &["symbolic-ref", "HEAD"]).await, "refs/heads/main", "{name} in {shell}");
            assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "没提交的\n", "{name} in {shell}");
            for command in &delete {
                paste(shell, &elsewhere, command).unwrap_or_else(|why| panic!("{name}: {command}\n{why}"));
            }
            assert_eq!(git(&dir, &["for-each-ref", "refs/agentoffice/kept"]).await, "", "{name} in {shell}");
            assert_eq!(branches().await.lines().count(), 2, "what was fetched stays: {name} in {shell}");
        }
    }
}

/// B5, a local folder: what was committed comes into a new folder beside the user's, and the internal copy stays as it is.
#[tokio::test]
async fn the_commands_of_a_local_folder_put_the_files_beside_it() {
    let elsewhere = test_dir("kept-refs-elsewhere");
    // How a path is quoted is the matter of the test above; here two are enough.
    for name in folders().into_iter().take(2) {
        for shell in SHELLS {
            let (_root, copy, kept) = repository("copy").await;
            let beside = test_dir("kept-refs-user");
            let own = beside.join(name);
            std::fs::create_dir(&own).unwrap();
            let run = json!({"workspace": copy.to_string_lossy(), "workspaceKey": own.to_string_lossy(), "targetKind": LOCAL_FOLDER,
                KEPT_REFS: record(&kept)});
            let text = kept_refs_note(&run).unwrap();
            assert!(text.contains("内部副本") && text.contains("旁边的一个新文件夹"), "{text}");
            // It is said of runs that have nothing to write back too.
            assert!(!text.contains("写回"), "{text}");
            if shell == "cmd" && text.contains("请在 PowerShell 里运行") {
                continue;
            }
            for command in commands(&text, "取回：") {
                paste(shell, &elsewhere, &command).unwrap_or_else(|why| panic!("{name}: {command}\n{why}"));
            }
            let mut found: Vec<String> = std::fs::read_dir(&*beside)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| *path != own)
                .map(|path| {
                    assert!(path.file_name().unwrap().to_string_lossy().starts_with(&format!("{name}-取回-")), "{path:?}");
                    std::fs::read_to_string(path.join("a.txt")).unwrap()
                })
                .collect();
            found.sort();
            assert_eq!(found, ["att-1\n", "att-2\n"], "{name} in {shell}: {text}");
            assert_eq!(std::fs::read_dir(&own).unwrap().count(), 0, "nothing comes into the user's own folder");
            assert_eq!(git(&copy, &["symbolic-ref", "HEAD"]).await, "refs/heads/main");
            assert_eq!(git(&copy, &["status", "--porcelain"]).await, "");
            assert_eq!(git(&copy, &["for-each-ref", "--format=%(refname)", "refs/heads"]).await, "refs/heads/main");
        }
    }
}

#[test]
fn a_path_is_quoted_for_the_shell_it_is_pasted_into() {
    for (path, windows, want) in [
        (r"C:\a b\项目", true, ("\"C:/a b/项目\"", false)),
        (r"C:\it's", true, ("\"C:/it's\"", false)),
        (r"C:\$x\it's", true, ("'C:/$x/it''s'", true)),
        (r"C:\“a”", true, ("'C:/“a”'", true)),
        (r"C:\50%", true, ("\"C:/50%\"", true)),
        ("/a b/it's $x", false, (r"'/a b/it'\''s $x'", false)),
    ] {
        assert_eq!(quoted(path, windows), (want.0.to_string(), want.1), "{path}");
    }
}

/// What is told is what is there: a ref that is gone is not offered, and "kept" is not counted from the record.
#[test]
fn a_ref_that_is_gone_or_was_not_seen_is_told_as_that() {
    let one = |n: i64, gone: Value| json!({"attempt": n, "taskId": "t1", "ref": format!("refs/agentoffice/kept/r/{n}"), "sha": "ab".repeat(20), "gone": gone});
    let both = json!({"workspace": "/w", KEPT_REFS: [one(1, json!(true)), one(2, json!(false))]});
    let text = kept_refs_note(&both).unwrap();
    assert!(text.contains("保留了 1 份") && text.contains("另有 1 份当时另存过"), "{text}");
    assert_eq!(commands(&text, "取回：").len(), 1, "{text}");
    assert!(any_there(&both));
    let gone = json!({"workspace": "/w", KEPT_REFS: [one(1, json!(true))]});
    let text = kept_refs_note(&gone).unwrap();
    assert!(!text.contains("保留了") && !text.contains("git -C"), "{text}");
    assert!(!any_there(&gone));
    let unsure = json!({"workspace": "/w", KEPT_REFS: [one(1, Value::Null)], "keptUnsure": "git 没有回应"});
    let text = kept_refs_note(&unsure).unwrap();
    assert!(text.contains("git 没有回应，没能核对现在还在不在"), "{text}");
    assert!(!any_there(&unsure));
    assert_eq!(kept_refs_note(&json!({"workspace": "/w"})), None);
}

#[test]
fn the_record_only_grows_and_names_each_ref_once() {
    let (a, b) = (json!({"ref": "a", "attempt": 1}), json!({"ref": "b", "attempt": 2}));
    assert_eq!(union(&json!([a]), &json!([a, b])), [a.clone(), b.clone()]);
    assert_eq!(union(&json!([a, b]), &json!([b])), [a.clone(), b.clone()]);
    assert_eq!(union(&json!([a]), &Value::Null), [a]);
    assert_eq!(union(&Value::Null, &json!([b])), [b]);
}

#[test]
fn what_was_said_of_a_deleted_ref_is_taken_back_once_and_of_no_other() {
    let text = "引用 `refs/agentoffice/kept/r/1`（提交 `x`），引用 `refs/agentoffice/kept/r/12`";
    let gone = ["refs/agentoffice/kept/r/1".to_string()];
    let now = without(text, &gone).unwrap();
    assert_eq!(now, format!("引用 `refs/agentoffice/kept/r/1`{TAKEN_BACK}（提交 `x`），引用 `refs/agentoffice/kept/r/12`"));
    assert_eq!(without(&now, &gone), None);
}

/// B1: each part of the sentence follows from what is there.
#[test]
fn the_line_after_a_failed_cleanup_says_what_is_there() {
    let ctx = Context {
        workspace_path: PathBuf::from("/内部副本"),
        execution_path: PathBuf::from("/trees/th"),
        base_commit: None,
        branch_name: Some("agentoffice/th".into()),
        is_git_worktree: true,
        ..Default::default()
    };
    let pinned = ("refs/agentoffice/kept/r/1".to_string(), "ab".repeat(20));
    let say = |folder, branch, pinned| not_put_away(&ctx, "原因", pinned, Left { folder, branch }, true);
    let whole = say(Still::Whole, Still::Whole, None);
    assert!(whole.contains("原样留在工作树 `/trees/th`（分支 `agentoffice/th`）"), "{whole}");
    for folder in [Still::Part, Still::Gone, Still::Unknown] {
        for branch in [Still::Whole, Still::Gone, Still::Unknown] {
            let said = say(folder, branch, Some(&pinned));
            assert!(said.starts_with("无法安全清理上一次的工作树，未自动重做：原因。"), "{said}");
            assert!(!said.contains("原样留在"), "{said}");
            assert_eq!(said.contains("已经删掉了"), folder == Still::Gone, "{said}");
            assert_eq!(said.contains("没能删完"), folder == Still::Part, "{said}");
            assert!(said.contains("引用 `refs/agentoffice/kept/r/1`") && said.contains("内部副本 `/内部副本`"), "{said}");
            assert_eq!(
                said.contains("分支 `agentoffice/th` 还在，") || said.contains("分支 `agentoffice/th` 还在。"),
                branch == Still::Whole,
                "{said}"
            );
            assert_eq!(said.contains("没有说清"), branch == Still::Unknown, "{said}");
        }
    }
}
