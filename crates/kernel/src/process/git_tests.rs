use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::*;
use crate::consent::Command;
use crate::local::mirror;
use crate::local::scan::{Native, ScanOptions};
use crate::process::{self, env};
use crate::util::test_dir;
use crate::worktree::{self, GIT_TIME_LIMIT};

const HELPER_DIR: &str = "AF_KERNEL_TEST_GIT_ENV_DIR";

/// Kept for the user: who they are and how to reach a server.
const KEPT: [&str; 12] = [
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "GIT_PROXY_COMMAND",
    "GIT_SSL_CAINFO",
    "GIT_AUTHOR_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_EXEC_PATH",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_CEILING_DIRECTORIES",
];

fn names(env: Vec<(OsString, OsString)>) -> BTreeSet<String> {
    env.into_iter().map(|(name, _)| name.into_string().unwrap()).collect()
}

#[test]
fn only_the_repository_variables_are_removed() {
    let all = || LOCAL_VARS.iter().chain(&KEPT).map(|name| (name.to_string(), "x".to_string()));
    let kept: BTreeSet<String> = KEPT.iter().map(|name| name.to_string()).collect();

    // Inherited from the kernel, and set again by the caller's own patch.
    let Env::Worker(patch) = without_local_vars(Env::Worker(vec![("GIT_DIR".into(), Some("y".into()))])) else { panic!() };
    for windows in [false, true] {
        let inherited = all().map(|(name, value)| (name.into(), value.into()));
        assert_eq!(names(env::worker_env(inherited, &patch, windows)), kept);
    }

    assert_eq!(names(process::child_env(&spec(["status"], Env::Exact(all().collect())).env)), kept);
}

/// Git's own list may grow; a name it has and we do not would reach the kernel's git.
#[tokio::test]
async fn the_list_covers_what_this_git_calls_local() {
    let dir = test_dir("git-env-list");
    let printed = worktree::git(&dir, &["rev-parse", "--local-env-vars"]).await;
    assert!(printed.ok, "{printed:?}");
    let missing: Vec<&str> = printed.stdout.lines().filter(|name| !LOCAL_VARS.contains(name)).collect();
    assert!(printed.stdout.lines().count() > 10 && missing.is_empty(), "add to LOCAL_VARS: {missing:?}");
    // Not in git's list (see LOCAL_VARS); an older git does not know it, so name it here.
    assert!(LOCAL_VARS.contains(&"GIT_REFERENCE_BACKEND"));
}

async fn git(dir: &Path, args: &[&str]) -> String {
    let done = worktree::git(dir, args).await;
    assert!(done.ok, "git {args:?}: {}", done.stderr);
    done.stdout.trim().to_string()
}

async fn repo(dir: &Path, text: &str) -> String {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]).await;
    let config = dir.join(".git").join("config");
    let settings = "[user]\n\tname = T\n\temail = t@example.invalid\n[commit]\n\tgpgsign = false\n[core]\n\tautocrlf = false\n";
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + settings).unwrap();
    std::fs::write(dir.join("a.txt"), text).unwrap();
    git(dir, &["add", "a.txt"]).await;
    git(dir, &["commit", "-q", "-m", "first"]).await;
    git(dir, &["branch", "victim"]).await;
    git(dir, &["branch", "victim-of-setup"]).await;
    git(dir, &["rev-parse", "HEAD"]).await
}

/// Every file below `root` (relative path and bytes), `.git` included.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.insert(path.strip_prefix(root).unwrap().to_path_buf(), std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// Runs in a child test process that the test below started with git variables of another
/// repository; without its folder variable it does nothing.
#[tokio::test]
async fn helper_entry() {
    let Some(dir) = std::env::var_os(HELPER_DIR) else { return };
    let dir = PathBuf::from(dir);
    // Must be created here, not where GIT_DIR says.
    let base = repo(&dir, "one\n").await;
    assert!(dir.join(".git").join("HEAD").is_file());

    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git(&dir, &["add", "--all"]).await;
    git(&dir, &["commit", "-q", "-m", "second"]).await;
    let sha = git(&dir, &["rev-parse", "HEAD"]).await;
    assert_eq!(git(&dir, &["ls-files"]).await, "a.txt\nb.txt");
    // The reviewer's diff has its own git call.
    let (coverage, text, _) = crate::orchestrator::coverage::collect(&dir, &base, &sha, vec![], true).await;
    assert!(text.contains("+two") && coverage["bytes"] == text.len(), "{coverage}");

    let deleted = worktree::delete_branch(&dir, "victim", None, GIT_TIME_LIMIT).await;
    assert!(deleted.ok, "{deleted:?}");
    // A setup command of the project that is git itself.
    let setup = Command { name: "setup 1".into(), command: "git update-ref -d refs/heads/victim-of-setup".into() };
    assert_eq!(worktree::run_setup_commands(&dir, &[setup]).await, ["setup OK: git update-ref -d refs/heads/victim-of-setup"]);
    assert_eq!(git(&dir, &["for-each-ref", "--format=%(refname:short)"]).await, "main");
    std::fs::write(dir.join("junk.txt"), "x").unwrap();
    git(&dir, &["reset", "-q", "--hard", &base]).await;
    git(&dir, &["clean", "-q", "-fd"]).await;
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n");
    assert!(!dir.join("junk.txt").exists() && !dir.join("b.txt").exists());

    // The mirror of a local folder: `git init`, then import and sync with their `reset --hard`.
    // Only in the round with a hook's variables: it is many more git calls, all built the same way.
    if std::env::var_os("GIT_PREFIX").is_none() {
        return;
    }
    let user = dir.with_extension("user");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("mine.txt"), "1\n").unwrap();
    let area = mirror::Area::new(&dir.with_extension("data").join("p1"), &user).unwrap();
    let (options, source, cancel) = (ScanOptions::v1(), Native, AtomicBool::new(false));
    let first = mirror::import(&area, &options, &source, None, &cancel, &mut |_, _, _| {}).await.unwrap();
    std::fs::write(user.join("mine.txt"), "22\n").unwrap();
    // Left over in the mirror, so the sync repairs it first.
    std::fs::write(area.mirror().join("junk.txt"), "x").unwrap();
    let second = mirror::sync(&area, &options, &source, None, &cancel, &mut |_, _, _| {}).await.unwrap();
    assert!(second.repaired && second.committed && second.head != first.head, "{second:?}");
    assert_eq!(git(&area.mirror(), &["rev-parse", "HEAD"]).await, second.head);
    assert_eq!(git(&area.mirror(), &["show", "HEAD:mine.txt"]).await, "22");
}

