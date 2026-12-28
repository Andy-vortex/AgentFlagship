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
use crate::worktree::{self, Context, Worktrees};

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
        let task = json!({"role": "implement", "targetFiles": [file], "writeScope": [file]});
        let receipt = self.receipt(name, ctx, &task).await;
        let staged = match receipt["status"].as_str() {
            Some("PASSED") => self.stage(ctx, Some(&[file])).await,
            _ => Err("no receipt".into()),
        };
        (receipt, staged)
    }

    async fn receipt(&self, name: &str, ctx: &Context, task: &Value) -> Value {
        let input = ReceiptInput {
            thread: &json!({"id": name, "title": "写入", "attempt": 1, "maxAttempts": 3}),
            task,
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
        receipt_with(input, &self.trees, ReceiptMeta { timeout_s: 600, ..Default::default() }).await
    }

    async fn stage(&self, ctx: &Context, scope: Option<&[String]>) -> Result<Vec<String>, String> {
        self.candidate.stage(ctx, &self.first, scope, None).await.map(|s| s.files).map_err(|e| e.to_string())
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

/// What is said of a work tree or repository inside of the member's. It may be of somebody else: nobody is told to touch it.
fn names(told: &str, inner: &str) -> bool {
    told.contains(&format!("还套着另一个工作树 / 仓库：{inner}；")) && told.contains("不要移动、改动或删除它")
}

// To Git a folder whose `.git` leads nowhere is a plain one, and all in it new files of the member: a whole tree of
// somebody else in its delivery, for one `HEAD` that could not be read at that moment.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_in_another_repository_inside_of_a_members_tree_is_its_work() {
    let run = Run::new("inside").await;
    let [removed, shut, gone] = STATES;
    let (one, deeper) = ("src/inner", "src/a/b/inner");
    let sound: (&str, Spoil) = ("sound", |_| Box::new(()));
    let lost: (&str, Spoil) = ("gone", |folder| {
        std::fs::remove_dir_all(folder).unwrap();
        Box::new(())
    });
    // As `git worktree remove` leaves it when it is stopped half way: that begins with the files.
    let begun: (&str, Spoil) = ("there, its `.git` gone", |entry| {
        std::fs::remove_file(std::fs::read_to_string(entry.join("gitdir")).unwrap().trim()).unwrap();
        Box::new(())
    });
    // Where it is, whether its `.git` is a folder, and what is the matter with it.
    let cases = [
        (one, false, "", begun),
        (deeper, false, "", begun),
        (one, false, "", sound),
        (one, false, "HEAD", removed),
        (one, false, "HEAD", shut),
        (one, false, "HEAD", gone),
        (one, false, "", lost),
        (deeper, false, "", sound),
        (deeper, false, "HEAD", gone),
        (one, true, "", sound),
        (one, true, "HEAD", gone),
        (deeper, true, "HEAD", shut),
    ];
    for (n, (place, folder, part, (state, spoil))) in cases.into_iter().enumerate() {
        let scene = format!("{place}, .git a folder: {folder}, its {part:?} {state}");
        let name = format!("m{n}");
        let member = run.member(&name).await;
        let (root, inner) = (&member.execution_path, member.execution_path.join(place));
        std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
        let own = format!("src/{name}.txt");
        std::fs::rename(root.join(format!("{name}.txt")), root.join(&own)).unwrap();
        let at = inner.to_string_lossy().into_owned();
        let kept = if folder {
            git(&run.dir, &["clone", "-q", "--no-hardlinks", ".", &at]).await;
            inner.join(".git")
        } else {
            git(&run.dir, &["worktree", "add", "-q", "-b", &format!("inner{n}"), &at, &run.first]).await;
            entry(&Context { execution_path: inner.clone(), ..member.clone() })
        };
        std::fs::create_dir(inner.join("x")).unwrap();
        std::fs::write(inner.join("x/deep.txt"), "别人的\n").unwrap();

        let before = run.candidate.source_ref().await;
        let held = spoil(&if part.is_empty() { kept.clone() } else { kept.join(part) });
        let folder_scope = ["src".to_string()];
        for scope in [Some(&folder_scope[..]), None] {
            let task = json!({"role": "implement", "targetFiles": [own], "writeScope": scope});
            let receipt = run.receipt(&name, &member, &task).await;
            let told = receipt["summary"].as_str().unwrap();
            assert!(receipt["status"] == "NEEDS_REWORK" && names(told, place), "{scene}, {scope:?}: {receipt}");
            // Without a receipt that says so it does not get in either.
            let staged = run.stage(&member, scope).await;
            assert!(staged.as_ref().is_err_and(|told| names(told, place)), "{scene}, {scope:?}: {staged:?}");
        }
        // Nobody reads back what a designer delivers.
        let receipt = run.receipt(&name, &member, &json!({"role": "design"})).await;
        assert!(receipt["status"] != "PASSED" && names(receipt["summary"].as_str().unwrap(), place), "{scene}: {receipt}");
        assert_eq!(run.candidate.source_ref().await, before, "{scene}");
        assert_eq!(git(root, &["rev-parse", "HEAD"]).await, run.first, "{scene}: nothing was committed");
        assert_eq!(git(root, &["ls-files", place]).await, "", "{scene}: nothing was named to Git");
        assert_eq!(std::fs::read_to_string(inner.join("x/deep.txt")).unwrap(), "别人的\n", "{scene}");
        drop(held);

        // Taken away, it leaves nothing behind, and the member's own work counts.
        std::fs::remove_dir_all(&inner).unwrap();
        let task = json!({"role": "implement", "targetFiles": [own], "writeScope": ["src"]});
        let receipt = run.receipt(&name, &member, &task).await;
        assert_eq!(receipt["status"], "PASSED", "{scene}: {receipt}");
        assert_eq!(run.stage(&member, Some(&folder_scope)).await, Ok(vec![own]), "{scene}");
    }
    run.end().await;
}

// With its `.git` gone only the registration tells that a folder is another work tree. One that cannot be read may be
// that of a folder of its name, and of no other: a member works beside others whose registrations come and go.
#[tokio::test(flavor = "multi_thread")]
async fn a_registration_that_cannot_be_read_speaks_against_a_folder_of_its_name_only() {
    let run = Run::new("inside-unread").await;
    for (n, (state, spoil)) in STATES.into_iter().enumerate() {
        let (mine, theirs) = (format!("m{n}"), format!("o{n}"));
        let (member, other) = (run.member(&mine).await, run.member(&theirs).await);
        let root = &member.execution_path;
        std::fs::create_dir(root.join("src")).unwrap();
        let own = format!("src/{mine}.txt");
        std::fs::rename(root.join(format!("{mine}.txt")), root.join(&own)).unwrap();
        let task = json!({"role": "implement", "targetFiles": [own], "writeScope": ["src"]});
        let scope = ["src".to_string()];

        // That of a member beside it, in the same state.
        let held = spoil(&entry(&other).join("gitdir"));
        let receipt = run.receipt(&mine, &member, &task).await;
        let staged = run.stage(&member, Some(&scope)).await;
        drop(held);
        assert_eq!((receipt["status"].as_str(), staged), (Some("PASSED"), Ok(vec![own.clone()])), "{state}: {receipt}");
        std::fs::remove_dir_all(entry(&other)).unwrap();

        // That of a work tree inside of its own.
        let inner = Context { execution_path: root.join("src/inner"), ..member.clone() };
        git(&run.dir, &["worktree", "add", "-q", "-b", &format!("inner{n}"), &inner.execution_path.to_string_lossy(), &run.first]).await;
        let kept = entry(&inner);
        std::fs::remove_file(inner.execution_path.join(".git")).unwrap();
        let held = spoil(&kept.join("gitdir"));
        let receipt = run.receipt(&mine, &member, &task).await;
        let staged = run.stage(&member, Some(&scope)).await;
        drop(held);
        let unsure = |told: &str| told.contains("看不出 src/inner 是不是另一个工作树 / 仓库（") && !told.contains("..");
        assert!(receipt["status"] != "PASSED" && unsure(receipt["summary"].as_str().unwrap()), "{state}: {receipt}");
        assert!(staged.as_ref().is_err_and(|told| unsure(told)), "{state}: {staged:?}");
        std::fs::remove_dir_all(&inner.execution_path).unwrap();
        std::fs::remove_dir_all(&kept).unwrap();
    }
    run.end().await;
}

// It may have put them into a commit of its own, where neither "new" nor "changed" names them any more.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_member_committed_out_of_another_tree_is_not_taken_either() {
    let run = Run::new("inside-commit").await;
    let member = run.member("m").await;
    let inner = member.execution_path.join("src/inner");
    std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
    git(&run.dir, &["worktree", "add", "-q", "-b", "inner", &inner.to_string_lossy(), &run.first]).await;
    std::fs::remove_file(entry(&Context { execution_path: inner.clone(), ..member.clone() }).join("HEAD")).unwrap();
    git(&member.execution_path, &["add", "--all"]).await;
    let staged = run.stage(&member, None).await;
    assert!(staged.as_ref().is_err_and(|told| names(told, "src/inner")), "only put into the index: {staged:?}");
    assert_eq!(git(&member.execution_path, &["rev-parse", "HEAD"]).await, run.first, "nothing was committed for it");
    git(&member.execution_path, &["commit", "-q", "-m", "all of it"]).await;
    let listed = git(&member.execution_path, &["ls-files", "src/inner/"]).await;
    assert!(!listed.is_empty(), "the scene: Git took the files of the other tree");
    let staged = run.stage(&member, None).await;
    assert!(staged.as_ref().is_err_and(|told| names(told, "src/inner")), "{staged:?}");
    assert_eq!(run.candidate.source_ref().await, run.first);
    run.end().await;
}

