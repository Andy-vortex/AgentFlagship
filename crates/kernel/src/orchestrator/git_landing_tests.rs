//! What is said of a merge into the user's project is what is there (GT1-R): cut off in the middle, carried
//! out and not confirmed, committed on top of, put back. The silence is pretended, the Git is real.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::git_run::{Answers, Base, GitError, Merge, RunIntegration, holds, verify_landing};
use super::git_silence_tests::{commit, git_project, on_git};
use super::local_publish_tests::RUN;
use super::local_run_tests::{Fixture, git};
use super::routing::POLICY_KEY;
use super::{delivery, recovery_ops, runs};
use crate::process::Spec;
use crate::process::pretend::{End, Pretend, in_dir, pretend};
use crate::util::{TestDir, test_dir};
use crate::worktree::answers::staged::{self, ENDS, asked_in, stage};
use crate::worktree::{Ended, NoAnswer, Worktrees};
use crate::world::{MoneyState, payroll};

/// A project on `main` and a verified candidate that changed `a.txt`, `b.slow` and `c.txt` and added `新.txt`.
struct Project {
    dir: TestDir,
    run: RunIntegration,
    first: String,
    sha: String,
    db: crate::db::Db,
    _data: TestDir,
}

const OURS: [&str; 4] = ["a.txt", "b.slow", "c.txt", "新.txt"];

pub(super) fn sync(dir: &Path, args: &[&str]) {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

impl Project {
    async fn new(label: &str) -> Project {
        let dir = git_project(label).await;
        let hang = dir.join(".git").join("hang").to_string_lossy().replace('\\', "/");
        // Checking out a *.slow file does not come to an end while `hang` is there; `reached` says it began.
        let smudge = format!("if test -f '{hang}'; then : > '{hang}.reached'; while test -f '{hang}'; do sleep 1; done; fi; cat");
        git(&dir, &["config", "filter.hang.smudge", &smudge]).await;
        git(&dir, &["config", "filter.hang.clean", "cat"]).await;
        std::fs::write(dir.join(".gitattributes"), "*.slow filter=hang\n").unwrap();
        std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
        for file in ["a.txt", "b.slow", "z.txt"] {
            std::fs::write(dir.join(file), "old\n").unwrap();
        }
        let first = commit(&dir, "c.txt", "old\n").await;
        let data = test_dir(&format!("{label}-data"));
        let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
        let run = RunIntegration::open(&dir, "run_m").await.unwrap();
        let child = Worktrees::new(&data).prepare(&db, &dir, "s1", "t1", Some(&first)).await.unwrap();
        for file in OURS {
            std::fs::write(child.execution_path.join(file), "new\n").unwrap();
        }
        let sha = run.stage(&child, &first, None, None).await.unwrap().sha;
        Project { dir, run, first, sha, db, _data: data }
    }

    fn base(&self) -> Base {
        Base {
            workspace: self.run.workspace.to_string_lossy().into_owned(),
            repository: self.run.repository.clone(),
            original_branch: self.run.original_branch.clone(),
            original_sha: self.first.clone(),
        }
    }

    async fn git(&self, args: &[&str]) -> String {
        git(&self.dir, args).await
    }

    async fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"]).await
    }

    fn read(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(file)).ok()
    }

    /// Fast-forwarded by the user, or by a merge that was carried out.
    async fn land(&self) {
        self.git(&["merge", "-q", "--ff-only", &self.sha]).await;
    }

    async fn check(&self) -> Result<String, String> {
        verify_landing(&self.base(), &self.sha).await.map(|held| held.told()).map_err(|e| e.to_string())
    }

    /// The delivery check, the judgement itself and a merge all have to say the same.
    async fn judged(&self, label: &str) -> &'static str {
        let before = (self.head().await, self.git(&["status", "--porcelain"]).await);
        let check = self.check().await;
        let is_in = self.run.target_is_at(&self.sha).await;
        let merge = self.run.merge(&self.sha).await;
        let found = match (&check, is_in, &merge) {
            (Ok(_), Some(true), Merge::Merged { cut: None, .. }) => "in",
            (Err(_), Some(false), Merge::Refused { looked: false, .. }) => "not in",
            (Err(_), None, Merge::Unknown { begun: false, .. }) => "unknown",
            other => panic!("{label}: three judgements: {other:?}"),
        };
        assert_eq!((self.head().await, self.git(&["status", "--porcelain"]).await), before, "{label}: something was changed");
        // A merge that was not begun tells nothing about what an earlier one left behind.
        assert_eq!(merge.leaves(), (found == "in").then_some(false), "{label}");
        found
    }

    async fn end(self) {
        let _ = self.run.close(false).await;
        self.db.close();
    }
}

/// Git's merge ends without an answer, after `meanwhile` did in the folder what the real one had done by then.
fn cut_off(dir: &Path, meanwhile: impl Fn(&Path) + Send + Sync + 'static) -> Pretend {
    let (here, at) = (in_dir(dir, &["merge", "--ff-only"]), dir.to_path_buf());
    pretend(End::TimedOut, move |s: &Spec| {
        here(s) && {
            meanwhile(&at);
            true
        }
    })
}