type Case = Vec<(&'static str, OsString)>;

/// The variables of each round, pointing into the repository `outer`.
fn cases(outer: &Path) -> Vec<Case> {
    let inside = |path: &str| outer.join(".git").join(path).into_os_string();
    let mut backend = OsString::from("files://");
    backend.push(outer.join(".git"));
    vec![
        vec![("GIT_DIR", inside(""))],
        // What a git hook gets.
        vec![("GIT_DIR", inside("")), ("GIT_INDEX_FILE", inside("index")), ("GIT_PREFIX", "".into())],
        vec![("GIT_WORK_TREE", outer.into())],
        vec![("GIT_INDEX_FILE", inside("index"))],
        vec![("GIT_OBJECT_DIRECTORY", inside("objects"))],
        vec![("GIT_COMMON_DIR", inside(""))],
        vec![("GIT_REFERENCE_BACKEND", backend)],
        vec![("GIT_CONFIG_PARAMETERS", "'core.bare'='true'".into())],
        vec![("GIT_CONFIG_COUNT", "1".into()), ("GIT_CONFIG_KEY_0", "core.bare".into()), ("GIT_CONFIG_VALUE_0", "true".into())],
    ]
}

/// The kernel's git works on its own folder and leaves the repository named by inherited
/// variables as it was, byte for byte. Each round has its own copy of that repository.
#[tokio::test]
async fn inherited_git_variables_do_not_reach_another_repository() {
    let root = test_dir("git-env");
    let template = root.join("template");
    repo(&template, "outer\n").await;
    std::fs::write(template.join("a.txt"), "not committed\n").unwrap();
    std::fs::write(template.join("untracked.txt"), "x\n").unwrap();
    let before = snapshot(&template);

    let mut rounds = Vec::new();
    for index in 0..cases(&template).len() {
        let outer = root.join(format!("outer-{index}"));
        for (rel, bytes) in &before {
            let path = outer.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        // Git wants this folder even when it is empty.
        std::fs::create_dir_all(outer.join(".git/refs/tags")).unwrap();
        let case = cases(&outer).swap_remove(index);
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["process::git::tests::helper_entry", "--exact", "--test-threads=1"])
            .env(HELPER_DIR, root.join(format!("own-{index}")))
            .envs(case.iter().map(|(name, value)| (name, value)))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(contain::windows::CREATE_NO_WINDOW);
        }
        rounds.push((case, outer, command.spawn().unwrap()));
    }
    // All of them end before the first assertion, so none is left behind by a failure.
    let ended: Vec<_> = rounds.into_iter().map(|(case, outer, child)| (case, outer, child.wait_with_output().unwrap())).collect();
    for (case, outer, out) in ended {
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let after = snapshot(&outer);
        let changed: Vec<&PathBuf> = before.keys().chain(after.keys()).filter(|path| before.get(*path) != after.get(*path)).collect();
        assert!(changed.is_empty(), "{case:?} changed the other repository: {changed:?}\n{text}");
        assert!(out.status.success() && text.contains("1 passed"), "{case:?}: {text}");
    }
}

/// Product code of one source file: everything before its test module.
fn product(text: &str) -> &str {
    let end = text.match_indices("#[cfg(test)]").find(|(at, mark)| {
        let next = text[at + mark.len()..].trim_start();
        next.starts_with("mod tests {") || next.starts_with("pub(crate) mod tests {")
    });
    end.map_or(text, |(at, _)| &text[..at])
}

/// A new git call must go through [`spec`]: no other product file names the program.
#[test]
fn only_this_module_names_the_git_program() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut seen, mut offenders, mut stack) = (0, Vec::new(), vec![root.clone()]);
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                if !rel.ends_with("/tests") {
                    stack.push(path);
                }
                continue;
            }
            if !rel.ends_with(".rs") || rel.ends_with("tests.rs") || rel == "process/git.rs" {
                continue;
            }
            seen += 1;
            let text = std::fs::read_to_string(&path).unwrap();
            for (index, line) in product(&text).lines().enumerate() {
                // What the API calls a Git project, not the program.
                let kind = rel == "local/routes.rs" && line.trim() == "ProjectKind::Git { .. } => \"git\",";
                if !kind && (line.contains("\"git\"") || line.contains("\"git.exe\"")) {
                    offenders.push(format!("{rel}:{}: {}", index + 1, line.trim()));
                }
            }
        }
    }
    assert!(seen > 100, "the source walk found only {seen} files");
    assert!(offenders.is_empty(), "start git with process::git::spec: {offenders:#?}");
}
