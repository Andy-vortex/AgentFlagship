//! Members work beside each other in one repository, and the registrations of their work trees come and go. What one
//! member has done is not undelivered because the registration of another one cannot be read just now; what is wrong
//! with its own still stops it, and its work stays where it is.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::git_run::RunIntegration;
use super::git_silence_tests::git_project;
use super::local_run_tests::git;
use super::receipt::{Exit, ReceiptInput, ReceiptMeta, receipt_with};
use crate::util::{NoEntry, NoRight, TestDir, now_ms, test_dir};
use crate::worktree::{Context, Worktrees};

/// What is given back when it is dropped.
type Hold = Box<dyn std::any::Any>;

/// What can be the matter with a registration.
type Spoil = fn(&Path) -> Hold;
const STATES: [(&str, Spoil); 3] = [
    ("being removed", |file| {
        #[cfg(windows)]
        return Box::new(crate::util::BeingRemoved::new(file));
        #[cfg(unix)]
        return Box::new(NoRight::new(file));
    }),
    ("not to be read", |file| Box::new(NoRight::new(file))),
    ("half removed", |file| {
        std::fs::remove_file(file).unwrap();
        Box::new(())
    }),
];

struct Run {
    dir: TestDir,
    first: String,
    trees: Worktrees,
    candidate: RunIntegration,
    db: crate::db::Db,
    _data: TestDir,
}

impl Run {
    async fn new(label: &str) -> Run {
        let dir = git_project(label).await;
        let first = git(&dir, &["rev-parse", "HEAD"]).await;
        let data = test_dir(&format!("{label}-data"));
        let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
        let candidate = RunIntegration::open(&dir, "run_o").await.unwrap();
        Run { trees: Worktrees::new(&data), dir, first, candidate, db, _data: data }
    }

    /// A member that has written `<name>.txt`.
    async fn member(&self, name: &str) -> Context {
        let ctx = self.trees.prepare(&self.db, &self.dir, "s1", name, Some(&self.first)).await.unwrap();
        std::fs::write(ctx.execution_path.join(format!("{name}.txt")), "成员写的\n").unwrap();
        ctx
    }

    /// As when a member has come to its end: the receipt, and with one that passed, its work in the candidate.
    async fn deliver(&self, name: &str, ctx: &Context) -> (Value, Result<Vec<String>, String>) {
        let file = format!("{name}.txt");
        let input = ReceiptInput {
            thread: &json!({"id": name, "title": "写入", "attempt": 1, "maxAttempts": 3}),
            task: &json!({"role": "implement", "targetFiles": [file], "writeScope": [file]}),
            ctx: Some(ctx),
            exit: &Exit { code: Some(0), timed_out: false, started: true },
            log: "写好了",
            aborted: false,
            checkpoint: false,
            started_at: now_ms() - 500,
            agent: "claude",
            goal: "写入",
            prior: &[],
            assistant: "写好了",
        };
        let receipt = receipt_with(input, &self.trees, ReceiptMeta { timeout_s: 600, ..Default::default() }).await;
        let staged = match receipt["status"].as_str() {
            Some("PASSED") => self.candidate.stage(ctx, &self.first, Some(&[file]), None).await,
            _ => return (receipt, Err("no receipt".into())),
        };
        (receipt, staged.map(|s| s.files).map_err(|e| e.to_string()))
    }

    async fn end(self) {
        let _ = self.candidate.close(false).await;
        self.db.close();
    }
}