/// As [`cut_off`] after the whole merge; from then on Git does not answer `words` in the folder either.
fn merged_then_silent(dir: &Path, sha: &str, words: &'static [&'static str]) -> Pretend {
    let (merge, asked) = (in_dir(dir, &["merge", "--ff-only"]), in_dir(dir, words));
    let (at, sha, done) = (dir.to_path_buf(), sha.to_string(), AtomicBool::new(false));
    pretend(End::TimedOut, move |s: &Spec| {
        if merge(s) {
            sync(&at, &["merge", "-q", "--ff-only", &sha]);
            done.store(true, Ordering::SeqCst);
            return true;
        }
        done.load(Ordering::SeqCst) && !words.is_empty() && asked(s)
    })
}

fn half_way(dir: &Path) {
    std::fs::write(dir.join("a.txt"), "new\n").unwrap();
    std::fs::remove_file(dir.join("b.slow")).unwrap();
    std::fs::write(dir.join(".git/index.lock"), "").unwrap();
}

/// What has to be said of a folder between two versions, and what must not. `locked`: Git's lock is there.
fn assert_half(told: &str, branch: &str, locked: bool) {
    for part in ["a.txt", "b.slow", "原来的内容都在 git 里", "恢复到上一次提交", "先另存一份", branch] {
        assert!(told.contains(part), "{part} missing: {told}");
    }
    assert_eq!(told.contains("index.lock"), locked, "{told}");
    for wrong in ["草稿", "uncommitted", "已恢复", "保持原样", "c.txt"] {
        assert!(!told.contains(wrong), "{wrong}: {told}");
    }
}

// ---- cut off in the middle ----

// The real thing: Git itself runs out of time in the middle of the files.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_that_runs_out_of_time_in_the_middle_says_what_it_left() {
    let mut p = Project::new("land-real").await;
    let hang = p.dir.join(".git").join("hang");
    std::fs::write(&hang, "").unwrap();
    p.run.merge_within(Duration::from_secs(15));
    let merge = p.run.merge(&p.sha).await;
    // Windows ends git at once and its lock stays. Elsewhere git is asked to end first, and takes its lock away.
    let lock = p.dir.join(".git/index.lock");
    let locked = lock.exists();
    assert!(locked || cfg!(unix), "{merge:?}");
    assert!(p.dir.join(".git").join("hang.reached").exists(), "git never got to the file that hangs: {merge:?}");
    std::fs::remove_file(&hang).unwrap();
    assert_eq!((p.head().await, p.read("a.txt").as_deref(), p.read("c.txt").as_deref()), (p.first.clone(), Some("new\n"), Some("old\n")));
    let Merge::Half(told) = merge else { panic!("{merge:?}") };
    assert_half(&told, &p.run.candidate_branch, locked);
    assert!(told.contains("git 没有及时回应"), "{told}");
    // Exactly what it says to do, and the result can be merged.
    if locked {
        std::fs::remove_file(&lock).unwrap();
    }
    p.git(&["reset", "-q", "--hard"]).await;
    p.git(&["clean", "-fdq"]).await;
    assert_eq!(p.run.merge(&p.sha).await, Merge::Merged { cut: None, aside: String::new() });
    assert!(OURS.iter().all(|f| p.read(f).as_deref() == Some("new\n")));
    p.end().await;
}

// The same on every system, whichever way git is ended there.
#[tokio::test]
async fn the_lock_of_a_merge_cut_off_half_way_is_named_when_it_is_there_and_only_then() {
    let p = Project::new("land-lock").await;
    for locked in [true, false] {
        let lock = p.dir.join(".git/index.lock");
        let silence = cut_off(&p.dir, move |dir| {
            half_way(dir);
            if !locked {
                std::fs::remove_file(dir.join(".git/index.lock")).unwrap();
            }
        });
        let merge = p.run.merge(&p.sha).await;
        drop(silence);
        let Merge::Half(told) = &merge else { panic!("{merge:?}") };
        assert_eq!(lock.exists(), locked);
        assert_half(told, &p.run.candidate_branch, locked);
        if locked {
            std::fs::remove_file(&lock).unwrap();
        }
        p.git(&["reset", "-q", "--hard"]).await;
    }
    p.end().await;
}

#[tokio::test]
async fn a_merge_cut_off_before_it_changed_anything_is_not_called_half_done() {
    let p = Project::new("land-before").await;
    let silence = cut_off(&p.dir, |_| ());
    let merge = p.run.merge(&p.sha).await;
    let Merge::Refused { why: told, looked: true } = &merge else { panic!("{merge:?}") };
    assert!(told.contains("git 没有及时回应") && !told.contains("index.lock"), "{told}");
    drop(silence);
    // Only the lock is left: nothing is wrong with the files, and nothing can be merged either.
    let silence = cut_off(&p.dir, |dir| std::fs::write(dir.join(".git/index.lock"), "").unwrap());
    let merge = p.run.merge(&p.sha).await;
    let Merge::Refused { why: told, looked: true } = &merge else { panic!("{merge:?}") };
    assert!(told.contains("index.lock") && told.contains("再删掉它"), "{told}");
    drop(silence);
    std::fs::remove_file(p.dir.join(".git/index.lock")).unwrap();
    assert!(matches!(p.run.merge(&p.sha).await, Merge::Merged { cut: None, .. }));
    p.end().await;
}