// A submodule belongs to the project: Git names its folder alone, and that it was moved on is the member's work.
#[tokio::test(flavor = "multi_thread")]
async fn a_submodule_the_member_moved_on_is_still_its_work() {
    let mut run = Run::new("inside-sub").await;
    let sub = git_project("inside-sub-module").await;
    let local = ["-c", "protocol.file.allow=always", "submodule"];
    git(&run.dir, &[&local[..], &["add", "-q", &sub.to_string_lossy(), "sm"]].concat()).await;
    git(&run.dir, &["commit", "-q", "-m", "a submodule"]).await;
    run.first = git(&run.dir, &["rev-parse", "HEAD"]).await;
    run.candidate.close(false).await.unwrap();
    run.candidate = RunIntegration::open(&run.dir, "run_s").await.unwrap();
    let member = run.member("m").await;
    git(&member.execution_path, &[&local[..], &["update", "-q", "--init"]].concat()).await;
    let sm = member.execution_path.join("sm");
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    git(&sm, &[&who[..], &["commit", "-q", "--allow-empty", "-m", "on"]].concat()).await;
    assert_eq!(run.stage(&member, None).await, Ok(vec!["m.txt".into(), "sm".into()]));
    run.end().await;
}

// While one registration cannot be read Git lists none, and what the disk says of the member's own is all there is.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_list_only_a_tree_that_is_registered_where_it_stands_counts() {
    let run = Run::new("unlisted").await;
    let other = run.member("o").await;
    // One that is gone does not stop Git from making its list, one that cannot be read does.
    let unlisted = || NoRight::new(&entry(&other).join("commondir"));
    type Change = fn(&Context, &Context);
    let changes: [(&str, Change); 3] = [
        ("its registration is of another folder", |member, other| {
            std::fs::write(entry(member).join("gitdir"), other.execution_path.join(".git").to_string_lossy().as_bytes()).unwrap();
        }),
        ("its .git is that of another one", |member, third| {
            std::fs::copy(third.execution_path.join(".git"), member.execution_path.join(".git")).unwrap();
        }),
        ("its registration is gone", |member, _| std::fs::remove_dir_all(entry(member)).unwrap()),
    ];
    for (n, (scene, change)) in changes.into_iter().enumerate() {
        let (mine, theirs) = (format!("m{n}"), format!("t{n}"));
        let (member, third) = (run.member(&mine).await, run.member(&theirs).await);
        change(&member, &third);
        let held = unlisted();
        let mut taken = vec![run.stage(&member, None).await];
        // Also when it is given out for the one whose `.git` it has.
        taken.push(run.stage(&Context { branch_name: third.branch_name.clone(), ..member.clone() }, None).await);
        let (receipt, staged) = run.deliver(&mine, &member).await;
        drop(held);
        assert!(taken.iter().all(Result::is_err), "{scene}: {taken:?}");
        assert!(staged.is_err(), "{scene}: {receipt}");
        assert_eq!(run.candidate.source_ref().await, run.first, "{scene}");
        assert_eq!(std::fs::read_to_string(member.execution_path.join(format!("{mine}.txt"))).unwrap(), "成员写的\n", "{scene}");
    }
    // The project itself stands where it always did, but on another branch.
    git(&run.dir, &["checkout", "-q", "-b", "another"]).await;
    let held = unlisted();
    assert!(!worktree::git(&run.dir, &["worktree", "list"]).await.ok, "the scene: Git has no list");
    let moved = run.candidate.assert_ready().await;
    drop(held);
    git(&run.dir, &["checkout", "-q", "main"]).await;
    let held = unlisted();
    let back = run.candidate.assert_ready().await;
    drop(held);
    assert!(moved.is_err(), "another branch at the same commit is not the one the run began on");
    assert!(back.is_ok(), "{back:?}");
    run.end().await;
}

