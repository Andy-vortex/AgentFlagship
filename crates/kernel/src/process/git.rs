//! The one way the kernel starts git itself.
//!
//! Git reads its repository, index, object store and refs from environment variables before it
//! looks at the folder it runs in, and most of them also win over `--git-dir` / `--work-tree` on
//! the command line. A kernel started from a git hook, `git rebase -x` or a shell that exported
//! them would hand them to every git it starts, and `add`, `reset --hard` or `update-ref -d`
//! would then change that other repository. So each git the kernel starts is built by [`spec`],
//! which takes the variables of [`LOCAL_VARS`] out of its environment.
//!
//! A test in `git_tests.rs` keeps the program name `git` out of every other file.
//!
//! The other programs the kernel starts (AI CLIs, terminals, installers, setup commands) may run
//! git too; `process::child_env` takes the same variables out of what they inherit.
//!
//! Kept on purpose, because they say who the user is or how to reach a server, not which
//! repository to change: `GIT_SSH`, `GIT_SSH_COMMAND`, `GIT_ASKPASS`, `GIT_PROXY_COMMAND`,
//! `GIT_SSL_*`, `GIT_AUTHOR_*`, `GIT_COMMITTER_*`, `GIT_EXEC_PATH`, `GIT_CONFIG_GLOBAL`,
//! `GIT_CONFIG_SYSTEM`, `GIT_CONFIG_NOSYSTEM`, `GIT_CEILING_DIRECTORIES`.

use super::{Env, Spec};

/// The variables that tie git to one repository.
///
/// All but the last two are what `git rev-parse --local-env-vars` prints (git 2.56.0): git's own
/// list of what it must drop before it works on another repository. A name that only an older git
/// has stays here as well: this is all that any of them calls local. `GIT_CONFIG_KEY_<n>` and
/// `GIT_CONFIG_VALUE_<n>` are read only when `GIT_CONFIG_COUNT` is set, so they need no entry.
/// `GIT_INTERNAL_SUPER_PREFIX` is on the list of git 2.39.5, which macOS comes with, and no longer
/// on that of 2.56.0: the old one refuses most commands while it is set.
/// `GIT_REFERENCE_BACKEND` is missing from git's list, but it names the folder refs are read from
/// and written to: with it, `update-ref -d` deletes the branch of another repository.
pub const LOCAL_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
    "GIT_INTERNAL_SUPER_PREFIX",
    "GIT_REFERENCE_BACKEND",
];

/// `env` without [`LOCAL_VARS`], whether they come from the kernel's environment or from `env`
/// itself.
pub fn without_local_vars(env: Env) -> Env {
    match env {
        Env::Worker(mut patch) => {
            // Last, so that nothing earlier in the patch can set one again.
            patch.extend(LOCAL_VARS.iter().map(|name| (name.to_string(), None)));
            Env::Worker(patch)
        }
        Env::Exact(mut list) => {
            list.retain(|(name, _)| !LOCAL_VARS.iter().any(|local| name.eq_ignore_ascii_case(local)));
            Env::Exact(list)
        }
    }
}

/// A git command with `env` as its environment, minus [`LOCAL_VARS`].
pub fn spec(args: impl IntoIterator<Item = impl Into<String>>, env: Env) -> Spec {
    Spec::new("git", args).env(without_local_vars(env))
}

#[cfg(test)]
#[path = "git_tests.rs"]
pub(crate) mod tests;