// `git status` does not list a file the project ignores.
#[tokio::test]
async fn a_new_file_the_project_ignores_is_named_when_it_is_left_behind() {
    let p = Project::new("land-ignored").await;
    let exec = &p.run.execution_path;
    std::fs::write(exec.join("运行.log"), "new\n").unwrap();
    git(exec, &["add", "-f", "运行.log"]).await;
    git(exec, &["commit", "-q", "-m", "log"]).await;
    let sha = git(exec, &["rev-parse", "HEAD"]).await;
    let run = RunIntegration::reconnect(&p.base(), exec, &p.run.candidate_branch, &sha).await.unwrap();
    let silence = cut_off(&p.dir, |dir| std::fs::write(dir.join("运行.log"), "ne").unwrap());
    let merge = run.merge(&sha).await;
    drop(silence);
    let Merge::Half(told) = &merge else { panic!("{merge:?}") };
    assert!(told.contains("运行.log") && !told.contains("a.txt"), "{told}");
    p.end().await;
}

#[tokio::test]
async fn a_folder_nobody_can_look_at_after_a_cut_off_merge_is_not_called_unchanged() {
    let p = Project::new("land-unseen").await;
    let _status = {
        let (silence, begun) = (in_dir(&p.dir, &["status"]), p.dir.join(".git/index.lock"));
        pretend(End::TimedOut, move |s: &Spec| begun.exists() && silence(s))
    };
    let _merge = cut_off(&p.dir, half_way);
    let merge = p.run.merge(&p.sha).await;
    let Merge::Half(told) = &merge else { panic!("{merge:?}") };
    assert!(told.contains("没能查清") && told.contains("index.lock") && told.contains(&p.run.candidate_branch), "{told}");
    p.end().await;
}

// ---- carried out, and then no answer ----

#[tokio::test]
async fn a_merge_that_was_carried_out_is_told_as_merged_whatever_git_does_not_answer_then() {
    let cases: [(&str, &'static [&'static str], &str); 3] = [
        ("land-after", &[], ""),
        ("land-after-status", &["status"], "没能核对项目文件夹里有没有没提交的改动。"),
        ("land-after-branch", &["--symbolic-full-name"], ""),
    ];
    for (label, words, aside) in cases {
        let p = Project::new(label).await;
        let silence = merged_then_silent(&p.dir, &p.sha, words);
        let merge = p.run.merge(&p.sha).await;
        drop(silence);
        assert_eq!(p.head().await, p.sha);
        let Merge::Merged { cut: Some(cut), aside: said } = &merge else { panic!("{label}: {merge:?}") };
        assert!(cut.contains("git 没有及时回应") && said == aside, "{label}: {merge:?}");
        p.end().await;
    }
}

#[tokio::test]
async fn a_merge_nobody_can_ask_about_is_neither_merged_nor_refused() {
    let p = Project::new("land-unknown").await;
    for words in [&["for-each-ref"], &["rev-list"]] {
        if words == &["rev-list"] {
            // Only then is it asked for: the branch is not at the candidate itself.
            hooked(&p.dir.join(".git/hooks/post-merge"), "git commit -q --allow-empty -m hook");
        }
        let silence = merged_then_silent(&p.dir, &p.sha, words);
        let merge = p.run.merge(&p.sha).await;
        drop(silence);
        assert!(matches!(merge, Merge::Unknown { begun: true, .. }), "{words:?}: {merge:?}");
        assert_eq!(p.run.target_is_at(&p.sha).await, Some(true), "{words:?}");
        p.git(&["reset", "-q", "--hard", &p.first]).await;
    }
    p.end().await;
}

