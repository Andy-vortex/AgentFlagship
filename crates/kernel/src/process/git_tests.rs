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
const KEPT: [&str; 18] = [
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_SSH_VARIANT",
    "GIT_ASKPASS",
    "GIT_TERMINAL_PROMPT",
    "GIT_PROXY_COMMAND",
    "GIT_SSL_CAINFO",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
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
    // `spec` cleans by itself: these two do not go through `child_env`, which cleans again.
    let Env::Worker(of_spec) = spec(["status"], Env::Worker(vec![])).env else { panic!() };
    for windows in [false, true] {
        for patch in [&patch, &of_spec] {
            let inherited = all().map(|(name, value)| (name.into(), value.into()));
            assert_eq!(names(env::worker_env(inherited, patch, windows)), kept);
        }
    }
    let Env::Exact(list) = spec(["status"], Env::Exact(all().collect())).env else { panic!() };
    assert_eq!(list.into_iter().map(|(name, _)| name).collect::<BTreeSet<_>>(), kept);

    // And `child_env` cleans an exact list by itself, whoever made it.
    assert_eq!(names(process::child_env(&Env::Exact(all().collect()))), kept);
}

/// Git's own list may grow; a name it has and we do not would reach the kernel's git.
#[tokio::test]
async fn the_list_covers_what_this_git_calls_local() {
    let dir = test_dir("git-env-list");
    let printed = worktree::git(&dir, &["rev-parse", "--local-env-vars"]).await;
    assert!(printed.ok, "{printed:?}");
    let missing: Vec<&str> = printed.stdout.lines().filter(|name| !LOCAL_VARS.contains(name)).collect();
    assert!(printed.stdout.lines().count() > 10 && missing.is_empty(), "add to LOCAL_VARS: {missing:?}");
    // Not in the list of every git (see LOCAL_VARS), so name them here.
    for name in ["GIT_REFERENCE_BACKEND", "GIT_INTERNAL_SUPER_PREFIX"] {
        assert!(LOCAL_VARS.contains(&name), "{name}");
    }
}

async fn git(dir: &Path, args: &[&str]) -> String {
    let done = worktree::git(dir, args).await;
    assert!(done.ok, "git {args:?}: {done:?}\n{}", how_it_ended());
    done.stdout.trim().to_string()
}

/// Seen once on a busy CI machine as `git ["init", …]: ` and nothing more: a git that ran out of time prints
/// nothing. The message has to say how it ended.
#[tokio::test]
#[should_panic(expected = "ended: TimedOut")]
async fn a_git_that_did_not_answer_a_test_is_named_as_that() {
    use crate::process::pretend::{End, in_dir, pretend};
    let dir = test_dir("git-helper-silent");
    let _silence = pretend(End::TimedOut, in_dir(&dir, &["init"]));
    git(&dir, &["init", "-q", "-b", "main"]).await;
}

/// Everything known about the last git command of this thread. Its stderr alone may be empty, as when the
/// time limit ended it. Of its environment only the `GIT_*` variables.
pub(crate) fn how_it_ended() -> String {
    let Some(worktree::ended::Ended { spec, took, result }) = worktree::ended::last() else { return "nothing noted".into() };
    let mut vars = process::child_env(&spec.env);
    vars.retain(|(name, _)| name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_"));
    vars.sort();
    let (program, args, cwd, limit) = (spec.program, spec.args, spec.cwd, spec.time_limit);
    format!("command: {program} {args:?}\nin: {cwd:?}\ntook {took:?} of {limit:?}\nenvironment: {vars:?}\nresult: {result:#?}")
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
    let crate::orchestrator::coverage::Collected { coverage, text, .. } =
        crate::orchestrator::coverage::collect(&dir, &base, &sha, vec![], true).await;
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

/// Every product file of this crate: its path below `src` and its product code.
fn product_files() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut files, mut stack) = (Vec::new(), vec![root.clone()]);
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
            if rel.ends_with(".rs") && !rel.ends_with("tests.rs") {
                files.push((rel, product(&std::fs::read_to_string(&path).unwrap()).to_string()));
            }
        }
    }
    assert!(files.len() > 100, "the source walk found only {} files", files.len());
    files
}