// A work tree may be registered soundly where it stands, on the branch the member was given, and be of another repository.
#[tokio::test(flavor = "multi_thread")]
async fn a_work_tree_of_another_repository_is_refused_before_anything_is_committed_there() {
    let run = Run::new("foreign").await;
    let member = run.member("m").await;
    let beside = test_dir("foreign-clone");
    let copy = beside.join("copy").to_string_lossy().into_owned();
    git(&run.dir, &["clone", "-q", "--no-hardlinks", ".", &copy]).await;
    let place = beside.join("tree");
    let branch = member.branch_name.clone().unwrap();
    git(Path::new(&copy), &["worktree", "add", "-q", "-b", &branch, &place.to_string_lossy(), &run.first]).await;
    std::fs::write(place.join("m.txt"), "别人的\n").unwrap();
    let staged = run.stage(&Context { execution_path: place.clone(), ..member }, None).await;
    assert!(staged.as_ref().is_err_and(|told| told.contains("不属于这个项目")), "{staged:?}");
    assert_eq!(git(&place, &["rev-parse", "HEAD"]).await, run.first);
    assert_eq!(git(&place, &["status", "--porcelain"]).await, "?? m.txt");
    run.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_leaves_the_settings_of_the_users_repository_as_they_were() {
    let run = Run::new("settings").await;
    let file = run.dir.join(".git/config");
    // Written anew: the kernel's own git has set the scene, and may have left something in it.
    let before = "# mine\n[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tautocrlf = false\n\
                  [user]\n\tname = T\n\temail = t@example.invalid\n[commit]\n\tgpgsign = false\n";
    std::fs::write(&file, before).unwrap();
    let settings = || std::fs::read_to_string(&file).unwrap();
    let member = run.member("m").await;
    let (receipt, staged) = run.deliver("m", &member).await;
    assert_eq!(staged, Ok(vec!["m.txt".into()]), "{receipt}");
    assert_eq!(settings(), before, "after the work was taken");
    let at = run.candidate.source_ref().await;
    assert_eq!(run.candidate.publish(&at).await, (true, None));
    assert_eq!(settings(), before, "after it was merged");
    run.candidate.close(false).await.unwrap();
    assert_eq!(settings(), before, "after the run");
    run.end().await;
}

/// How the kernel makes room for the next try of a member.
enum Room {
    TakenAway,
    /// The whole folder is kept somewhere else.
    MovedAside,
}

const PKG: &str = "src/pkg";

/// The second try of a member, at the place of the first one, which had made a work tree of its own at `PKG`. Git still
/// has the registration of that; it is given back.
async fn second_try(run: &Run, name: &str, room: &Room) -> (Context, PathBuf) {
    let first = run.member(name).await;
    let inner = Context { execution_path: first.execution_path.join(PKG), ..first.clone() };
    std::fs::create_dir(first.execution_path.join("src")).unwrap();
    git(&run.dir, &["worktree", "add", "-q", "--detach", &inner.execution_path.to_string_lossy(), &run.first]).await;
    let old = entry(&inner);
    std::fs::write(inner.execution_path.join("unsaved.txt"), "没存过的\n").unwrap();
    match room {
        Room::TakenAway => run.trees.cleanup(&first).await,
        Room::MovedAside => {
            let aside = first.execution_path.with_file_name(format!("{name}-kept"));
            let [from, to] = [&first.execution_path, &aside].map(|p| p.to_string_lossy().into_owned());
            git(&run.dir, &["worktree", "move", &from, &to]).await;
            git(&run.dir, &["branch", "-m", &format!("agentoffice/{name}"), &format!("kept/{name}")]).await;
        }
    }
    assert!(!first.execution_path.exists() && old.join("gitdir").exists(), "the scene: the registration was left behind");
    let second = run.member(name).await;
    assert_eq!(second.execution_path, first.execution_path);
    std::fs::create_dir(second.execution_path.join("src")).unwrap();
    (second, old)
}

fn set_time(file: &Path, by: fn(std::time::SystemTime) -> std::time::SystemTime) {
    let open = std::fs::File::options().write(true).open(file).unwrap();
    open.set_modified(by(std::time::SystemTime::now())).unwrap();
}

const LIST: &str = "agentoffice-registered-before.json";
const DAY: std::time::Duration = std::time::Duration::from_secs(86_400);

/// The receipt and the taking in of a member that has written its own file and what is at `PKG`.
async fn both(run: &Run, name: &str, member: &Context) -> (Value, Result<Vec<String>, String>) {
    let scope = [format!("{name}.txt"), PKG.to_string()];
    let task = json!({"role": "implement", "targetFiles": [scope[0]], "writeScope": scope});
    (run.receipt(name, member, &task).await, run.stage(member, Some(&scope)).await)
}

// Git keeps the registration of a work tree whose folder was taken away with the first try of the member. The second one
// is given the same place, and what it puts into a folder of that name is its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_registration_from_before_the_members_tree_says_nothing_about_it() {
    let run = Run::new("older").await;
    type Then = fn(&Path);
    let cases: [(&str, Room, Then); 5] = [
        ("taken away", Room::TakenAway, |_| ()),
        ("moved aside", Room::MovedAside, |_| ()),
        ("its time set back", Room::TakenAway, |old| set_time(&old.join("gitdir"), |now| now - DAY)),
        ("its time set on", Room::TakenAway, |old| set_time(&old.join("gitdir"), |now| now + DAY)),
        ("locked by the user", Room::TakenAway, |old| std::fs::write(old.join("locked"), "mine").unwrap()),
    ];
    for (n, (scene, room, then)) in cases.into_iter().enumerate() {
        let name = format!("m{n}");
        let (member, old) = second_try(&run, &name, &room).await;
        let was = std::fs::read(old.join("gitdir")).unwrap();
        then(&old);
        std::fs::create_dir(member.execution_path.join(PKG)).unwrap();
        std::fs::write(member.execution_path.join(PKG).join(format!("{name}-new.txt")), "普通文件\n").unwrap();
        let (receipt, staged) = both(&run, &name, &member).await;
        assert_eq!(receipt["status"], "PASSED", "{scene}: {receipt}");
        assert_eq!(staged, Ok(vec![format!("{name}.txt"), format!("{PKG}/{name}-new.txt")]), "{scene}");
        assert_eq!(std::fs::read(old.join("gitdir")).unwrap(), was, "{scene}: the registration is not the kernel's");
        if matches!(room, Room::MovedAside) {
            let kept = member.execution_path.with_file_name(format!("{name}-kept")).join(PKG).join("unsaved.txt");
            assert_eq!(std::fs::read_to_string(kept).unwrap(), "没存过的\n", "{scene}");
        }
    }
    // Every work tree of a member has its list, also one that starts where the project is.
    let member = run.trees.prepare(&run.db, &run.dir, "s1", "plain", None).await.unwrap();
    assert!(entry(&member).join(LIST).is_file());
    run.end().await;
}