fn hooked(hook: &Path, script: &str) {
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn a_merge_whose_hook_changed_files_is_merged_and_says_so() {
    let p = Project::new("land-dirty").await;
    hooked(&p.dir.join(".git/hooks/post-merge"), "echo hook >> c.txt");
    let silence = merged_then_silent(&p.dir, &p.sha, &[]);
    let merge = p.run.merge(&p.sha).await;
    drop(silence);
    let Merge::Merged { cut: Some(_), aside } = &merge else { panic!("{merge:?}") };
    assert_eq!(aside, "项目文件夹里另有没提交的改动，请自己看一下。");
    assert_eq!(p.check().await.as_deref(), Ok(aside.as_str()));
    p.end().await;
}

// ---- whether the project has it ----

#[tokio::test]
async fn a_commit_a_hook_adds_after_the_merge_does_not_undo_it() {
    let p = Project::new("land-hook").await;
    assert_eq!(p.run.target_is_at(&p.sha).await, Some(false));
    hooked(&p.dir.join(".git/hooks/post-merge"), "echo 1 > version.txt; git add version.txt; git commit -q -m version");
    let merge = p.run.merge(&p.sha).await;
    assert_eq!(merge, Merge::Merged { cut: None, aside: format!("{AHEAD}{ALL_THERE}") });
    assert_ne!(p.head().await, p.sha, "the hook did not run");
    assert_eq!(p.judged("a hook's commit").await, "in");
    p.end().await;
}

#[tokio::test]
async fn more_commits_on_top_leave_it_in() {
    let p = Project::new("land-ahead").await;
    p.land().await;
    assert_eq!((p.judged("exact").await, p.check().await), ("in", Ok(String::new())));
    commit(&p.dir, "用户.txt", "x\n").await;
    // One of the delivered files written again, and one taken back alone.
    commit(&p.dir, "a.txt", "the user's\n").await;
    commit(&p.dir, "c.txt", "old\n").await;
    const MIXED: &str = "这一轮动过的文件，现在在目标分支上：和这一轮的结果一样：b.slow、新.txt；和这一轮的结果不一样：a.txt、c.txt。";
    assert_eq!((p.judged("ahead").await, p.check().await), ("in", Ok(format!("{AHEAD}{MIXED}"))));
    p.end().await;
}

#[tokio::test]
async fn files_the_user_edits_after_the_merge_leave_it_in() {
    let p = Project::new("land-edited").await;
    p.land().await;
    std::fs::write(p.dir.join("a.txt"), "the user's\n").unwrap();
    assert_eq!(p.judged("edited").await, "in");
    assert_eq!(p.check().await, Ok("项目文件夹里另有没提交的改动，请自己看一下。".into()));
    assert_eq!(p.read("a.txt").as_deref(), Some("the user's\n"));
    p.end().await;
}

#[tokio::test]
async fn a_delivered_file_that_was_moved_since_is_still_in() {
    let p = Project::new("land-moved").await;
    // Everything it did goes to other names.
    p.land().await;
    std::fs::create_dir_all(p.dir.join("移")).unwrap();
    for file in OURS {
        p.git(&["mv", file, "移/"]).await;
    }
    p.git(&["commit", "-q", "-m", "moved"]).await;
    assert_eq!(p.judged("moved").await, "in");
    p.end().await;
}

const AHEAD: &str = "合入之后，项目里又有了新的提交。";
const BACK: &str = "这一轮动过的文件之后又改回去了，和这一轮之前完全一样。";
const ALL_THERE: &str = "这一轮动过的文件，现在在目标分支上：和这一轮的结果一样：a.txt、b.slow、c.txt、新.txt。";

#[tokio::test]
async fn a_revert_leaves_it_in_and_is_told_by_what_is_there() {
    let p = Project::new("land-revert").await;
    p.land().await;
    p.git(&["revert", "--no-edit", &format!("{}..{}", p.first, p.sha)]).await;
    assert_eq!((p.judged("reverted").await, p.check().await), ("in", Ok(format!("{AHEAD}{BACK}"))));
    commit(&p.dir, "用户.txt", "x\n").await;
    let left = "这一轮动过的文件，现在在目标分支上：和这一轮的结果不一样：a.txt、b.slow、c.txt；这个路径现在不在：新.txt。";
    assert_eq!((p.judged("and other work").await, p.check().await), ("in", Ok(format!("{AHEAD}{left}"))));
    // Said only when it is known.
    for words in [&["diff", "--name-only"][..], &["--diff-filter=D"], &[&p.first, "--name-only"], &[&p.sha, "--name-only"]] {
        let silence = pretend(End::TimedOut, in_dir(&p.dir, words));
        assert_eq!(p.check().await, Ok(AHEAD.into()), "{words:?}");
        assert!(silence.hits() > 0, "{words:?}");
    }
    for file in OURS {
        std::fs::write(p.dir.join(file), "new\n").unwrap();
    }
    p.git(&["add", "-A"]).await;
    p.git(&["commit", "-q", "-m", "again"]).await;
    assert_eq!((p.judged("reverted twice").await, p.check().await), ("in", Ok(format!("{AHEAD}{ALL_THERE}"))));
    p.end().await;
}

#[tokio::test]
async fn a_branch_reset_away_from_it_does_not_have_it() {
    let p = Project::new("land-reset").await;
    p.land().await;
    p.git(&["reset", "-q", "--hard", &p.first]).await;
    assert_eq!(p.check().await.unwrap_err(), "目标仍在基线，请先手动快进到候选提交。");
    commit(&p.dir, "用户.txt", "x\n").await;
    assert_eq!(p.judged("reset, then other work").await, "not in");
    assert!(p.check().await.unwrap_err().contains("目标提交已变化"));
    p.end().await;
}

#[tokio::test]
async fn a_branch_of_the_same_name_with_another_history_does_not_have_it() {
    let p = Project::new("land-other").await;
    p.land().await;
    p.git(&["branch", "-m", "main", "old"]).await;
    p.git(&["checkout", "-q", "--orphan", "main"]).await;
    // The same files, byte for byte.
    p.git(&["commit", "-q", "-m", "another beginning"]).await;
    assert_eq!(p.judged("another history").await, "not in");
    p.end().await;
}

#[tokio::test]
async fn a_squashed_or_picked_copy_is_not_the_reviewed_commit() {
    let p = Project::new("land-squash").await;
    p.git(&["merge", "-q", "--squash", &p.sha]).await;
    p.git(&["commit", "-q", "-m", "squashed"]).await;
    assert_eq!(p.judged("squashed").await, "not in");
    p.git(&["reset", "-q", "--hard", &p.first]).await;
    commit(&p.dir, "用户.txt", "x\n").await;
    p.git(&["merge", "-q", "--squash", &p.sha]).await;
    p.git(&["commit", "-q", "-m", "picked"]).await;
    assert_eq!(p.judged("picked").await, "not in");
    p.end().await;
}

#[tokio::test]
async fn a_merge_commit_has_it_even_when_it_kept_nothing_of_it() {
    let p = Project::new("land-ours").await;
    commit(&p.dir, "用户.txt", "x\n").await;
    p.git(&["merge", "-q", "-s", "ours", "--no-edit", &p.sha]).await;
    assert_eq!(p.judged("-s ours").await, "in");
    assert!(p.check().await.unwrap().contains("和这一轮的结果不一样：a.txt、b.slow、c.txt；这个路径现在不在：新.txt"));
    // A real merge commit of the same two sides does.
    p.git(&["reset", "-q", "--hard", "HEAD^1"]).await;
    p.git(&["merge", "-q", "--no-ff", "--no-edit", &p.sha]).await;
    assert_eq!(p.judged("a merge commit").await, "in");
    p.end().await;
}

#[tokio::test]
async fn another_branch_that_has_it_does_not_count_for_the_original_one() {
    let p = Project::new("land-elsewhere").await;
    p.git(&["checkout", "-q", "-b", "side"]).await;
    p.land().await;
    assert_eq!(p.judged("on another branch").await, "not in");
    p.git(&["checkout", "-q", "--detach"]).await;
    assert_eq!(p.judged("looked at").await, "not in");
    p.git(&["branch", "-q", "-D", "main"]).await;
    assert_eq!(p.judged("the branch is gone").await, "not in");
    p.end().await;
}

#[tokio::test]
async fn a_folder_that_is_gone_is_told_as_that() {
    let p = Project::new("land-gone").await;
    let base = Base { workspace: p.dir.join("没有").to_string_lossy().into_owned(), ..p.base() };
    let told = verify_landing(&base, &p.sha).await.unwrap_err().to_string();
    assert!(told.contains("项目文件夹不在原来的位置了") && !told.contains("git"), "{told}");
    p.end().await;
}

// ---- the user's click, the check and the recovery list ----

const FILE: &str = "说明.txt";

/// A run on a Git project whose review passed: it waits for the user.
async fn delivered(label: &str) -> (Fixture, TestDir, String) {
    let (f, dir) = on_git(label).await;
    let policy = json!({"approvedVerificationChecksByWorkspace": {dir.to_string_lossy(): ["test"]}}).to_string();
    let set = "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, 1)";
    f.state.db.call(move |conn| Ok(conn.execute(set, [POLICY_KEY, &policy])?)).await.unwrap();
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    let sha = commit(&candidate, FILE, "成员写的\n").await;
    let thread = run["taskThreads"]["t1"].as_str().unwrap().to_string();
    let tid = thread.clone();
    let done = json!({"status": "DONE", "receipt": {"status": "PASSED"}});
    f.state.db.call(move |conn| runs::update_thread(conn, &tid, &done)).await.unwrap();
    let from = run["originalSha"].clone();
    f.leave(
        "plan_a",
        json!({"phase": "REVIEWED", "settled": true, "resumed": true, "candidateSha": sha, "publishIntent": sha, "qualityRequired": false,
            "review": {"sha": sha, "passed": true, "checks": ["test"], "reasons": ["符合要求"]},
            "attempts": [{"taskId": "t1", "threadId": thread, "agentId": "codex", "input": from, "before": from, "after": sha,
                "exitCode": 0, "exitedAt": 1, "receipt": "PASSED", "dependencies": {}, "path": candidate, "branch": ""}]}),
    )
    .await;
    (f, dir, sha)
}

async fn check_target(f: &Fixture) -> Result<Value, String> {
    let run = f.run(RUN).await.unwrap();
    recovery_ops::check_delivery(&f.state, &f.session, RUN, &json!({"revision": run["revision"], "candidate": run["candidateSha"]})).await
}

fn reason(preview: &Value) -> String {
    preview["reason"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_that_stops_half_way_says_the_same_everywhere_until_the_folder_is_put_right() {
    let (f, dir, sha) = delivered("click-half").await;
    let silence = cut_off(&dir, |dir| {
        std::fs::write(dir.join(FILE), "成员").unwrap();
        std::fs::write(dir.join(".git/index.lock"), "").unwrap();
    });
    let said = f.click("publish").await.unwrap_err().message;
    assert_eq!(silence.hits(), 1);
    drop(silence);
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["mergeLeft"]), (&json!("REVIEWED"), &json!(true)), "{run}");
    let branch = run["candidateBranch"].as_str().unwrap();
    for told in [said, check_target(&f).await.unwrap_err(), reason(&f.preview().await)] {
        assert!(told.contains(FILE) && told.contains("index.lock") && told.contains(branch), "{told}");
        assert!(!told.contains("草稿") && !told.contains("uncommitted"), "{told}");
    }
    assert_eq!(f.preview().await["actions"], json!(["end"]));
    std::fs::remove_file(dir.join(".git/index.lock")).unwrap();
    git(&dir, &["reset", "-q", "--hard"]).await;
    f.click("publish").await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], git(&dir, &["rev-parse", "HEAD"]).await), (&json!("PUBLISHED"), sha));
    f.finished().await;
}