/// A new git call must go through [`spec`]: no other product file names the program.
#[test]
fn only_this_module_names_the_git_program() {
    let mut offenders = Vec::new();
    for (rel, text) in product_files() {
        if rel == "process/git.rs" {
            continue;
        }
        for (index, line) in text.lines().enumerate() {
            // What the API calls a Git project, not the program.
            let kind = rel == "local/routes.rs" && line.trim() == "ProjectKind::Git { .. } => \"git\",";
            if !kind && (line.contains("\"git\"") || line.contains("\"git.exe\"")) {
                offenders.push(format!("{rel}:{}: {}", index + 1, line.trim()));
            }
        }
    }
    assert!(offenders.is_empty(), "start git with process::git::spec: {offenders:#?}");
}

/// The statement `part` of the file `rel` names a type that starts programs in a way that a call
/// under another name can follow: `use .. as`, a type alias, an import. Not meant: the plain
/// `Command::new`, which is counted, and the signatures of the two files that start programs.
fn names_a_command_type(rel: &str, part: &str) -> bool {
    let part = part.replace("CommandExt", "").replace("process::Command::new", "");
    let imported = part.split("process::{").skip(1).any(|list| list.split('}').next().unwrap().contains("Command"));
    imported
        || part.contains("Command as ")
        || part.contains("CommandBuilder as ")
        || (rel != "process/mod.rs" && part.contains("process::Command"))
        || (rel != "pty.rs" && part.contains("CommandBuilder"))
}

/// A new place that starts a program must do it with a `process::Spec` or a `PtySpec`, whose
/// environment comes from `process::child_env`. So the few lines that make an operating system
/// command, or read the kernel's whole environment, are all listed here. The marks are text, so no
/// file may give the command types another name either.
#[test]
fn every_child_gets_its_environment_from_child_env() {
    let expected: BTreeMap<(&str, &str), usize> = BTreeMap::from([
        // The process layer: three launches of `command_for`, the Unix shim. `configure_command`
        // clears what they inherit and sets `child_env`.
        (("process/mod.rs", "Command::new"), 4),
        (("process/mod.rs", ".env_clear()"), 1),
        // `start_child`, and a copy of its start for tests of the Unix shim.
        (("process/mod.rs", "child_env(&"), 2),
        (("process/mod.rs", "from_kernel("), 1),
        // Terminals: with the shim and without.
        (("pty.rs", "CommandBuilder::new"), 2),
        (("pty.rs", ".env_clear()"), 1),
        (("pty.rs", "child_env(&"), 1),
        (("process/env.rs", "from_kernel("), 1),
        (("process/env.rs", "worker_env("), 1),
        (("process/env.rs", "vars_os("), 1),
        // Not in the product: `cfg(test)` helpers outside a test module. `cmd /C mklink /J` makes a
        // junction (`dir_link`), `icacls` takes the right to read a file away (`NoRight`). Neither runs git.
        (("util.rs", "Command::new"), 2),
        // Read a few names (PATH and the like) for an exact list.
        (("consent.rs", "from_kernel("), 1),
        (("orchestrator/preflight.rs", "from_kernel("), 1),
    ]);
    const MARKS: [&str; 8] =
        ["Command::new", "CommandBuilder::new", ".env_clear()", "child_env(&", "from_kernel(", "worker_env(", "vars_os(", "env::vars("];
    let files = product_files();
    let (mut found, mut renamed) = (BTreeMap::new(), Vec::new());
    for (rel, text) in &files {
        for mark in MARKS {
            let count = text.lines().filter(|line| !line.trim_start().starts_with("//")).map(|line| line.matches(mark).count()).sum();
            if count > 0 {
                found.insert((rel.as_str(), mark), count);
            }
        }
        let code: String = text.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
        renamed.extend(code.split(';').filter(|part| names_a_command_type(rel, part)).map(|part| format!("{rel}: {}", part.trim())));
    }
    assert!(renamed.is_empty(), "the marks do not see a command made under another name: {renamed:#?}");
    assert_eq!(found, expected, "start programs with process::Spec or PtySpec, whose environment child_env builds");
}

const HOOK_DIR: &str = "AF_KERNEL_TEST_IN_GIT_HOOK";
/// What the hook of [`in_git_hook`] sets.
const HOOK_VARS: [&str; 4] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"];

/// A stand-in for a CLI. It notes the git variables it was given and the repository git finds from
/// its working folder.
pub(crate) struct Probe {
    root: PathBuf,
}

