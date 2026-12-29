//! What a test of the write-back prints when it finds something wrong, so that a failure which nobody can bring
//! back still says what the system refused: the error with its kind and number, the step it came from, and what
//! was on the disk right after. Nothing here decides whether a test passes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use super::journal::{JOURNAL_FILE, Journal};
use crate::logging;

/// How many failures of one kind are printed in full, how many kinds of errors, and names of a folder.
const SHOWN: usize = 3;
const KINDS: usize = 12;
const LISTED: usize = 60;
const REFUSED_KEPT: usize = 16;

type Refuse = Box<dyn FnMut(&'static str, &Path) -> bool>;

thread_local! {
    /// The steps of `journal::step` that failed on this thread, the last ones.
    static REFUSED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Which steps are to fail on this thread.
    static REFUSE: RefCell<Option<Refuse>> = const { RefCell::new(None) };
}

/// `journal::step` in tests: as the system does it, unless this step is to fail.
pub(super) fn step<T>(what: &'static str, at: &Path, run: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let refuse = refused_everywhere(what, at) || REFUSE.with_borrow_mut(|refuse| refuse.as_mut().is_some_and(|refuse| refuse(what, at)));
    // 5: `EIO`, and on Windows "access denied".
    let code = refused_write(what, at).or(refuse.then_some(5));
    let done = code.map_or_else(run, |code| Err(io::Error::from_raw_os_error(code)));
    if let Err(error) = &done {
        REFUSED.with_borrow_mut(|all| {
            if all.len() == REFUSED_KEPT {
                all.remove(0);
            }
            all.push(format!("{what}: {}", told(error)));
        });
    }
    done
}

/// Has the steps fail for which `refuse` says so while `run` is at work on this thread.
pub(super) fn refusing<T>(refuse: impl FnMut(&'static str, &Path) -> bool + 'static, run: impl FnOnce() -> T) -> T {
    REFUSE.set(Some(Box::new(refuse)));
    let done = run();
    REFUSE.set(None);
    done
}

/// A step that fails whatever thread it is on, once the journal it is about is over: `times` times, or always.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Refusal {
    pub step: &'static str,
    pub times: usize,
}

/// By the name of the folder in the data folder that has the journals.
static EVERYWHERE: Mutex<BTreeMap<String, Vec<Refusal>>> = Mutex::new(BTreeMap::new());

/// Has these steps fail in whole runs of the program on the project with this name, until the next call.
pub(crate) fn refuse_everywhere(project: &str, steps: &[Refusal]) {
    EVERYWHERE.lock().unwrap().insert(project.into(), steps.to_vec());
}

/// Whether the journal in `at` is over, without a step of [`step`].
pub(super) fn end_written(at: &Path) -> bool {
    let raw = fs::read(at.join(JOURNAL_FILE)).ok();
    raw.and_then(|raw| serde_json::from_slice::<Journal>(&raw).ok()).is_some_and(|journal| !journal.is_open())
}

/// How many of the next journals are still written, how many after them are not, and what the system says then: by the
/// same name as [`EVERYWHERE`].
static WRITES: Mutex<BTreeMap<String, (usize, usize, i32)>> = Mutex::new(BTreeMap::new());

/// Has the journals of the project with this name not written, `times` times from the next one but `skip`.
pub(crate) fn refuse_writes(project: &str, skip: usize, times: usize, code: i32) {
    WRITES.lock().unwrap().insert(project.into(), (skip, times, code));
}

fn refused_write(what: &str, at: &Path) -> Option<i32> {
    if what != "write the new journal" {
        return None;
    }
    let mut all = WRITES.lock().unwrap();
    let of = at.ancestors().filter_map(|dir| dir.file_name()).find(|name| all.contains_key(&*name.to_string_lossy()))?;
    let (skip, times, code) = all.get_mut(&*of.to_string_lossy())?;
    if *skip > 0 {
        *skip -= 1;
        return None;
    }
    (*times > 0).then(|| {
        *times -= 1;
        *code
    })
}

fn refused_everywhere(what: &str, at: &Path) -> bool {
    let mut all = EVERYWHERE.lock().unwrap();
    let of = at.ancestors().filter_map(|dir| dir.file_name()).find(|name| all.contains_key(&*name.to_string_lossy()));
    let Some(steps) = of.and_then(|name| all.get_mut(&*name.to_string_lossy())) else { return false };
    let Some(step) = steps.iter_mut().find(|step| step.step == what && step.times > 0) else { return false };
    // Before its end is written every step does what it has to: that they fail there is what other tests are for.
    // What is over is filed; that folder has no journal of its own.
    let over = end_written(at) || what.starts_with("make");
    if over {
        step.times -= 1;
    }
    over
}

/// An error with all that the system said.
pub(super) fn told(error: &io::Error) -> String {
    format!("{error} (kind {:?}, raw_os_error {:?})", error.kind(), error.raw_os_error())
}

/// Forgets what was logged and what failed on this thread: before the case that is judged next.
pub(super) fn forget() {
    drop(logging::taken_for_test());
    REFUSED.take();
}

/// What there is to see of one case that went wrong.
pub(super) struct Evidence {
    pub at: Duration,
    /// The folder the case worked in.
    pub bench: String,
    /// The errors, in the words of the program and of the system.
    pub errors: Vec<String>,
    pub text: String,
}

/// To be called on the thread of the case, right after it. `folders`: what to look at.
pub(super) fn evidence(at: Duration, bench: &Path, folders: &[&Path]) -> Evidence {
    let mut errors: Vec<String> = REFUSED.take().into_iter().map(|one| format!("refused: {one}")).collect();
    let mut text = String::new();
    for line in logging::taken_for_test() {
        let _ = writeln!(text, "  log: {} {} {}", line["level"].as_str().unwrap_or("?"), line["message"], line["fields"]);
        if let Some(error) = line["fields"]["error"].as_str() {
            errors.push(format!("logged: {} {error}", line["message"]));
        }
    }
    for error in errors.iter().filter(|error| error.starts_with("refused: ")) {
        let _ = writeln!(text, "  {error}");
    }
    for folder in folders {
        look(folder, &mut text);
    }
    Evidence { at, bench: bench.file_name().unwrap_or_default().to_string_lossy().into_owned(), errors, text }
}

/// Whether the folder can be opened now, what is in it, and what its journals say.
fn look(folder: &Path, text: &mut String) {
    let said = |done: io::Result<()>| done.map_or_else(|error| told(&error), |()| "ok".into());
    let _ = write!(text, "  {}: metadata {}", folder.display(), said(fs::metadata(folder).map(drop)));
    // Without a flag of its own Windows opens no folder.
    #[cfg(unix)]
    let _ = write!(text, ", open {}", said(fs::File::open(folder).map(drop)));
    let _ = writeln!(text, ", list {}", said(fs::read_dir(folder).map(drop)));
    let mut names = Vec::new();
    list(folder, "", &mut names);
    for name in names.iter().take(LISTED) {
        let _ = writeln!(text, "    {name}");
    }
    if names.len() > LISTED {
        let _ = writeln!(text, "    and {} more", names.len() - LISTED);
    }
}

fn list(dir: &Path, above: &str, out: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => return out.push(format!("{above} cannot be listed: {}", told(&error))),
    };
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by_key(|entry| entry.as_ref().map(|entry| entry.file_name()).unwrap_or_default());
    for entry in entries {
        let (path, name) = match entry {
            Ok(entry) => (entry.path(), format!("{above}{}", entry.file_name().to_string_lossy())),
            Err(error) => {
                out.push(format!("{above} an entry cannot be read: {}", told(&error)));
                continue;
            }
        };
        match fs::symlink_metadata(&path) {
            Err(error) => out.push(format!("{name}: {}", told(&error))),
            Ok(meta) if meta.is_dir() => {
                out.push(format!("{name}/"));
                list(&path, &format!("{name}/"), out);
            }
            Ok(meta) if meta.file_type().is_symlink() => out.push(format!("{name} is a link")),
            Ok(meta) => {
                out.push(format!("{name} {} bytes", meta.len()));
                if name.ends_with(JOURNAL_FILE) {
                    out.push(journal(&path));
                }
            }
        }
    }
}

