//! What one look at the recovery list asks Git, and that asking less often left nothing out: the check is
//! run beside the one it replaced (`git_run_before.rs`) over the same repositories, in good and bad states.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::git_run::Answers;
use super::local_publish_tests::{RUN, three};
use super::local_run_tests;
use super::recovery::{Inspection, inspect, inspect_with};
use super::recovery_matrix_tests::{Fixture, Point, git};
use crate::server::Shared;
use crate::worktree::{Worktrees, started};

type Questions = BTreeSet<(PathBuf, String)>;

const STANDING: &str = "rev-parse --path-format=absolute --git-common-dir HEAD --symbolic-full-name HEAD";
const COMMON_DIR: &str = "rev-parse --path-format=absolute --git-common-dir";
const LIST: &str = "worktree list --porcelain -z";
const STATUS: &str =
    "--no-optional-locks status --porcelain=v1 -z --branch --no-ahead-behind --untracked-files=all --ignore-submodules=none";
const COMMIT: &str = "rev-parse --verify --end-of-options ";

fn is_self_contains(q: &str) -> bool {
    let Some(rest) = q.strip_prefix("rev-list --count --max-count=1 ") else { return false };
    let Some(rest) = rest.strip_suffix(" --") else { return false };
    let Some((a, b)) = rest.split_once(" ^") else { return false };
    a == b && (a.len() == 40 || a.len() == 64) && a.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// What the commands asked, one entry per fact, however many facts one command answered.
fn questions(started: &started::Started) -> Questions {
    let mut out = Questions::new();
    for (cwd, args) in started {
        let command = args.join(" ");
        if args[0] == "rev-parse" && args[1].ends_with("^{commit}") {
            out.extend(args[1..].iter().map(|spec| (cwd.clone(), format!("{COMMIT}{spec}"))));
        } else {
            out.insert((cwd.clone(), command));
        }
    }
    out
}

async fn seen(inspection: Inspection) -> (Value, Option<Value>) {
    let candidate = match inspection.integration {
        Some(i) => Some(json!({"workspace": i.workspace, "repository": i.repository, "branch": i.original_branch, "head": i.original_head,
            "candidate": i.candidate_branch, "path": i.execution_path, "sha": i.source_ref().await})),
        None => None,
    };
    (inspection.preview, candidate)
}

/// The preview, after the check before and the check now said the same about `run`.
async fn same(state: &Shared, run: &Value, active: bool, label: &str) -> Value {
    let (before, asked_before) = started::during(inspect_with(state, run, &[], active, &Answers::as_before())).await;
    let (now, asked) = started::during(inspect(state, run, &[], active)).await;
    let before = seen(before.map_err(|e| e.message).unwrap()).await;
    let now = seen(now.map_err(|e| e.message).unwrap()).await;
    assert_eq!(now, before, "{label}");
    let asked_now = questions(&asked);
    let asked_before_q = questions(&asked_before);
    let redundant =
        |(cwd, q): &(PathBuf, String)| is_self_contains(q) || (q == COMMON_DIR && asked_now.contains(&(cwd.clone(), STANDING.to_string())));
    assert!(!asked_now.iter().any(redundant), "{label}: redundant question asked again: {asked_now:#?}");
    let left_out: Vec<_> = asked_before_q.difference(&asked_now).cloned().collect();
    // Of several commits the check before asked for the good ones first; one name that is no SHA refuses them all.
    let refused = now.0["reason"].as_str().unwrap().contains("提交记录对不上");
    assert!(
        left_out.iter().all(|item @ (_, q)| redundant(item) || (refused && q.starts_with(COMMIT))),
        "{label}: not asked any more: {left_out:#?}"
    );
    now.0
}

fn reason(preview: &Value) -> &str {
    preview["reason"].as_str().unwrap()
}

/// An interrupted run as in the browser scenario RELAY: `api` is delivered, the member on `docs` gave up
/// and left a draft in its own work tree.
struct Relay {
    f: Fixture,
    state: Shared,
    run: Value,
    candidate: PathBuf,
    attempt: PathBuf,
}

impl Relay {
    async fn new() -> Relay {
        let mut f = Fixture::setup(Point::StagedFirstItem, true).await;
        let state = f.restart().await;
        let mut run = f.snapshot().await;
        assert_eq!(run["phase"], "INTERRUPTED");
        let (sha, thread) = (run["candidateSha"].clone(), run["taskThreads"]["docs"].as_str().unwrap().to_string());
        let trees = Worktrees::new(&f.data_dir);
        let work = trees.prepare(&state.db, &f.workspace, &f.session_id, &thread, sha.as_str()).await.unwrap();
        let attempt = work.execution_path.clone();
        std::fs::write(attempt.join("docs.txt"), "DRAFT\n").unwrap();
        std::fs::write(attempt.join("api.txt"), "changed\n").unwrap();
        run["attempts"].as_array_mut().unwrap().push(json!({"id": "second", "taskId": "docs", "threadId": thread, "agentId": "codex",
            "input": sha, "dependencies": {"api": sha}, "path": attempt.to_string_lossy(), "branch": work.branch_name,
            "startedAt": 3, "exitedAt": 4, "exitCode": 17, "receipt": "FAILED"}));
        let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
        Relay { f, state, run, candidate, attempt }
    }

    async fn same(&self, label: &str) -> Value {
        same(&self.state, &self.run, false, label).await
    }

    /// What is shown while `run` differs from the record in these places.
    async fn with(&self, label: &str, active: bool, edits: &[(&str, Value)]) -> Value {
        let mut run = self.run.clone();
        for (at, value) in edits {
            let (parent, key) = at.rsplit_once('/').unwrap();
            run.pointer_mut(parent).unwrap()[key] = value.clone();
        }
        same(&self.state, &run, active, label).await
    }

    async fn end(mut self) {
        self.f.shutdown_current().await;
        let _ = std::fs::remove_dir_all(self.candidate.parent().unwrap());
    }
}

fn assert_offers_resume(preview: &Value) {
    assert_eq!(preview["actions"][1], "resume", "{preview}");
    let rows: Vec<&Value> = preview["tasks"].as_array().unwrap().iter().map(|t| &t["status"]).collect();
    assert_eq!(rows, ["reuse", "retry"], "{preview}");
    assert_eq!(preview["tasks"][1]["files"], json!(["api.txt", "docs.txt"]));
}

/// Taking a question away is not a way to make this list shorter: each one is a check of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_look_at_an_interrupted_run_asks_each_question_once_and_leaves_none_out() {
    let r = Relay::new().await;
    assert_offers_resume(&r.same("as it was left").await);
    // What Git says at every command by the settings of this computer is not what is counted here.
    let counted = |asked: started::Started| -> started::Started {
        asked.into_iter().filter(|(_, args)| args[..2] != ["rev-parse", "--git-dir"]).collect()
    };
    let ask = async || {
        let (shown, asked) = started::during(inspect(&r.state, &r.run, &[], false)).await;
        (shown, counted(asked))
    };
    let (_, asked) = ask().await;
    let (_, asked_before) = started::during(inspect_with(&r.state, &r.run, &[], false, &Answers::as_before())).await;
    let asked_before = counted(asked_before);
    println!("git commands: {} before, {} now\n{asked:#?}", asked_before.len(), asked.len());
    assert_eq!(asked_before.len(), 42);
    assert!(asked.len() <= 21, "{} commands: {asked:#?}", asked.len());

    let (ws, candidate, attempt) = (&r.f.workspace, &r.candidate, &r.attempt);
    let (base, sha) = (r.f.baseline.as_str(), r.run["candidateSha"].as_str().unwrap());
    let ancestor = |a: &str, b: &str| format!("rev-list --count --max-count=1 {a} ^{b} --");
    let diff = "diff --no-ext-diff --no-textconv --name-only -z --no-renames --ignore-submodules=none";
    let mut expected = Questions::new();
    for (folder, more) in [
        (ws, vec![LIST.to_string(), STATUS.into()]),
        (
            candidate,
            vec![
                STATUS.into(),
                format!("{COMMIT}{base}^{{commit}}"),
                format!("{COMMIT}{sha}^{{commit}}"),
                ancestor(base, sha),
                format!("{diff} {base} {sha} --"),
                format!("log --format= --name-only -z --no-renames --diff-merges=first-parent {base}..{sha} --"),
            ],
        ),
        (
            attempt,
            vec![
                format!("{COMMIT}{base}^{{commit}}"),
                format!("{COMMIT}{sha}^{{commit}}"),
                ancestor(base, sha),
                format!("--no-optional-locks {diff} --cached {sha} --"),
                format!("--no-optional-locks {diff} --"),
                "ls-files --others --exclude-standard -z --".into(),
                format!("--no-optional-locks diff --no-ext-diff --no-textconv --no-color {sha} --"),
            ],
        ),
    ] {
        expected.extend([STANDING.to_string()].into_iter().chain(more).map(|q| (folder.clone(), q)));
    }
    assert_eq!(questions(&asked), expected);
    let mut expected_before = expected.clone();
    expected_before.extend([
        (ws.clone(), COMMON_DIR.into()),
        (candidate.clone(), ancestor(base, base)),
        (candidate.clone(), ancestor(sha, sha)),
        (attempt.clone(), ancestor(sha, sha)),
    ]);
    assert_eq!(questions(&asked_before), expected_before);

    // The next look asks all of it again, and sees what changed since.
    let (_, again) = ask().await;
    assert_eq!(again, asked);
    std::fs::write(ws.join("draft.txt"), "x").unwrap();
    let (changed, _) = ask().await;
    assert!(reason(&changed.map_err(|e| e.message).unwrap().preview).contains("没提交的改动"));
    r.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_original_repository_is_reported_as_before() {
    let r = Relay::new().await;
    let ws = r.f.workspace.clone();
    let dot_git = ws.join(".git");
    let mismatch = "和恢复记录对不上";

    // Names that could be taken for HEAD change nothing.
    git(&ws, &["update-ref", "refs/tags/HEAD", &r.f.baseline]);
    assert_offers_resume(&r.same("a tag called HEAD").await);
    git(&ws, &["update-ref", "-d", "refs/tags/HEAD"]);

    std::fs::write(ws.join("HEAD"), "x").unwrap();
    assert!(reason(&r.same("an untracked file called HEAD").await).contains("没提交的改动"));
    std::fs::remove_file(ws.join("HEAD")).unwrap();
    std::fs::write(ws.join("check.cjs"), "changed").unwrap();
    assert!(reason(&r.same("a changed file").await).contains("没提交的改动"));
    git(&ws, &["add", "."]);
    assert!(reason(&r.same("a staged file").await).contains("没提交的改动"));
    git(&ws, &["reset", "-q", "--hard"]);

    git(&ws, &["checkout", "-q", "--detach"]);
    assert!(reason(&r.same("a detached HEAD").await).contains("项目没有停在分支上"));
    git(&ws, &["switch", "-q", "-c", "other"]);
    assert!(reason(&r.same("another branch").await).contains(mismatch));
    git(&ws, &["switch", "-q", "--orphan", "empty"]);
    assert!(reason(&r.same("a branch without a commit").await).contains("这个项目里有历史"));
    git(&ws, &["switch", "-q", "main"]);
    git(&ws, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    assert!(reason(&r.same("the branch moved on").await).contains("原目标已前进"));
    git(&ws, &["reset", "-q", "--hard", &r.f.baseline]);

    let head = std::fs::read(dot_git.join("HEAD")).unwrap();
    std::fs::write(dot_git.join("HEAD"), "nonsense\n").unwrap();
    assert!(reason(&r.same("a broken HEAD").await).contains("现场需核对"));
    std::fs::write(dot_git.join("HEAD"), format!("{}\n", "1".repeat(40))).unwrap();
    assert!(reason(&r.same("HEAD on a missing commit").await).contains("现场需核对"));
    std::fs::write(dot_git.join("HEAD"), head).unwrap();

    let away = ws.join("away");
    std::fs::rename(&dot_git, &away).unwrap();
    assert!(reason(&r.same("no repository").await).contains("不是 git 项目"));
    std::fs::rename(&away, &dot_git).unwrap();
    for (label, at) in [("a missing folder", ws.join("gone")), ("the candidate as the original", r.candidate.clone())] {
        assert!(reason(&r.with(label, false, &[("/workspace", json!(at))]).await).contains("现场需核对"));
    }
    assert!(reason(&r.with("another repository", false, &[("/repository", json!(ws))]).await).contains(mismatch));
    assert!(reason(&r.with("another recorded branch", false, &[("/originalBranch", json!("main"))]).await).contains(mismatch));
    assert_offers_resume(&r.same("all undone").await);
    r.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_candidate_or_attempt_is_reported_as_before() {
    let r = Relay::new().await;
    let sha = r.run["candidateSha"].as_str().unwrap();
    let mismatch = "和恢复记录对不上";
    let (candidate_branch, attempt_branch) = (r.run["candidateBranch"].as_str().unwrap(), r.run["attempts"][1]["branch"].as_str().unwrap());

    std::fs::write(r.candidate.join("draft.txt"), "x").unwrap();
    assert!(reason(&r.same("a draft in the candidate").await).contains("上次收进成果以后又变过了"));
    std::fs::remove_file(r.candidate.join("draft.txt")).unwrap();
    git(&r.candidate, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    assert!(reason(&r.same("the candidate moved on").await).contains("上次收进成果以后又变过了"));
    git(&r.candidate, &["reset", "-q", "--hard", sha]);

    // The member's work tree: with drafts all along, then with a commit, elsewhere, detached.
    git(&r.attempt, &["add", "api.txt"]);
    git(&r.attempt, &["commit", "-q", "-m", "by the member"]);
    assert_offers_resume(&r.same("a commit in the attempt").await);
    git(&r.attempt, &["reset", "-q", "--soft", &r.f.baseline]);
    assert!(reason(&r.same("an attempt behind its input").await).contains("提交历史对不上"));
    git(&r.attempt, &["reset", "-q", "--soft", sha]);
    git(&r.attempt, &["switch", "-q", "-c", "elsewhere"]);
    assert!(reason(&r.same("another branch in the attempt").await).contains(mismatch));
    git(&r.attempt, &["checkout", "-q", "--detach"]);
    assert!(reason(&r.same("a detached attempt").await).contains("项目没有停在分支上"));
    git(&r.attempt, &["switch", "-q", attempt_branch]);
    let not_exited = ("/attempts/1/exitedAt", Value::Null);
    let shown = r.with("nobody knows whether the member ended", false, std::slice::from_ref(&not_exited)).await;
    assert_eq!((&shown["tasks"][1]["status"], &shown["tasks"][1]["files"]), (&json!("blocked"), &json!(["api.txt", "docs.txt"])));
    for (label, at) in [("the original as the attempt", &r.f.workspace), ("the candidate as the attempt", &r.candidate)] {
        assert!(reason(&r.with(label, false, &[("/attempts/1/path", json!(at))]).await).contains("现场需核对"));
    }

    // Same repository, branch and commit, but not where the repository registered it.
    let moved = r.attempt.with_file_name("moved-by-hand");
    std::fs::rename(&r.attempt, &moved).unwrap();
    assert!(reason(&r.with("an attempt moved by hand", false, &[("/attempts/1/path", json!(moved))]).await).contains(mismatch));
    std::fs::rename(&moved, &r.attempt).unwrap();

    std::fs::remove_dir_all(&r.attempt).unwrap();
    assert!(reason(&r.same("a deleted attempt").await).contains("现场需核对"));
    let shown = r.with("a deleted attempt nobody saw end", false, &[not_exited]).await;
    assert!(shown["tasks"][1]["reason"].as_str().unwrap().contains("旧工作树不可核对"), "{shown}");

    git(&r.candidate, &["checkout", "-q", "--detach"]);
    assert!(reason(&r.same("a detached candidate").await).contains("项目没有停在分支上"));
    git(&r.candidate, &["switch", "-q", candidate_branch]);
    git(&r.f.workspace, &["worktree", "remove", "--force", &r.candidate.to_string_lossy()]);
    assert!(reason(&r.same("a removed candidate").await).contains("现场需核对"));
    std::fs::create_dir_all(&r.candidate).unwrap();
    assert!(reason(&r.same("an empty folder for the candidate").await).contains("不是 git 项目"));
    r.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_record_is_reported_as_before() {
    let r = Relay::new().await;
    let (ws, sha) = (&r.f.workspace, r.run["candidateSha"].as_str().unwrap());
    git(ws, &["tag", "-a", "-m", "t", "mark", sha]);
    let (tag, tree) = (git(ws, &["rev-parse", "mark"]), git(ws, &["rev-parse", &format!("{sha}^{{tree}}")]));
    let loose = git(ws, &["commit-tree", "-m", "on no branch", &tree]);
    let missing = "1".repeat(40);
    let (short, broken) = (&sha[..12], format!("{sha}\n"));
    let exact = "提交记录对不上";
    let member = "/attempts/1/input";
    let delivery = "/attempts/0/before";
    for (at, wrong) in [
        (delivery, missing.as_str()),
        (delivery, &tag),
        (delivery, &tree),
        (delivery, short),
        (delivery, &broken),
        (delivery, "HEAD"),
        (delivery, "--all"),
        (member, &missing),
        (member, &tag),
        (member, "--all"),
    ] {
        let shown = r.with(&format!("{at} {wrong}"), false, &[(at, json!(wrong))]).await;
        // One the record names and Git does not find was there: that is not told as "there is none".
        let told = if wrong == missing { "以前在这个项目里，现在 git 找不到了" } else { exact };
        assert!(reason(&shown).contains(told), "{at} {wrong}: {shown}");
    }
    for (at, wrong) in [("/attempts/0/input", &tag), ("/attempts/0/after", &missing), ("/attempts/0/before", &loose)] {
        assert!(reason(&r.with(at, false, &[(at, json!(wrong))]).await).contains("现场需核对"));
    }
    let unreachable = r.with("a commit on no branch", false, &[("/attempts/1/input", json!(loose))]).await;
    assert!(reason(&unreachable).contains("提交历史对不上"), "{unreachable}");
    for (at, wrong) in [("/originalSha", &missing), ("/candidateSha", &missing), ("/candidateSha", &r.f.baseline)] {
        r.with(at, false, &[(at, json!(wrong))]).await;
    }

    // Phases that check less, or other things.
    r.with("still running", true, &[("/phase", json!("RUNNING"))]).await;
    r.with("an old task to redo", false, &[("/attempts/0/invalidated", json!(true))]).await;
    r.with("a delivery on another dependency", false, &[("/attempts/0/after", json!(r.f.baseline))]).await;
    r.with("a claimed creation", false, &[("/creatingCandidate", json!(true))]).await;
    r.with("no candidate", false, &[("/candidatePath", json!(""))]).await;
    r.with("said to be merged", false, &[("/phase", json!("PUBLISHED"))]).await;
    r.with("reviewed", false, &[("/phase", json!("REVIEWED"))]).await;
    let mut prepare = r.run.clone();
    for (key, value) in [("phase", json!("BLOCKED")), ("settled", json!(true)), ("blockReason", json!("MISSING_DEPENDENCY"))] {
        prepare[key] = value;
    }
    prepare["preflight"] = json!({"eligible": true, "sha": sha, "lockHash": "h"});
    same(&r.state, &prepare, false, "a missing dependency").await;
    let mut landed = r.run.clone();
    for (key, value) in [("publishIntent", json!(sha)), ("interruptedPhase", json!("PUBLISHING"))] {
        landed[key] = value;
    }
    landed["review"] = json!({"sha": sha, "checks": ["test"], "passed": true, "reasons": ["ok"]});
    same(&r.state, &landed, false, "interrupted before the merge").await;
    git(ws, &["merge", "-q", "--ff-only", sha]);
    let shown = same(&r.state, &landed, false, "interrupted after the merge").await;
    assert!(reason(&shown).contains("只需补记"), "{shown}");
    r.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_a_local_folder_is_reported_as_before() {
    let f = local_run_tests::Fixture::new("rc2a-local").await;
    let run = f.delivered(three).await;
    let copy = Path::new(run["workspace"].as_str().unwrap()).to_path_buf();
    let check = async |label: &str, run: &Value| same(&f.state, run, false, label).await;
    assert!(check("passed", &run).await["actions"].as_array().unwrap().contains(&json!("publish")));
    let mut told = run.clone();
    for state in ["conflict", "busy", "failed"] {
        told["writeBack"] = json!({"state": state, "message": "没有写回", "canOverwrite": true});
        assert_eq!(reason(&check(state, &told).await), "没有写回");
    }
    std::fs::write(f.user.join("说明.txt"), "又改了\n").unwrap();
    assert!(check("the user went on", &run).await["actions"].as_array().unwrap().contains(&json!("publish")));
    std::fs::write(copy.join("draft.txt"), "x").unwrap();
    assert!(reason(&check("a file in the copy", &run).await).contains("没提交的改动"));
    std::fs::remove_file(copy.join("draft.txt")).unwrap();
    git(&copy, &["-c", "user.name=t", "-c", "user.email=t@example.test", "commit", "-q", "--allow-empty", "-m", "moved"]);
    assert!(reason(&check("the copy moved on", &run).await).contains("原目标已前进"));
    git(&copy, &["reset", "-q", "--hard", run["originalSha"].as_str().unwrap()]);
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    std::fs::write(candidate.join("draft.txt"), "x").unwrap();
    assert!(reason(&check("a draft in the candidate", &run).await).contains("上次收进成果以后又变过了"));
    std::fs::remove_dir_all(candidate.parent().unwrap()).unwrap();
    assert!(reason(&check("no candidate", &run).await).contains("现场需核对"));
    let mut gone = run.clone();
    gone["workspace"] = json!(copy.join("gone"));
    assert!(reason(&check("no copy", &gone).await).contains("现场需核对"));
    assert_eq!(run["runId"], RUN);
    f.finished().await;
}

/// A project the user merges into has no "end" on the card of a run that was turned down: what is said names
/// the button that is there, by the name it has.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_that_cannot_be_ended_does_not_say_so() {
    let r = Relay::new().await;
    let mut run = r.run.clone();
    for (key, value) in [("phase", json!("BLOCKED")), ("settled", json!(true))] {
        run[key] = value;
    }
    run["review"] = json!({"sha": run["candidateSha"], "checks": ["test"], "passed": false, "reasons": ["没有通过"]});
    let run_id = run["runId"].as_str().unwrap();
    let file = super::late::file_named(&r.state.data_dir, run_id);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{\"kind\":\"run\",").unwrap();
    let card = inspect(&r.state, &run, &[], false).await.map_err(|e| e.message).unwrap().preview;
    assert_eq!(card["actions"], json!(["dismiss"]), "{card}");
    assert!(
        reason(&card).contains("补记读不了") && reason(&card).ends_with("可以点“不采纳建议”来收起这张卡片，这一轮保持原样。"),
        "{card}"
    );
    // Nothing is offered, and nothing said of a button, once that is done.
    run["dismissed"] = json!(true);
    let card = inspect(&r.state, &run, &[], false).await.map_err(|e| e.message).unwrap().preview;
    assert_eq!(card["actions"], json!([]), "{card}");
    assert!(reason(&card).ends_with("免得重做一遍。"), "{card}");
    let panel = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages/ui/src/components/RecoveryPanel.tsx");
    let panel = std::fs::read_to_string(panel).unwrap();
    assert!(panel.contains("end: '保留现场并结束'") && panel.contains("dismiss: '不采纳建议'"), "the buttons have other names now");
    std::fs::remove_file(&file).unwrap();
    r.end().await;
}
