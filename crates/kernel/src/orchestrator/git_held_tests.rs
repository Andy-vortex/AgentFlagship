//! What counts as merged (GT1-R): the candidate is in the history of the target branch, and nothing else does or
//! undoes it. What is there now under the names it changed is only added to it, as far as it was compared.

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
const BACK: &str = "这一轮动过的文件之后又改回去了，和这一轮之前完全一样。";

/// The sentence about the names, by what is there: as delivered, something else, nothing.
fn now(same: &str, other: &str, gone: &str) -> String {
    let parts = [("和这一轮的结果一样", same), ("和这一轮的结果不一样", other), ("这个路径现在不在", gone)];
    let told: Vec<String> = parts.iter().filter(|(_, files)| !files.is_empty()).map(|(what, files)| format!("{what}：{files}")).collect();
    format!("这一轮动过的文件，现在在目标分支上：{}。", told.join("；"))
}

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
        if !modes.is_empty() {
            // Only the index has the mode so far; where files have one, theirs would be an edit nobody committed.
            sync(dir, &["reset", "-q", "--hard"]);
        }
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
    let cases: [(&str, &[Do], &[Do], String); 24] = [
        ("a new file, deleted", &[Write("n.txt", TEN)], &[Remove("n.txt")], BACK.into()),
        // Nothing is at the old name, as before it, but the content is still there: not "changed back".
        ("a new file, renamed", &[Write("n.txt", TEN)], &[Move("n.txt", "m.txt")], now("", "", "n.txt")),
        ("a new file, renamed and rewritten", &[Write("n.txt", TEN)], &[Remove("n.txt"), Write("m.txt", HALF)], now("", "", "n.txt")),
        ("a new file, put into another one", &[Write("n.txt", TEN)], &[Remove("n.txt"), Write("a.txt", INTO)], now("", "", "n.txt")),
        ("two files, one back", &[Write("a.txt", NEW), Write("b.txt", NEW)], &[Write("a.txt", TEN)], now("b.txt", "a.txt", "")),
        ("two files, both back", &[Write("a.txt", NEW), Write("b.txt", NEW)], &[Write("a.txt", TEN), Write("b.txt", TEN)], BACK.into()),
        ("back and done again by hand", &[Write("a.txt", NEW)], &[Write("a.txt", TEN), Commit, Write("a.txt", NEW)], now("a.txt", "", "")),
        ("a rename, reverted", &[Move("a.txt", "renamed.txt")], &[Move("renamed.txt", "a.txt")], BACK.into()),
        (
            "a rename with a change, reverted",
            &[Move("a.txt", "renamed.txt"), Write("renamed.txt", NEW)],
            &[Move("renamed.txt", "a.txt"), Write("a.txt", TEN)],
            BACK.into(),
        ),
        ("a deleted file, back", &[Remove("a.txt")], &[Write("a.txt", TEN)], BACK.into()),
        ("a new file like another, deleted", &[Write("copy.txt", NEW)], &[Remove("copy.txt")], BACK.into()),
        (
            "deleted, and one like it of the user's",
            &[Write("n.txt", NEW)],
            &[Remove("n.txt"), Write("user.txt", LIKE)],
            now("", "", "n.txt"),
        ),
        ("an empty commit", &[], &later, String::new()),
        ("line ends, back", &[Write("lf.txt", "one\r\ntwo\r\n")], &[Write("lf.txt", "one\ntwo\n")], BACK.into()),
        ("line ends, then other work", &[Write("lf.txt", "one\r\ntwo\r\n")], &later, now("lf.txt", "", "")),
        ("the mode, back", &[Mode("--chmod=+x")], &[Mode("--chmod=-x")], BACK.into()),
        ("the mode, then other work", &[Mode("--chmod=+x")], &[Write("user.txt", "x\n"), Mode("--chmod=+x")], now("a.txt", "", "")),
        ("a binary file, back", &[Write("bin.dat", "\0\u{1}NEW\0")], &[Write("bin.dat", "\0\u{1}\0")], BACK.into()),
        ("the case of a name, back", &[Move("a.txt", "A.txt")], &[Move("A.txt", "a.txt")], BACK.into()),
        ("a new file, the case of its name changed", &[Write("n.txt", TEN)], &[Move("n.txt", "N.txt")], now("", "", "n.txt")),
        // Which of the two it was cannot be told apart once there is other work.
        ("a new file, deleted, and other work", &[Write("n.txt", TEN)], &[Remove("n.txt"), Write("user.txt", "x\n")], now("", "", "n.txt")),
        ("a file back, and other work", &[Write("a.txt", NEW)], &[Write("a.txt", TEN), Write("user.txt", "x\n")], BACK.into()),
        ("a deleted file, another one there", &[Remove("a.txt")], &[Write("a.txt", LIKE)], now("", "a.txt", "")),
        (
            "one of each",
            &[Write("a.txt", NEW), Write("b.txt", NEW), Write("n.txt", TEN)],
            &[Write("b.txt", LIKE), Remove("n.txt")],
            now("a.txt", "b.txt", "n.txt"),
        ),
    ];
    for (i, (what, candidate, later, note)) in cases.into_iter().enumerate() {
        let dir = git_project(&format!("held-{i}")).await;
        for (file, text) in [("a.txt", TEN), ("b.txt", TEN), ("lf.txt", "one\ntwo\n"), ("bin.dat", "\0\u{1}\0")] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let base = commit(&dir, "z.txt", "z\n").await;
        let candidate = carry_out(&dir, candidate).await;
        let tip = carry_out(&dir, later).await;
        assert_eq!(told(&dir, &base, &candidate, &tip).await, format!("{AHEAD}{note}"), "{what}");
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
    assert_eq!(told(&dir, &base, &candidate, &back).await, format!("{AHEAD}{BACK}"));
    let again = at(&two).await;
    assert_eq!(told(&dir, &base, &candidate, &again).await, format!("{AHEAD}{}", now("sm", "", "")));
}