/// The registration of a work tree.
fn entry(ctx: &Context) -> PathBuf {
    let named = std::fs::read_to_string(ctx.execution_path.join(".git")).unwrap();
    named.trim().strip_prefix("gitdir: ").unwrap().into()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_work_of_a_member_counts_whatever_becomes_of_the_registration_of_another() {
    let run = Run::new("others").await;
    let mut cases = Vec::new();
    for part in ["gitdir", "HEAD", "commondir"] {
        cases.extend(STATES.map(|(state, spoil)| (part, state, spoil)));
    }
    cases.push(("", "not to be looked into", |folder| Box::new(NoEntry::new(folder))));
    for (n, (part, state, spoil)) in cases.into_iter().enumerate() {
        let (mine, theirs) = (format!("m{n}"), format!("o{n}"));
        let (member, other) = (run.member(&mine).await, run.member(&theirs).await);
        let held = spoil(&entry(&other).join(part));
        let (receipt, staged) = run.deliver(&mine, &member).await;
        assert_eq!(receipt["status"], "PASSED", "{part} of another {state}: {receipt}");
        assert_eq!(staged, Ok(vec![format!("{mine}.txt")]), "{part} of another {state}");
        let at = run.candidate.source_ref().await;
        assert_eq!(git(&run.dir, &["show", &format!("{at}:{mine}.txt")]).await, "成员写的", "{part} of another {state}");
        // Nothing was done to the other one meanwhile: when its registration can be read again, its work counts too.
        let left = entry(&other).exists();
        if !left {
            std::mem::forget(held);
            panic!("{part} of another {state}: its registration was taken away");
        }
        drop(held);
        if state.starts_with("not to be") {
            let (receipt, staged) = run.deliver(&theirs, &other).await;
            assert_eq!(staged, Ok(vec![format!("{theirs}.txt")]), "{part} {state}: {receipt}");
        }
        let _ = std::fs::remove_dir_all(entry(&other));
    }
    run.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_whose_own_registration_cannot_be_read_delivers_nothing_and_loses_nothing() {
    let run = Run::new("own").await;
    for (n, part) in ["gitdir", "HEAD", "commondir", ""].into_iter().enumerate() {
        let before = run.candidate.source_ref().await;
        let name = format!("m{n}");
        let member = run.member(&name).await;
        let held: Hold = match part {
            "" => Box::new(NoEntry::new(&entry(&member))),
            part => Box::new(NoRight::new(&entry(&member).join(part))),
        };
        let (receipt, staged) = run.deliver(&name, &member).await;
        // Not sent back either: the member would be paid for the same work again.
        assert!(staged.is_err() && receipt["status"] != "NEEDS_REWORK", "{part}: {staged:?} {receipt}");
        let kept = std::fs::read_to_string(member.execution_path.join(format!("{name}.txt")));
        assert_eq!(kept.unwrap(), "成员写的\n", "{part}");
        assert_eq!(run.candidate.source_ref().await, before, "{part}");
        drop(held);
        // It can be read again: the work is there and counts.
        let (receipt, staged) = run.deliver(&name, &member).await;
        assert_eq!((receipt["status"].as_str(), &staged), (Some("PASSED"), &Ok(vec![format!("{name}.txt")])), "{part}: {receipt}");
    }
    run.end().await;
}

/// What is said of the work of the member `name`, without the name.
fn told(name: &str, (receipt, staged): (Value, Result<Vec<String>, String>)) -> (String, Result<Vec<String>, String>) {
    let plain = |text: String| text.replace(name, "<name>");
    (plain(format!("{} {}", receipt["status"], receipt["summary"])), staged.map(|files| files.into_iter().map(plain).collect()))
}

// Its own registration is all that is looked at, so what a member put into the work tree of another one must not pass
// for its own work, nor for that of the other one. Whatever is the matter with the registration of the other one, the
// member is told the same as when nothing is, and the file stays where it was put.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_member_left_in_the_tree_of_another_is_never_delivered() {
    let run = Run::new("stray").await;
    let [removed, shut, _] = STATES;
    let cases: [(&str, (&str, Spoil)); 5] = [
        ("", ("sound", |_| Box::new(()))),
        ("gitdir", removed),
        ("HEAD", removed),
        ("commondir", shut),
        ("", ("not to be looked into", |folder| Box::new(NoEntry::new(folder)))),
    ];
    let mut sound = None;
    for (n, (part, (state, spoil))) in cases.into_iter().enumerate() {
        let scene = format!("{part} of another {state}");
        let [both, only, around, theirs] = ["b", "n", "a", "o"].map(|name| format!("{name}{n}"));
        let (with, without) = (run.member(&both).await, run.member(&only).await);
        let (outer, other) = (run.member(&around).await, run.member(&theirs).await);
        // One did its own work and left more there, one left all of it there, and one has another work tree in its own.
        let strays = [format!("{both}-more.txt"), format!("{only}.txt")].map(|name| other.execution_path.join(name));
        std::fs::write(&strays[0], "放错了\n").unwrap();
        std::fs::rename(without.execution_path.join(format!("{only}.txt")), &strays[1]).unwrap();
        let inner = Context { execution_path: outer.execution_path.join("inner"), ..outer.clone() };
        let place = inner.execution_path.to_string_lossy().into_owned();
        git(&run.dir, &["worktree", "add", "-q", "-b", &format!("inner{n}"), &place, &run.first]).await;
        let deep = inner.execution_path.join("deep.txt");
        std::fs::rename(outer.execution_path.join(format!("{around}.txt")), &deep).unwrap();

        let held = [&other, &inner].map(|ctx| spoil(&entry(ctx).join(part)));
        let with = told(&both, run.deliver(&both, &with).await);
        let before = run.candidate.source_ref().await;
        let without = told(&only, run.deliver(&only, &without).await);
        let (outer, _) = run.deliver(&around, &outer).await;
        // The folder of the other one, passed off as its own.
        let taken = Context { branch_name: Some(format!("agentoffice/{only}")), ..other.clone() };
        let taken = run.candidate.stage(&taken, &run.first, None, None).await.map(|s| s.files);
        assert_eq!(with.1, Ok(vec!["<name>.txt".into()]), "{scene}");
        assert!(without.0.contains("NEEDS_REWORK") && without.1.is_err(), "{scene}: {without:?}");
        assert_ne!(outer["status"], "PASSED", "{scene}: {outer}");
        assert!(taken.is_err(), "{scene}: {taken:?}");
        let first = sound.get_or_insert_with(|| (with.clone(), without.clone()));
        assert_eq!((&with, &without), (&first.0, &first.1), "{scene}");
        drop(held);
        // Nor does it get in with the work of the one it was left with.
        if !state.starts_with("being") {
            let (receipt, staged) = run.deliver(&theirs, &other).await;
            assert!(staged.is_err(), "{scene}: {receipt}");
        }
        assert_eq!(run.candidate.source_ref().await, before, "{scene}");
        for file in strays.iter().chain([&deep]) {
            assert!(file.exists(), "{scene}: {}", file.display());
        }
        for ctx in [&other, &inner] {
            let _ = std::fs::remove_dir_all(entry(ctx));
        }
    }
    run.end().await;
}