// The other way about: a work tree that really is in the member's own came there after it, whatever its registration is
// called and however old it looks. Its `.git` is gone here, so the registration is all that is left to tell.
#[tokio::test(flavor = "multi_thread")]
async fn a_registration_made_after_the_members_tree_counts_however_old_it_looks() {
    let run = Run::new("newer").await;
    // Whether the new registration is the old one again to the letter, and where the tree is.
    let cases = [
        ("over the old one", true, PKG),
        ("after the old one was locked", true, PKG),
        ("after the old one was removed by hand", true, PKG),
        ("after a prune", true, PKG),
        ("moved to there", false, "src/moved"),
        ("repaired there", false, "src/moved"),
        ("led to there by a link", false, "src/moved"),
        ("the member's own repaired", true, PKG),
        ("the first try's one brought back", false, "src/moved"),
    ];
    for (n, (scene, again, place)) in cases.into_iter().enumerate() {
        let name = format!("m{n}");
        let beside = run.dir.with_file_name(format!("{}-beside{n}", run.dir.file_name().unwrap().to_string_lossy()));
        let at = |path: &Path| path.to_string_lossy().into_owned();
        // Registered somewhere else while the member's tree is made.
        if scene.starts_with("repaired") || scene.starts_with("led") {
            git(&run.dir, &["worktree", "add", "-q", "--detach", &at(&beside), &run.first]).await;
        }
        let room = if scene.contains("brought back") { Room::MovedAside } else { Room::TakenAway };
        let (member, old) = second_try(&run, &name, &room).await;
        let was = std::fs::read(old.join("gitdir")).unwrap();
        let inner = member.execution_path.join(place);
        let add = |force: &'static [&'static str]| {
            let args = [&["worktree", "add", "-q", "--detach"], force].concat();
            let (dir, first, to) = (run.dir.to_path_buf(), run.first.clone(), at(&member.execution_path.join(PKG)));
            async move { git(&dir, &[&args[..], &[&to, &first]].concat()).await }
        };
        match scene {
            "over the old one" => {
                add(&["-f"]).await;
            }
            "after the old one was locked" => {
                std::fs::write(old.join("locked"), "mine").unwrap();
                add(&["-f", "-f"]).await;
            }
            "after the old one was removed by hand" => {
                std::fs::remove_dir_all(&old).unwrap();
                add(&[]).await;
            }
            "after a prune" => {
                git(&run.dir, &["worktree", "prune", "--expire", "now"]).await;
                assert!(!old.exists());
                add(&[]).await;
            }
            "moved to there" => {
                add(&["-f"]).await;
                git(&run.dir, &["worktree", "move", &at(&member.execution_path.join(PKG)), &at(&inner)]).await;
            }
            "repaired there" => {
                std::fs::rename(&beside, &inner).unwrap();
                git(&run.dir, &["worktree", "repair", &at(&inner)]).await;
            }
            "the first try's one brought back" => {
                std::fs::rename(member.execution_path.with_file_name(format!("{name}-kept")).join(PKG), &inner).unwrap();
                git(&run.dir, &["worktree", "repair", &at(&inner)]).await;
                assert_eq!(entry(&Context { execution_path: inner.clone(), ..member.clone() }).file_name(), old.file_name());
            }
            "led to there by a link" => {
                std::fs::rename(&beside, &inner).unwrap();
                crate::util::dir_link(&beside, &inner);
            }
            _ => {
                add(&["-f"]).await;
                git(&run.dir, &["worktree", "repair", &at(&member.execution_path)]).await;
            }
        }
        let new = entry(&Context { execution_path: inner.clone(), ..member.clone() });
        if again {
            assert_eq!((new.file_name(), std::fs::read(new.join("gitdir")).unwrap()), (old.file_name(), was), "{scene}");
        }
        std::fs::remove_file(inner.join(".git")).unwrap();
        std::fs::write(inner.join("theirs.txt"), "别人的\n").unwrap();
        for old_looking in [false, true] {
            if old_looking {
                set_time(&new.join("gitdir"), |now| now - 400 * DAY);
            }
            let scope = [format!("{name}.txt"), "src".to_string()];
            let task = json!({"role": "implement", "targetFiles": [scope[0]], "writeScope": scope});
            let receipt = run.receipt(&name, &member, &task).await;
            let staged = run.stage(&member, Some(&scope)).await;
            assert!(names(receipt["summary"].as_str().unwrap(), place), "{scene}, {old_looking}: {receipt}");
            assert!(receipt["status"] != "PASSED", "{scene}, {old_looking}: {receipt}");
            assert!(staged.as_ref().is_err_and(|told| names(told, place)), "{scene}, {old_looking}: {staged:?}");
        }
        assert_eq!(run.candidate.source_ref().await, run.first, "{scene}");
        // The next one begins with names that are free.
        for left in [&new, &old] {
            let _ = std::fs::remove_dir_all(left);
        }
        if scene.starts_with("led") {
            std::fs::remove_dir(&beside).or_else(|_| std::fs::remove_file(&beside)).unwrap();
        }
    }
    run.end().await;
}