// A draft of the user's own is still called that.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_is_not_taken_for_what_a_merge_left() {
    let (f, dir, _) = delivered("click-draft").await;
    std::fs::write(dir.join(FILE), "用户的草稿\n").unwrap();
    assert_eq!(check_target(&f).await.unwrap_err(), "原目录有草稿，请先自行保存并清理。");
    assert_eq!(reason(&f.preview().await), "现场需核对，已暂停操作。项目文件夹里有没提交的改动");
    assert_eq!(std::fs::read_to_string(dir.join(FILE)).unwrap(), "用户的草稿\n");
    f.finished().await;
}

// The kernel went away during the merge.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_the_kernel_did_not_survive_is_told_by_what_is_there() {
    let (f, dir, sha) = delivered("land-restart").await;
    let mut run = f.run(RUN).await.unwrap();
    (run["phase"], run["settled"]) = (json!("PUBLISHING"), json!(false));
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
    std::fs::write(dir.join(FILE), "成员").unwrap();
    f.restart().await;
    let told = reason(&f.preview().await);
    assert!(told.contains("可能是那时留下的半成品") && told.contains(FILE), "{told}");
    // Carried out, and the project's hook has committed on top: found at the next start.
    git(&dir, &["reset", "-q", "--hard"]).await;
    git(&dir, &["merge", "-q", "--ff-only", &sha]).await;
    commit(&dir, "version.txt", "1\n").await;
    assert_eq!(reason(&f.preview().await), "原目标已包含验收结果，只需补记");
    f.restart().await;
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "PUBLISHED");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_whose_merge_was_carried_out_is_recorded_as_merged() {
    for (label, words, dirty) in
        [("click-after", &[][..], false), ("click-after-dirty", &[], true), ("click-after-status", &["status"], false)]
    {
        let (f, dir, sha) = delivered(label).await;
        if dirty {
            hooked(&dir.join(".git/hooks/post-merge"), &format!("echo hook >> {FILE}"));
        }
        let silence = merged_then_silent(&dir, &sha, words);
        f.click("publish").await.unwrap_or_else(|e| panic!("{label}: {}", e.message));
        drop(silence);
        let run = f.run(RUN).await.unwrap();
        assert_eq!((&run["phase"], &run["settled"]), (&json!("PUBLISHED"), &json!(true)), "{label}: {run}");
        let told = run["summary"].as_str().unwrap();
        assert!(told.starts_with("主控验收通过，已确认合入目标工作区。") && told.contains("合并之后的步骤没有做完"), "{label}: {told}");
        assert_eq!(told.contains("另有没提交的改动"), dirty, "{label}: {told}");
        f.finished().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_nobody_can_confirm_is_settled_by_the_check_or_the_next_start() {
    for restart in [false, true] {
        let (f, dir, sha) = delivered(&format!("click-unknown-{restart}")).await;
        let silence = merged_then_silent(&dir, &sha, &["for-each-ref"]);
        let said = f.click("publish").await.unwrap_err().message;
        drop(silence);
        assert!(said.contains("没能确认有没有合入") && !said.contains("没有合入。"), "{said}");
        // Not lost by a commit on top either: the board still offers the check, the list says where it is.
        commit(&dir, "version.txt", "1\n").await;
        let live = delivery::live(&f.run(RUN).await.unwrap()).await;
        assert_eq!((&live["reason"], &live["canCheck"]), (&json!("AWAITING_MERGE"), &json!(true)), "{live}");
        let told = reason(&f.preview().await);
        assert!(told.contains("原目标已包含验收结果") && told.contains("只核对目标"), "{told}");
        if restart {
            // Settled at a start only when the user let the program merge by itself.
            let mut run = f.run(RUN).await.unwrap();
            run["allowAutoPublish"] = json!(true);
            f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
            f.restart().await;
        } else {
            check_target(&f).await.unwrap();
        }
        let run = f.run(RUN).await.unwrap();
        assert_eq!((&run["phase"], run.get("mergeLeft"), paid(&f).await), (&json!("PUBLISHED"), None, 1), "restart: {restart}: {run}");
        let told = run["summary"].as_str().unwrap();
        assert!(told.contains("又有了新的提交") && !told.contains("完全一致"), "{told}");
        f.finished().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_was_put_back_is_recorded_as_merged_and_says_so() {
    let (f, dir, sha) = delivered("click-undone").await;
    git(&dir, &["merge", "-q", "--ff-only", &sha]).await;
    git(&dir, &["revert", "--no-edit", &sha]).await;
    let live = delivery::live(&f.run(RUN).await.unwrap()).await;
    assert_eq!(live["reason"], "AWAITING_MERGE", "{live}");
    let told = reason(&f.preview().await);
    assert!(told.contains("原目标已包含验收结果") && told.contains("只核对目标"), "{told}");
    check_target(&f).await.unwrap();
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], paid(&f).await), (&json!("PUBLISHED"), 1));
    assert!(run["summary"].as_str().unwrap().contains(BACK), "{run}");
    f.finished().await;
}

// The list was read a moment ago; what goes on from it looks again before it claims the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_candidate_that_changed_after_it_was_looked_at_is_not_gone_on_with() {
    let (f, _dir, _) = delivered("click-late").await;
    let shown = f.preview().await;
    let candidate = PathBuf::from(f.run(RUN).await.unwrap()["candidatePath"].as_str().unwrap());
    // The last question the check of the run asks in the candidate; the next one belongs to the second look.
    let (last, at) = (in_dir(&candidate, &["diff", "--name-only"]), candidate.clone());
    let rule = pretend(End::TimedOut, move |s: &Spec| {
        if last(s) {
            std::fs::write(at.join("后来.txt"), "x").unwrap();
        }
        false
    });
    let request = json!({"action": "publish", "revision": shown["revision"], "expectedSha": shown["expectedSha"], "idempotencyKey": "k"});
    let refused = recovery_ops::confirm(&f.state, &f.session, RUN, &request).await.unwrap_err().message;
    drop(rule);
    assert!(candidate.join("后来.txt").exists(), "the check never asked");
    assert!(refused.contains("上次收进成果以后又变过了") && !refused.contains("没有合入"), "{refused}");
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["revision"]), (&json!("REVIEWED"), &shown["revision"]), "the run was claimed");
    f.finished().await;
}

