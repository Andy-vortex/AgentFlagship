//! What counts as merged (GT1-R): the candidate is in the history of the target branch, and nothing else does or
//! undoes it. That later commits changed every file back is only added to it, and only when it is so.

use std::path::Path;

use super::git_landing_tests::sync;
use super::git_run::{Answers, Base, holds, verify_landing};
use super::git_silence_tests::{commit, git_project};
use super::local_run_tests::git;

const TEN: &str = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\n";
const NEW: &str = "l1\nl2\nl3\nl4\nCHANGED\nl6\nl7\nl8\nl9\nl10\n";
const LIKE: &str = "l1\nl2\nl3\nl4\nmine\nl6\nl7\nl8\nl9\nl10\n";
const HALF: &str = "l1\nl2\nl3\nl4\nx5\nx6\nx7\nx8\nx9\nx10\nx11\nx12\n";
const INTO: &str = "AAA\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\n";

const AHEAD: &str = "合入之后，项目里又有了新的提交。";
const PUT_BACK: &str = "之后的提交把这次改动的文件都改回去了。";

/// One thing done to the project before a commit.
#[derive(Clone, Copy)]
enum Do {
    Write(&'static str, &'static str),
    Remove(&'static str),
    Move(&'static str, &'static str),
    Mode(&'static str),
    Commit,
}
use Do::*;

async fn carry_out(dir: &Path, steps: &[Do]) -> String {
    let mut modes = Vec::new();
    let save = |modes: &[&str]| {
        sync(dir, &["add", "-A"]);
        for mode in modes {
            sync(dir, &["update-index", mode, "a.txt"]);
        }
        sync(dir, &["commit", "-q", "--allow-empty", "-m", "step"]);
    };
    for step in steps {
        match *step {
            Write(file, text) => std::fs::write(dir.join(file), text).unwrap(),
            Remove(file) => std::fs::remove_file(dir.join(file)).unwrap(),
            Move(from, to) => sync(dir, &["mv", from, to]),
            Mode(mode) => modes.push(mode),
            Commit => save(&modes),
        }
    }
    save(&modes);
    git(dir, &["rev-parse", "HEAD"]).await
}

async fn told(dir: &Path, base: &str, candidate: &str, tip: &str) -> String {
    assert_eq!(holds(&Answers::never_reused(), dir, base, candidate, tip).await, Ok(true));
    let common = std::fs::canonicalize(dir.join(".git")).unwrap().to_string_lossy().into_owned();
    let base = Base {
        workspace: dir.to_string_lossy().into_owned(),
        repository: common.strip_prefix(r"\\?\").unwrap_or(&common).to_string(),
        original_branch: "refs/heads/main".into(),
        original_sha: base.into(),
    };
    verify_landing(&base, candidate).await.unwrap().told()
}

#[tokio::test]
async fn whatever_comes_after_it_a_result_in_the_history_is_merged() {
    let later = [Write("user.txt", "x\n")];
    let cases: [(&str, &[Do], &[Do], &str); 20] = [
        ("a new file, deleted", &[Write("n.txt", TEN)], &[Remove("n.txt")], PUT_BACK),
        // Nothing is at the old name, as before it: said by the rule, though the content is still there.
        ("a new file, renamed", &[Write("n.txt", TEN)], &[Move("n.txt", "m.txt")], PUT_BACK),
        ("a new file, renamed and rewritten", &[Write("n.txt", TEN)], &[Remove("n.txt"), Write("m.txt", HALF)], PUT_BACK),
        ("a new file, put into another one", &[Write("n.txt", TEN)], &[Remove("n.txt"), Write("a.txt", INTO)], PUT_BACK),
        ("two files, one back", &[Write("a.txt", NEW), Write("b.txt", NEW)], &[Write("a.txt", TEN)], AHEAD),
        ("two files, both back", &[Write("a.txt", NEW), Write("b.txt", NEW)], &[Write("a.txt", TEN), Write("b.txt", TEN)], PUT_BACK),
        ("back and done again by hand", &[Write("a.txt", NEW)], &[Write("a.txt", TEN), Commit, Write("a.txt", NEW)], AHEAD),
        ("a rename, reverted", &[Move("a.txt", "renamed.txt")], &[Move("renamed.txt", "a.txt")], PUT_BACK),
        (
            "a rename with a change, reverted",
            &[Move("a.txt", "renamed.txt"), Write("renamed.txt", NEW)],
            &[Move("renamed.txt", "a.txt"), Write("a.txt", TEN)],
            PUT_BACK,
        ),
        ("a deleted file, back", &[Remove("a.txt")], &[Write("a.txt", TEN)], PUT_BACK),
        ("a new file like another, deleted", &[Write("copy.txt", NEW)], &[Remove("copy.txt")], PUT_BACK),
        ("deleted, and one like it of the user's", &[Write("n.txt", NEW)], &[Remove("n.txt"), Write("user.txt", LIKE)], PUT_BACK),
        ("an empty commit", &[], &later, AHEAD),
        ("line ends, back", &[Write("lf.txt", "one\r\ntwo\r\n")], &[Write("lf.txt", "one\ntwo\n")], PUT_BACK),
        ("line ends, then other work", &[Write("lf.txt", "one\r\ntwo\r\n")], &later, AHEAD),
        ("the mode, back", &[Mode("--chmod=+x")], &[Mode("--chmod=-x")], PUT_BACK),
        ("the mode, then other work", &[Mode("--chmod=+x")], &[Write("user.txt", "x\n"), Mode("--chmod=+x")], AHEAD),
        ("a binary file, back", &[Write("bin.dat", "\0\u{1}NEW\0")], &[Write("bin.dat", "\0\u{1}\0")], PUT_BACK),
        ("the case of a name, back", &[Move("a.txt", "A.txt")], &[Move("A.txt", "a.txt")], PUT_BACK),
        ("a new file, the case of its name changed", &[Write("n.txt", TEN)], &[Move("n.txt", "N.txt")], PUT_BACK),
    ];
    for (i, (what, candidate, later, note)) in cases.into_iter().enumerate() {
        let dir = git_project(&format!("held-{i}")).await;
        for (file, text) in [("a.txt", TEN), ("b.txt", TEN), ("lf.txt", "one\ntwo\n"), ("bin.dat", "\0\u{1}\0")] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let base = commit(&dir, "z.txt", "z\n").await;
        let candidate = carry_out(&dir, candidate).await;
        let tip = carry_out(&dir, later).await;
        assert_eq!(told(&dir, &base, &candidate, &tip).await, note, "{what}");
    }
}

#[tokio::test]
async fn a_submodule_that_was_moved_on_is_merged_too() {
    let sub = git_project("held-sub").await;
    let one = git(&sub, &["rev-parse", "HEAD"]).await;
    let two = commit(&sub, "s.txt", "2\n").await;
    let dir = git_project("held-super").await;
    sync(&dir, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub.to_string_lossy(), "sm"]);
    let at = async |sha: &str| {
        sync(&dir.join("sm"), &["checkout", "-q", sha]);
        carry_out(&dir, &[]).await
    };
    let (base, candidate, back) = (at(&one).await, at(&two).await, at(&one).await);
    assert_eq!(told(&dir, &base, &candidate, &back).await, PUT_BACK);
    let again = at(&two).await;
    assert_eq!(told(&dir, &base, &candidate, &again).await, AHEAD);
}