// Of a tree that an earlier version made there is no list, and one that cannot be read is none. Then a registration is
// not known to be old: the folder is refused as before, and the member told what is the matter and what it can do.
#[tokio::test(flavor = "multi_thread")]
async fn without_the_list_an_old_registration_is_told_as_what_it_may_be() {
    let run = Run::new("no-list").await;
    type Spoiled = fn(&Path);
    let cases: [(&str, Spoiled, &str); 4] = [
        ("none", |list| std::fs::remove_file(list).unwrap(), "没有创建时的登记名单"),
        ("half of one", |list| std::fs::write(list, "[{\"name\":\"pkg\"").unwrap(), "读不出这个工作目录创建时的登记名单"),
        ("one that is no list", |list| std::fs::write(list, "{}").unwrap(), "读不出这个工作目录创建时的登记名单"),
        (
            "an entry that could not be told",
            |list| {
                let mut all: Value = serde_json::from_str(&std::fs::read_to_string(list).unwrap()).unwrap();
                all.as_array_mut().unwrap().iter_mut().for_each(|one| one["folder"] = Value::Null);
                std::fs::write(list, all.to_string()).unwrap();
            },
            "这条登记没能认清",
        ),
    ];
    for (n, (scene, spoil, why)) in cases.into_iter().enumerate() {
        let name = format!("m{n}");
        let (member, _) = second_try(&run, &name, &Room::TakenAway).await;
        spoil(&entry(&member).join(LIST));
        // Nothing to do with a folder of another name.
        std::fs::write(member.execution_path.join("src/own.txt"), "普通文件\n").unwrap();
        let scope = [format!("{name}.txt"), "src".to_string()];
        let task = json!({"role": "implement", "targetFiles": [scope[0]], "writeScope": scope});
        let receipt = run.receipt(&name, &member, &task).await;
        assert_eq!(receipt["status"], "PASSED", "{scene}: {receipt}");
        std::fs::create_dir(member.execution_path.join(PKG)).unwrap();
        std::fs::write(member.execution_path.join(PKG).join("new.txt"), "普通文件\n").unwrap();
        let receipt = run.receipt(&name, &member, &task).await;
        let staged = run.stage(&member, Some(&scope)).await.unwrap_err();
        assert_ne!(receipt["status"], "PASSED", "{scene}: {receipt}");
        for told in [receipt["summary"].as_str().unwrap(), &staged] {
            for part in [&format!("还有一条登记指着 {PKG}，"), "只是一个普通文件夹", why, "换一个文件夹名", "不要移动、改动或删除"]
            {
                assert!(told.contains(part), "{scene}: {part:?} in {told}");
            }
            assert!(!told.contains("还套着"), "{scene}: {told}");
        }
    }
    run.end().await;
}