// ---- a "no" is what git printed, and no answer is not a "no" ----

/// As [`delivered`], with the project one commit on, beside the candidate.
async fn passed_by(label: &str) -> (Fixture, TestDir, String) {
    let (f, dir, sha) = delivered(label).await;
    commit(&dir, "用户.txt", "x\n").await;
    (f, dir, sha)
}

#[tokio::test]
async fn a_no_is_what_git_printed_and_no_exit_code_is_one() {
    let p = Project::new("land-exit-code").await;
    commit(&p.dir, "z.txt", "the user's\n").await;
    let (base, tip) = (p.base(), p.head().await);
    let asked = async |candidate: &str| holds(&Answers::never_reused(), &p.dir, &base.original_sha, candidate, &tip).await;
    assert_eq!(asked(&p.sha).await, Ok(false));
    // A commit that is not there: Git exits with 128.
    let Err(GitError::NoAnswer(NoAnswer { ended: Ended::Exited, words })) = asked(&"1".repeat(40)).await else { panic!("an answer") };
    assert!(words.contains("bad object"), "{words}");
    for (end, ended, ..) in ENDS {
        let _silence = stage(staged::end(end), asked_in(&p.dir, &["rev-list"]));
        assert!(matches!(asked(&p.sha).await, Err(GitError::NoAnswer(no)) if no.ended == ended), "{end}");
    }
    p.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_target_git_does_not_tell_about_is_unknown_on_every_board() {
    let (f, dir, sha) = passed_by("board-unknown").await;
    let shown = async || {
        let live = delivery::live(&f.run(RUN).await.unwrap()).await;
        let answer = crate::workbench::overview_route(axum::extract::State(f.state.clone())).await.unwrap();
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        let board: Value = serde_json::from_slice(&body).unwrap();
        let merges: Vec<Value> =
            board["projects"].as_array().unwrap().iter().flat_map(|p| p["merges"].as_array().unwrap().clone()).collect();
        (live, merges)
    };
    let (live, merges) = shown().await;
    assert_eq!((&live["reason"], &live["integration"]), (&json!("TARGET_CHANGED"), &json!("none")), "{live}");
    assert!(merges.is_empty(), "{merges:?}");
    for words in [&["rev-list"][..], &["worktree", "list"]] {
        for end in [End::TimedOut, End::Stopped, End::NotStarted] {
            let silence = pretend(end, in_dir(&dir, words));
            let (live, merges) = shown().await;
            assert!(silence.hits() > 0, "{words:?}");
            assert_eq!((&live["reason"], &live["integration"]), (&json!("TARGET_UNKNOWN"), &json!("unknown")), "{words:?}: {live}");
            assert_eq!((&live["attention"], &live["canCheck"], &live["candidate"]), (&json!(true), &json!(true), &json!(sha)), "{live}");
            assert_eq!((merges.len(), &merges[0]["unknown"], &merges[0]["runId"]), (1, &json!(true), &json!(RUN)), "{merges:?}");
        }
    }
    // Merged after all: one that is open is not marked.
    git(&dir, &["reset", "-q", "--hard", &sha]).await;
    let (live, merges) = shown().await;
    assert_eq!((&live["reason"], &live["integration"]), (&json!("AWAITING_MERGE"), &json!("pending")), "{live}");
    assert_eq!((merges.len(), merges[0].get("unknown")), (1, None), "{merges:?}");
    // A branch that is gone is no silence.
    git(&dir, &["checkout", "-q", "--detach"]).await;
    git(&dir, &["branch", "-D", "main"]).await;
    assert_eq!(shown().await.0["reason"], "TARGET_CHANGED");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_nobody_can_look_through_may_still_have_half_a_merge() {
    let (f, dir, _) = delivered("click-half-silent").await;
    let mut run = f.run(RUN).await.unwrap();
    run["mergeLeft"] = json!(true);
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
    std::fs::write(dir.join(FILE), "half\n").unwrap();
    assert!(reason(&f.preview().await).contains("可能是那时留下的半成品"));
    let silence = pretend(End::TimedOut, in_dir(&dir, &["diff", "--name-only"]));
    let told = reason(&f.preview().await);
    assert!(silence.hits() > 0);
    drop(silence);
    assert!(told.contains("git 没有及时回应") && told.contains("没能查清") && told.contains("先不要提交"), "{told}");
    assert!(!told.contains("草稿"), "{told}");
    f.finished().await;
}

// Only what is committed on the branch counts: files the user put back by hand are not a revert.
#[tokio::test]
async fn files_put_back_without_a_commit_leave_it_in() {
    let p = Project::new("land-put-back").await;
    p.land().await;
    p.git(&["checkout", "-q", &p.first, "--", "."]).await;
    p.git(&["reset", "-q"]).await;
    assert_ne!(p.git(&["status", "--porcelain"]).await, "");
    assert_eq!(p.judged("put back, not committed").await, "in");
    p.end().await;
}

/// What the ledger has for the run, once a start-up check has found it sound.
async fn paid(f: &Fixture) -> i64 {
    f.state
        .db
        .call(|conn| {
            let run = runs::get_run(conn, RUN)?.unwrap();
            if delivery::project(&run)["reason"] == "MERGED" {
                payroll::pay_merged(conn, RUN, &run, MoneyState::Sound);
            }
            Ok(conn.query_row("SELECT count(*) FROM world_ledger WHERE run_id = ?1", [RUN], |r| r.get(0))?)
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_taken_back_after_it_was_recorded_stays_recorded() {
    let (f, dir, sha) = delivered("undone-later").await;
    f.click("publish").await.unwrap();
    let (before, entries) = (f.run(RUN).await.unwrap(), paid(&f).await);
    assert_eq!(before["phase"], "PUBLISHED");
    git(&dir, &["revert", "--no-edit", &sha]).await;
    f.restart().await;
    assert_eq!((f.run(RUN).await.unwrap(), paid(&f).await), (before, entries));
    assert_eq!(delivery::live(&f.run(RUN).await.unwrap()).await["reason"], "MERGED");
    f.finished().await;
}

// ---- half done, and then silent ----

/// What a merge of the delivered file has done by the time it is cut off; the lock Git leaves is `lock`.
fn half_file(lock: &'static str) -> impl Fn(&Path) + Send + Sync + 'static {
    move |dir| {
        std::fs::write(dir.join(FILE), "成员").unwrap();
        std::fs::write(dir.join(".git").join(lock), "").unwrap();
    }
}

fn assert_never_a_draft(told: &str) {
    assert!(["草稿", "自行保存", "请先提交"].iter().all(|wrong| !told.contains(wrong)), "{told}");
}

// The click was not told whether it was merged; the run keeps that it was begun, whatever is asked later.
#[tokio::test(flavor = "multi_thread")]
async fn a_merge_that_was_begun_is_kept_with_the_run_through_every_silence() {
    for (label, lock) in [("left-index", "index.lock"), ("left-head", "HEAD.lock"), ("left-ref", "refs/heads/main.lock")] {
        let (f, dir, sha) = delivered(label).await;
        let half = half_file(lock);
        let (merge, asked, at, begun) =
            (in_dir(&dir, &["merge", "--ff-only"]), in_dir(&dir, &["for-each-ref"]), dir.to_path_buf(), AtomicBool::new(false));
        let silence = pretend(End::TimedOut, move |s: &Spec| {
            if merge(s) {
                half(&at);
                begun.store(true, Ordering::SeqCst);
                return true;
            }
            begun.load(Ordering::SeqCst) && asked(s)
        });
        let said = f.click("publish").await.unwrap_err().message;
        drop(silence);
        assert!(said.contains("没能确认有没有合入") && said.contains(lock), "{label}: {said}");
        let left = async || f.run(RUN).await.unwrap()["mergeLeft"].clone();
        assert_eq!(left().await, true, "{label}");
        // Git answers again, then it does not, then the kernel starts anew: the mark stays, and so do the words.
        let told = async || [check_target(&f).await.unwrap_err(), reason(&f.preview().await)];
        for words in [&["no such command"][..], &["status"], &["worktree", "list"], &["for-each-ref"]] {
            let _silence = pretend(End::TimedOut, in_dir(&dir, words));
            told().await.iter().for_each(|t| assert_never_a_draft(t));
            // A click that does not get as far as the merge tells nothing new about it.
            assert_never_a_draft(&f.click("publish").await.unwrap_err().message);
            assert_eq!(left().await, true, "{label}: {words:?}");
        }
        f.restart().await;
        assert_eq!(left().await, true, "{label}");
        for told in told().await {
            assert!(told.contains("可能是那时留下的半成品") && told.contains(FILE) && told.contains(lock), "{label}: {told}");
            assert_never_a_draft(&told);
        }
        let live = delivery::live(&f.run(RUN).await.unwrap()).await;
        assert_eq!((&live["reason"], &live["mergeLeft"]), (&json!("AWAITING_MERGE"), &json!(true)), "{live}");
        // Put right, it is merged, and nothing is left to be said.
        std::fs::remove_file(dir.join(".git").join(lock)).unwrap();
        git(&dir, &["reset", "-q", "--hard"]).await;
        f.click("publish").await.unwrap_or_else(|e| panic!("{label}: {}", e.message));
        let run = f.run(RUN).await.unwrap();
        assert_eq!((&run["phase"], run.get("mergeLeft"), git(&dir, &["rev-parse", "HEAD"]).await), (&json!("PUBLISHED"), None, sha));
        f.finished().await;
    }
}

// A merge that failed and was looked at: nothing is half done, so the mark of an earlier one goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_look_that_finds_nothing_half_done_takes_the_mark_away() {
    let (f, dir, _) = delivered("left-clean").await;
    let mut run = f.run(RUN).await.unwrap();
    run["mergeLeft"] = json!(true);
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
    let silence = cut_off(&dir, |_| ());
    assert!(f.click("publish").await.unwrap_err().message.contains("没有合入"));
    drop(silence);
    assert_eq!(f.run(RUN).await.unwrap().get("mergeLeft"), None);
    f.finished().await;
}
