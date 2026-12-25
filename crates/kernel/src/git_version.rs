//! Whether the git of this computer is new enough. [`MIN_GIT`] is the only place that says what is.
//!
//! Asked before the kernel starts something git is needed for: importing or refreshing a local folder, approving
//! or starting a plan, starting a run, going on with an interrupted one, checking a delivery, taking a write-back
//! back. An older git would refuse one command in the middle of the work, in words that say nothing to the user.
//!
//! Only a version that was read and is new enough counts. A git that is not there, gives no answer or answers
//! something else is refused as well, each in its own words: not knowing the version is not a version.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::process::{self, Env, Output, SpawnError, resolve::ResolveError};

/// `git worktree list -z` came with 2.36; nothing else the kernel uses is newer.
/// `GIT_MIN_VERSION` in `packages/ui/src/components/gitGuideText.ts` says the same (its test compares them).
pub const MIN_GIT: (u32, u32) = (2, 36);

const DOWNLOADS: &str = "https://git-scm.com/downloads";
const LIMIT: Duration = Duration::from_secs(8);
const WORDS: usize = 200;

/// What is known about the git of this computer.
#[derive(Debug, Clone, PartialEq)]
pub enum Installed {
    Ready(String),
    TooOld(String),
    Missing,
    /// It could not be asked or gave no version, and this is what happened.
    Unknown(String),
}

impl Installed {
    /// The version, whether it is enough or not.
    pub fn version(&self) -> Option<&str> {
        match self {
            Installed::Ready(version) | Installed::TooOld(version) => Some(version),
            Installed::Missing | Installed::Unknown(_) => None,
        }
    }

    /// Why nothing can be started with it, for the user.
    pub fn enough(&self) -> Result<(), String> {
        let least = format!("{}.{}", MIN_GIT.0, MIN_GIT.1);
        Err(match self {
            Installed::Ready(_) => return Ok(()),
            Installed::TooOld(version) => {
                format!("这台电脑上的 Git 是 {version}，版本太旧，至少要 {least}。请到 {DOWNLOADS} 升级后再试")
            }
            Installed::Missing => format!("这台电脑上没有找到 Git，需要 {least} 或更新的版本。请到 {DOWNLOADS} 安装后再试"),
            Installed::Unknown(why) => {
                format!("没有问到这台电脑上 Git 的版本（{why}），至少要 {least}。请稍后再试；一直这样的话，到 {DOWNLOADS} 重新安装")
            }
        })
    }
}

/// `git version 2.47.0.windows.1` → the version as git writes it and whether it is enough. `None` when it does not
/// begin with two numbers. What follows them does not count: a release candidate has the commands of its release.
fn read(output: &str) -> Option<(String, bool)> {
    let version = output.trim().strip_prefix("git version ")?.split_whitespace().next()?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?;
    let minor = minor[..minor.find(|c: char| !c.is_ascii_digit()).unwrap_or(minor.len())].parse::<u32>().ok()?;
    Some((version.to_string(), (major, minor) >= MIN_GIT))
}

fn judge(output: &str) -> Installed {
    match read(output) {
        Some((version, true)) => Installed::Ready(version),
        Some((version, false)) => Installed::TooOld(version),
        None => Installed::Unknown(format!("它回答的是：{}", words(output))),
    }
}

fn words(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("空的");
    line.chars().take(WORDS).collect()
}

/// A good answer is not asked for again: git is not replaced by an older one while the kernel runs, and a user
/// who was refused can install a newer one and go on without a restart.
static ENOUGH: AtomicBool = AtomicBool::new(false);

/// Asks git, in `folder` (the kernel's own data folder).
pub async fn installed(folder: &Path) -> Installed {
    #[cfg(test)]
    if let Some(answer) = pretend::answer(folder) {
        return answer.map_or(Installed::Missing, |output| judge(&output));
    }
    let spec = process::git::spec(["--version"], Env::Worker(Vec::new()));
    let found = match process::run(spec.cwd(folder).time_limit(LIMIT).output(Output::Capture(4096))).await {
        Ok(done) if done.success() => judge(&done.stdout),
        Ok(done) if done.timed_out => Installed::Unknown(format!("{} 秒内没有回答", LIMIT.as_secs())),
        Ok(done) if done.stopped => Installed::Unknown("程序正在退出".into()),
        Ok(done) => Installed::Unknown(format!("它没能正常运行：{}", words(&done.stderr))),
        Err(SpawnError::Resolve(ResolveError::NotFound(_))) => Installed::Missing,
        Err(error) => Installed::Unknown(error.to_string()),
    };
    // No answer this time takes nothing back.
    if !matches!(found, Installed::Unknown(_)) {
        ENOUGH.store(matches!(found, Installed::Ready(_)), Ordering::Relaxed);
    }
    found
}

/// Refuses, in the user's words, when git cannot be used. To be asked before anything is started or stored.
pub async fn need(folder: &Path) -> Result<(), String> {
    #[cfg(test)]
    if pretend::answer(folder).is_some() {
        return installed(folder).await.enough();
    }
    if ENOUGH.load(Ordering::Relaxed) {
        return Ok(());
    }
    installed(folder).await.enough()
}

/// Another git for the kernel with this data folder; the tests next to it keep the real one.
#[cfg(test)]
pub(crate) mod pretend {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static ANSWERS: Mutex<Vec<(PathBuf, Option<String>)>> = Mutex::new(Vec::new());

    /// In force until it is dropped.
    pub(crate) struct Pretended(PathBuf);

    impl Drop for Pretended {
        fn drop(&mut self) {
            ANSWERS.lock().unwrap_or_else(|p| p.into_inner()).retain(|a| a.0 != self.0);
        }
    }

    /// `git --version` prints `output`; `None`: there is no git.
    pub(crate) fn git(folder: &Path, output: Option<&str>) -> Pretended {
        ANSWERS.lock().unwrap_or_else(|p| p.into_inner()).push((folder.into(), output.map(str::to_string)));
        Pretended(folder.into())
    }

    pub(super) fn answer(folder: &Path) -> Option<Option<String>> {
        ANSWERS.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|a| a.0 == folder).map(|a| a.1.clone())
    }
}

#[cfg(test)]
#[path = "git_version_tests.rs"]
mod tests;