/// Where the journal stands: that is the step it stopped at.
fn journal(path: &Path) -> String {
    let read = fs::read(path).and_then(|raw| serde_json::from_slice::<Journal>(&raw).map_err(io::Error::from));
    match read {
        Err(error) => format!("  cannot be read: {}", told(&error)),
        Ok(journal) => {
            let ops = journal.ops.iter().map(|op| {
                format!(
                    "{} {:?} {:?} {:?} {:?} mark {:?} end {:?}",
                    op.path,
                    op.kind,
                    op.status,
                    op.phase,
                    op.dir,
                    op.mark,
                    op.end.as_ref().map(|end| end.now)
                )
            });
            format!("  {:?}, outcome {:?}: {}", journal.state, journal.outcome, ops.collect::<Vec<_>>().join("; "))
        }
    }
}

/// How often a kind of failure was there, and the numbers and words of its first cases.
type Kind<'a> = (usize, Vec<(usize, &'a String)>);

/// All that went wrong in a test of many cases: how often each kind, which errors there were, where and when, and
/// the first few cases of each kind in full. `wrong`: the case, what was wrong with it, and what there was to see.
pub(super) fn report(wrong: &[(String, Vec<String>, Evidence)]) -> String {
    let mut kinds: BTreeMap<String, Kind> = BTreeMap::new();
    let mut errors: BTreeMap<&String, usize> = BTreeMap::new();
    let mut benches: BTreeMap<&String, (usize, Duration, Duration)> = BTreeMap::new();
    for (n, (_, found, seen)) in wrong.iter().enumerate() {
        for one in found {
            let (count, first) = kinds.entry(one.chars().take(60).collect()).or_default();
            *count += 1;
            if first.len() < SHOWN {
                first.push((n, one));
            }
        }
        for error in &seen.errors {
            *errors.entry(error).or_default() += 1;
        }
        let (count, first, last) = benches.entry(&seen.bench).or_insert((0, seen.at, seen.at));
        (*count, *first, *last) = (*count + 1, seen.at.min(*first), seen.at.max(*last));
    }
    let mut out = String::new();
    let mut cases = Vec::new();
    for (count, first) in kinds.values() {
        let _ = writeln!(out, "{count} times, first:");
        for (n, one) in first {
            let _ = writeln!(out, "  case {n}: {one}");
            if !cases.contains(n) {
                cases.push(*n);
            }
        }
    }
    let _ = writeln!(out, "errors, {} kinds:", errors.len());
    let mut errors: Vec<_> = errors.into_iter().collect();
    errors.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (error, count) in errors.iter().take(KINDS) {
        let _ = writeln!(out, "  {count} times {error}");
    }
    for (bench, (count, first, last)) in benches {
        let _ = writeln!(out, "in {bench}: {count} cases, {first:.1?} to {last:.1?} after the start");
    }
    for n in cases.into_iter().take(KINDS) {
        let (case, _, seen) = &wrong[n];
        let _ = writeln!(out, "case {n}, {:.1?} after the start, in {}: {case}\n{}", seen.at, seen.bench, seen.text);
    }
    out
}

// 700 failures at once say how many there were, and what the system said, and do not drown it.
#[test]
fn many_failures_of_one_kind_are_counted_and_only_the_first_are_printed() {
    let dir = crate::util::test_dir("evidence");
    let wrong: Vec<_> = (0..700)
        .map(|n| {
            forget();
            let failed = refusing(|_, _| true, || step("open the folder to sync it", &dir, || Ok(())));
            logging::error("LOCAL", "写回日志没有处理完", serde_json::json!({ "error": format!("{:?}", failed.unwrap_err()) }));
            (format!("combo {n}"), vec!["still open".to_string()], evidence(Duration::from_secs(n), &dir, &[&dir]))
        })
        .collect();
    let said = report(&wrong);
    for words in [
        "700 times, first:",
        "700 times refused: open the folder to sync it: ",
        "raw_os_error Some(5)",
        "logged: \"写回日志没有处理完\" Os { code: 5, kind: ",
        "combo 2\n",
        "0.0ns to 699.0s after",
    ] {
        assert!(said.contains(words), "{words} is not in\n{said}");
    }
    assert!(!said.contains("combo 3\n") && said.len() < 8000, "{} bytes:\n{said}", said.len());
}