// A known limit, decided on 2026-12-28 and written down in docs/kernel-contract/README.md ("Known limits" of what is
// another work tree), not a wish: the tree of the first try is moved away by hand, the kernel takes the folder of that
// try, the tree is moved back to its old place, and loses its `.git`. The disk then looks to the letter as when the member
// had made a plain folder there, so the files are taken as the member's. Whoever changes this, look at that decision
// first: the plain folder of the member must not be refused again for it.
#[tokio::test(flavor = "multi_thread")]
async fn known_limit_an_older_tree_put_back_by_hand_counts_as_the_members_once_its_git_is_gone() {
    let run = Run::new("put-back").await;
    for (n, repaired) in [false, true].into_iter().enumerate() {
        let name = format!("m{n}");
        let (first, was) = (run.member(&name).await, run.candidate.source_ref().await);
        let inner = first.execution_path.join(PKG);
        std::fs::create_dir(first.execution_path.join("src")).unwrap();
        git(&run.dir, &["worktree", "add", "-q", "-f", "--detach", &inner.to_string_lossy(), &run.first]).await;
        let old = entry(&Context { execution_path: inner.clone(), ..first.clone() });
        std::fs::write(inner.join(format!("{name}-older.txt")), "上一次的\n").unwrap();
        let aside = run.dir.with_file_name(format!("{}-aside{n}", run.dir.file_name().unwrap().to_string_lossy()));
        std::fs::rename(&inner, &aside).unwrap();
        run.trees.cleanup(&first).await;
        let member = run.member(&name).await;
        assert!(old.join("gitdir").exists() && member.execution_path == first.execution_path, "the scene");
        std::fs::create_dir(member.execution_path.join("src")).unwrap();
        std::fs::rename(&aside, &inner).unwrap();
        if repaired {
            git(&run.dir, &["worktree", "repair", &inner.to_string_lossy()]).await;
        }
        // As long as it has its `.git` it is another work tree.
        let (receipt, staged) = both(&run, &name, &member).await;
        assert_ne!(receipt["status"], "PASSED", "repaired: {repaired}, {receipt}");
        assert!(staged.as_ref().is_err_and(|told| names(told, PKG)), "repaired: {repaired}, {staged:?}");
        assert_eq!(run.candidate.source_ref().await, was, "repaired: {repaired}");
        std::fs::remove_file(inner.join(".git")).unwrap();
        let (receipt, staged) = both(&run, &name, &member).await;
        assert_eq!(receipt["status"], "PASSED", "repaired: {repaired}, {receipt}");
        let taken = staged.unwrap();
        assert!(taken.contains(&format!("{PKG}/{name}-older.txt")), "repaired: {repaired}, {taken:?}");
        std::fs::remove_dir_all(&old).unwrap();
    }
    run.end().await;
}
