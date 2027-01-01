//! Tests only: a program that "ran out of time" or "could not start", without a clock.
//!
//! [`super::run`] and what feeds a git (`worktree::git_fed`) ask here first. A rule names the calls it answers for by their folder and
//! arguments, so tests that run side by side in folders of their own do not meet; the call it
//! answers for starts no process. The rule ends with its [`Pretend`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::resolve::ResolveError;
use super::{Finished, SpawnError, Spec};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    TimedOut,
    /// Ended by `stop()` or the kernel's shutdown.
    Stopped,
    /// No such program on this computer.
    NotFound,
    /// None was found, and a folder where it could be cannot be read.
    Unreadable,
    /// The program is there and the system refused to start it.
    NotStarted,
    /// Ended by a signal / killed without an exit code.
    Killed,
    /// Ran to its own end with this exit code.
    Exited(i32),
}

type When = Arc<dyn Fn(&Spec) -> bool + Send + Sync>;

struct Rule {
    id: u64,
    end: End,
    when: When,
    hits: Arc<AtomicUsize>,
}

static RULES: Mutex<Vec<Rule>> = Mutex::new(Vec::new());

fn rules() -> std::sync::MutexGuard<'static, Vec<Rule>> {
    RULES.lock().unwrap_or_else(|p| p.into_inner())
}

/// A rule in force until it is dropped.
pub struct Pretend {
    id: u64,
    hits: Arc<AtomicUsize>,
}

impl Pretend {
    /// How many calls it answered. A test that never got here proves nothing.
    pub fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

impl Drop for Pretend {
    fn drop(&mut self) {
        rules().retain(|r| r.id != self.id);
    }
}

pub fn pretend(end: End, when: impl Fn(&Spec) -> bool + Send + Sync + 'static) -> Pretend {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (id, hits) = (NEXT.fetch_add(1, Ordering::Relaxed), Arc::new(AtomicUsize::new(0)));
    rules().push(Rule { id, end, when: Arc::new(when), hits: hits.clone() });
    Pretend { id, hits }
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Calls in `dir` or below it that have all of `words` among their arguments.
pub fn in_dir(dir: &Path, words: &[&str]) -> impl Fn(&Spec) -> bool + Send + Sync + use<> {
    let dir = real(dir);
    let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
    move |spec| spec.cwd.as_ref().is_some_and(|c| real(c).starts_with(&dir)) && words.iter().all(|w| spec.args.contains(w))
}

pub(crate) fn ending(spec: &Spec) -> Option<Result<Arc<Finished>, SpawnError>> {
    let rules = rules();
    let rule = rules.iter().find(|r| (r.when)(spec))?;
    rule.hits.fetch_add(1, Ordering::SeqCst);
    Some(match rule.end {
        End::TimedOut => Ok(Arc::new(Finished { timed_out: true, tree_confirmed_empty: false, ..Finished::default() })),
        End::Stopped => Ok(Arc::new(Finished { stopped: true, tree_confirmed_empty: false, ..Finished::default() })),
        End::NotFound => Err(SpawnError::Resolve(ResolveError::NotFound(spec.program.clone()))),
        End::Unreadable => Err(SpawnError::Resolve(ResolveError::Unreadable { name: spec.program.clone(), folder: "/shut".into() })),
        End::NotStarted => Err(SpawnError::Start(std::io::Error::other("refused"))),
        End::Killed => Ok(Arc::new(Finished { tree_confirmed_empty: false, ..Finished::default() })),
        End::Exited(code) => Ok(Arc::new(Finished {
            code: Some(code),
            stderr: "fatal: simulated git error".into(),
            tree_confirmed_empty: false,
            ..Finished::default()
        })),
    })
}