/// The least that Git takes for a repository. Made by hand: what is tested is which repository the program under test
/// is led to, and a Git that only sets the scene can be ended by its time limit on a machine whose disk stands still.
fn bare_minimum(dir: &Path) {
    for folder in ["objects", "refs"] {
        std::fs::create_dir_all(dir.join(".git").join(folder)).unwrap();
    }
    std::fs::write(dir.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
}

/// Runs the test `name` (as `module_path!()` and the function name spell it) again in a child test
/// process that has the environment a git hook of another repository gives. In that child it
/// returns the probe for the test to start; in the first process, once the child has passed, `None`.
pub(crate) async fn in_git_hook(name: &str) -> Option<Probe> {
    if let Some(root) = std::env::var_os(HOOK_DIR) {
        return Some(Probe { root: root.into() });
    }
    let root = test_dir("git-hook");
    let probe = Probe { root: root.to_path_buf() };
    let outer = root.join("outer");
    bare_minimum(&outer);
    bare_minimum(&probe.own());
    probe.write();

    let inside = outer.join(".git");
    // Windows takes a variable name in any case.
    let names = if cfg!(windows) { ["Git_Dir", "git_work_tree", "Git_Index_File", "GIT_PREFIX"] } else { HOOK_VARS };
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([name.split_once("::").unwrap().1, "--exact", "--test-threads=1"])
        .current_dir(probe.own())
        .env(HOOK_DIR, &probe.root)
        .envs(names.into_iter().zip([inside.clone(), outer.clone(), inside.join("index"), PathBuf::new()]))
        .env("GIT_SSH_COMMAND", "ssh -v")
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(contain::windows::CREATE_NO_WINDOW);
    }
    let out = command.output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && text.contains("1 passed"), "{name}: {text}");
    None
}

impl Probe {
    /// The repository the probe's caller works in, and the working folder of the child test.
    pub(crate) fn own(&self) -> PathBuf {
        self.root.join("own")
    }

    /// The program to start; it takes any arguments.
    pub(crate) fn cli(&self) -> String {
        self.root.join(if cfg!(windows) { "probe.cmd" } else { "probe" }).to_string_lossy().into_owned()
    }

    fn report(&self) -> PathBuf {
        self.root.join("report.json")
    }

    fn write(&self) {
        let script = format!(
            "const fs = require('fs');\n\
             const git = require('child_process').spawnSync('git', ['rev-parse', '--absolute-git-dir'], {{ encoding: 'utf8', windowsHide: true }});\n\
             const names = Object.keys(process.env).map((n) => n.toUpperCase()).filter((n) => n.startsWith('GIT_'));\n\
             const gitDir = git.status === 0 ? fs.realpathSync.native(git.stdout.trim()) : git.stderr;\n\
             fs.writeFileSync({}, JSON.stringify({{ names, gitDir }}));\n\
             console.log('probe 1.0.0');\n",
            serde_json::json!(self.report())
        );
        std::fs::write(self.root.join("probe.js"), script).unwrap();
        #[cfg(windows)]
        std::fs::write(self.cli(), "@ECHO off\r\nSET \"dp0=%~dp0\"\r\nSET \"_prog=node\"\r\n\"%_prog%\" \"%dp0%\\probe.js\" %*\r\n")
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(self.cli(), format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", self.root.join("probe.js").display())).unwrap();
            std::fs::set_permissions(self.cli(), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// The probe ran, in the repository `repo`, and had none of the hook's variables. `inherits`: it was
    /// to have the user's other git variables.
    pub(crate) fn check(&self, repo: &Path, inherits: bool) {
        let text = std::fs::read_to_string(self.report()).expect("the probe was started");
        let report: serde_json::Value = serde_json::from_str(&text).unwrap();
        let names: Vec<&str> = report["names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect();
        let leaked: Vec<_> = names.iter().filter(|name| HOOK_VARS.contains(name) || LOCAL_VARS.contains(name)).collect();
        assert!(leaked.is_empty(), "the child inherited {leaked:?}");
        assert_eq!(names.contains(&"GIT_SSH_COMMAND"), inherits, "{names:?}");
        let expected = repo.join(".git").canonicalize().unwrap();
        let expected = expected.to_string_lossy();
        let found = Path::new(report["gitDir"].as_str().unwrap());
        assert!(found.starts_with(expected.strip_prefix(r"\\?\").unwrap_or(&expected)), "git worked on {found:?}, not {expected}");
    }
}
