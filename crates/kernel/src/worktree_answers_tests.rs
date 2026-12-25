//! Every question of `worktree_answers.rs`: what it answers in a real repository, and that no way for a Git to
//! end without an answer is ever taken for one. The table is compared with the source, so a new question that is
//! not in it fails here.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::staged::{self, ENDS, stage};
use super::*;
use crate::util::{TestDir, test_dir};
use crate::worktree::{git, started};

/// A project on `main`: `first`, then `second`, which adds `new.txt` and changes `a.txt`; `side` leaves from
/// `first`. In the folder `a.txt` is edited, `staged.txt` is added and `loose.txt` is unknown to Git.
struct Repo {
    dir: TestDir,
    plain: TestDir,
    first: String,
    second: String,
    side: String,
}

impl Repo {
    async fn new() -> Repo {
        let (dir, plain) = (test_dir("answers"), test_dir("answers-plain"));
        let act = async |args: &[&str]| assert!(git(&dir, args).await.ok, "{args:?}");
        act(&["init", "-q", "-b", "main"]).await;
        for (key, value) in
            [("user.name", "T"), ("user.email", "t@example.invalid"), ("core.autocrlf", "false"), ("commit.gpgsign", "false")]
        {
            act(&["config", key, value]).await;
        }
        let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
        let at = async || git(&dir, &["rev-parse", "HEAD"]).await.stdout.trim().to_string();
        write("a.txt", "one\n");
        act(&["add", "."]).await;
        act(&["commit", "-q", "-m", "first"]).await;
        let first = at().await;
        act(&["checkout", "-q", "-b", "side"]).await;
        act(&["commit", "-q", "--allow-empty", "-m", "side"]).await;
        let side = at().await;
        act(&["checkout", "-q", "main"]).await;
        write("a.txt", "two\n");
        write("new.txt", "new\n");
        act(&["add", "."]).await;
        act(&["commit", "-q", "-m", "second"]).await;
        let second = at().await;
        write("a.txt", "three\n");
        write("staged.txt", "s\n");
        act(&["add", "staged.txt"]).await;
        write("loose.txt", "l\n");
        Repo { dir, plain, first, second, side }
    }
}

type Shown = Result<String, NoAnswer>;
type Asked<'a> = Pin<Box<dyn Future<Output = Shown> + 'a>>;
type Ask = Box<dyn for<'a> Fn(&'a Answers, &'a Repo) -> Asked<'a>>;

/// One situation: the question's name, how it is put, and the answer as it has to read.
struct Row {
    question: &'static str,
    ask: Ask,
    truth: String,
}

macro_rules! row {
    ($rows:ident, $question:ident, |$a:ident, $r:ident| $ask:expr, $truth:expr) => {
        $rows.push(Row {
            question: stringify!($question),
            ask: Box::new(|$a, $r| {
                Box::pin(async move {
                    let _named = Answers::$question;
                    ($ask).await.map(|found| format!("{found:?}"))
                })
            }),
            truth: $truth,
        })
    };
}

const MISSING: &str = "1111111111111111111111111111111111111111";

fn table(r: &Repo) -> Vec<Row> {
    let mut rows = Vec::new();
    let (first, second) = (&r.first, &r.second);
    let shown = |v: &dyn std::fmt::Debug| format!("{v:?}");
    let common = git_path(&r.dir.join(".git"));
    let on = |branch: &str, sha: &str| Place::Branch { common: common.clone().into(), branch: branch.into(), sha: sha.into() };
    row!(rows, place, |a, r| a.place(&r.dir), shown(&on("refs/heads/main", second)));
    row!(rows, place, |a, r| a.place(&r.plain), shown(&Place::Nowhere));
    row!(rows, common_dir, |a, r| a.common_dir(&r.dir), shown(&Some(&common)));
    row!(rows, common_dir, |a, r| a.common_dir(&r.plain), shown(&None::<String>));
    row!(rows, top, |a, r| a.top(&r.dir), shown(&PathBuf::from(git_path(&r.dir))));
    row!(rows, in_work_tree, |a, r| a.in_work_tree(&r.dir), "true".into());
    row!(rows, head, |a, r| a.head(&r.dir), shown(second));
    row!(rows, tip, |a, r| a.tip(&r.dir, "refs/heads/side"), shown(&Some(&r.side)));
    row!(rows, tip, |a, r| a.tip(&r.dir, "refs/heads/gone"), shown(&None::<String>));
    row!(rows, contains, |a, r| a.contains(&r.dir, &r.second, &r.first), "true".into());
    row!(rows, contains, |a, r| a.contains(&r.dir, &r.second, &r.side), "false".into());
    row!(rows, are_commits, |a, r| a.are_commits(&r.dir, &[&r.first, &r.second]), "true".into());
    row!(rows, are_commits, |a, r| a.are_commits(&r.dir, &[&r.first, MISSING]), "false".into());
    row!(rows, object_types, |a, r| a.object_types(&r.dir, &[&r.first, MISSING]), shown(&[Some("commit"), None]));
    row!(rows, commit_of, |a, r| a.commit_of(&r.dir, "side"), shown(&Some(&r.side)));
    row!(rows, commit_of, |a, r| a.commit_of(&r.dir, "gone"), shown(&None::<String>));
    row!(rows, common_ancestor, |a, r| a.common_ancestor(&r.dir, &r.second, &r.side), shown(first));
    row!(rows, between, |a, r| a.between(&r.dir, &r.first, &r.second, 5), shown(&[second]));
    row!(
        rows,
        work_trees,
        |a, r| a.work_trees(&r.dir, true),
        shown(&[WorkTree { path: git_path(&r.dir), head: second.clone(), branch: Some("refs/heads/main".into()) }])
    );
    row!(rows, status, |a, r| a.status(&r.dir), shown(&Status(" M a.txt\0A  staged.txt\0?? loose.txt\0".into())));
    row!(rows, changed, |a, r| a.changed(&r.dir, &r.first, &r.second), shown(&["a.txt", "new.txt"]));
    row!(rows, gone, |a, r| a.gone(&r.dir, &r.second, &r.first), shown(&["new.txt"]));
    row!(rows, changed_on_the_way, |a, r| a.changed_on_the_way(&r.dir, &r.first, &r.second), shown(&["a.txt", "new.txt"]));
    row!(rows, touched, |a, r| a.touched(&r.dir, &r.first, &r.second), shown(&["a.txt", "new.txt"]));
    row!(rows, indexed, |a, r| a.indexed(&r.dir, "HEAD"), shown(&["staged.txt"]));
    row!(rows, unstaged, |a, r| a.unstaged(&r.dir), shown(&["a.txt"]));
    row!(rows, edited, |a, r| a.edited(&r.dir), shown(&["a.txt", "staged.txt"]));
    row!(rows, untracked, |a, r| a.untracked(&r.dir), shown(&["loose.txt"]));
    row!(rows, is_tracked, |a, r| a.is_tracked(&r.dir, "a.txt"), "true".into());
    row!(rows, is_tracked, |a, r| a.is_tracked(&r.dir, "loose.txt"), "false".into());
    row!(
        rows,
        patch,
        |a, r| async { Ok::<_, NoAnswer>(a.patch(&r.dir, &r.second, 8192).await?.map(|p| p.contains("+three"))) },
        shown(&Some(true))
    );
    row!(rows, patch, |a, r| a.patch(&r.dir, &r.second, 10), shown(&None::<String>));
    row!(rows, patch_of, |a, r| async { Ok::<_, NoAnswer>(a.patch_of(&r.dir, "a.txt").await?.contains("+three")) }, "true".into());
    row!(rows, line_counts, |a, r| a.line_counts(&r.dir), shown(&[(Some(1), Some(1), "a.txt"), (Some(1), Some(0), "staged.txt")]));
    row!(
        rows,
        kinds,
        |a, r| async { Ok::<_, NoAnswer>(a.kinds(&r.dir).await?.into_iter().collect::<BTreeSet<_>>()) },
        shown(&BTreeSet::from([("a.txt", "M"), ("staged.txt", "A")]))
    );
    row!(
        rows,
        raw_changes,
        |a, r| async { Ok::<_, NoAnswer>(a.raw_changes(&r.dir, &r.first, &r.second).await?.matches('\0').count()) },
        "4".into()
    );
    row!(
        rows,
        entry,
        |a, r| async { Ok::<_, NoAnswer>(a.entry(&r.dir, &r.second, "a.txt").await?.map(|e| (e.mode, e.kind))) },
        shown(&Some(("100644", "blob")))
    );
    row!(rows, entry, |a, r| a.entry(&r.dir, &r.first, "new.txt"), shown(&None::<Entry>));
    row!(rows, root, |a, r| a.root(&r.dir, &r.second), shown(&["a.txt", "new.txt"]));
    row!(rows, sizes, |a, r| async { Ok::<_, NoAnswer>(a.sizes(&r.dir, &r.second).await?.contains("\tnew.txt")) }, "true".into());
    row!(rows, content, |a, r| a.content(&r.dir, &r.second, "new.txt"), shown(&Some("new\n")));
    row!(rows, content, |a, r| a.content(&r.dir, &r.first, "new.txt"), shown(&None::<String>));
    row!(rows, setting, |a, r| a.setting(&r.dir, "core.autocrlf"), shown(&Some("false")));
    row!(rows, setting, |a, r| a.setting(&r.dir, "agentflagship.unset"), shown(&None::<String>));
    row!(rows, exclude_file, |a, r| a.exclude_file(&r.dir), shown(&r.dir.join(".git/info/exclude")));
    row!(
        rows,
        version,
        |a, r| async { Ok::<_, NoAnswer>(a.version(&r.dir).await?.starts_with(|c: char| c.is_ascii_digit())) },
        "true".into()
    );
    rows
}

/// As Git prints it: the real path, with forward slashes.
fn git_path(path: &Path) -> String {
    let real = std::fs::canonicalize(path).unwrap().to_string_lossy().into_owned();
    real.strip_prefix(r"\\?\").unwrap_or(&real).replace('\\', "/")
}

#[test]
fn every_question_is_in_the_table() {
    let source = include_str!("worktree_answers.rs");
    let asked: BTreeSet<&str> = source.split("    pub async fn ").skip(1).map(|rest| rest.split('(').next().unwrap()).collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let repo = runtime.block_on(Repo::new());
    let listed: BTreeSet<&str> = table(&repo).iter().map(|row| row.question).collect();
    assert!(asked.len() > 30, "{asked:?}");
    assert_eq!(listed, asked);
}

#[tokio::test]
async fn a_git_that_answers_is_believed() {
    let repo = Repo::new().await;
    for row in table(&repo) {
        for answers in [Answers::never_reused(), Answers::of_one_check(GIT_TIME_LIMIT)] {
            for _ in 0..2 {
                assert_eq!((row.ask)(&answers, &repo).await.as_deref(), Ok(row.truth.as_str()), "{}", row.question);
            }
        }
    }
}

// Whichever of its commands ends without an answer, the question has none, or the same as ever from the others.
#[tokio::test]
async fn no_other_end_of_git_is_ever_an_answer() {
    let repo = Repo::new().await;
    for row in table(&repo) {
        let answers = Answers::never_reused();
        let (_, commands) = started::during((row.ask)(&answers, &repo)).await;
        assert!(!commands.is_empty(), "{}", row.question);
        // What the real one prints, too: its exit code still makes it no answer.
        for printed in ["", "true\n", "1111111111111111111111111111111111111111\n"] {
            for (end, ended, ..) in ENDS {
                let failed = Git { stdout: printed.into(), ..staged::end(end) };
                let inside = [repo.dir.to_path_buf(), repo.plain.to_path_buf()];
                let ours = move |cwd: &Path| inside.iter().any(|d| cwd.starts_with(d));
                let all = stage(failed.clone(), {
                    let ours = ours.clone();
                    move |cwd, _| ours(cwd)
                });
                let got = (row.ask)(&answers, &repo).await;
                drop(all);
                // No `.git` anywhere is seen on the disk, and Git ended by itself.
                let on_disk = ended == Ended::Exited
                    && ["None", "Nowhere"].contains(&row.truth.as_str())
                    && ["place", "common_dir"].contains(&row.question);
                match got {
                    Err(silent) => assert_eq!((silent.ended, on_disk), (ended, false), "{}: {end}", row.question),
                    Ok(got) => assert!(on_disk && got == row.truth, "{}: {end}: {got}", row.question),
                }
                for n in 0..commands.len() {
                    let (seen, ours) = (AtomicUsize::new(0), ours.clone());
                    let one = stage(failed.clone(), move |cwd, _| ours(cwd) && seen.fetch_add(1, Ordering::SeqCst) == n);
                    let got = (row.ask)(&answers, &repo).await;
                    drop(one);
                    assert!(got.is_err() || got.as_deref() == Ok(row.truth.as_str()), "{}: {end} at command {n}: {got:?}", row.question);
                }
            }
        }
    }
}

// Exit 0 with something no question has for an answer.
#[tokio::test]
async fn what_cannot_be_read_is_no_answer() {
    let repo = Repo::new().await;
    let free = [
        "status",
        "changed",
        "gone",
        "changed_on_the_way",
        "touched",
        "indexed",
        "unstaged",
        "edited",
        "untracked",
        "patch",
        "patch_of",
        "raw_changes",
        "root",
        "sizes",
        "setting",
        "exclude_file",
    ];
    for row in table(&repo).into_iter().filter(|row| !free.contains(&row.question)) {
        let garbled = Git { ok: true, ended: Ended::Exited, code: Some(0), stdout: "?!\n".into(), stderr: String::new() };
        let dirs = [repo.dir.to_path_buf(), repo.plain.to_path_buf()];
        let _rule = stage(garbled, move |cwd, _| dirs.iter().any(|d| cwd.starts_with(d)));
        let got = (row.ask)(&Answers::never_reused(), &repo).await;
        assert!(got.is_err(), "{}: {got:?}", row.question);
    }
}

#[tokio::test]
async fn a_folder_is_placed_by_what_is_printed() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    let act = async |args: &[&str]| assert!(git(&repo.dir, args).await.ok, "{args:?}");
    act(&["checkout", "-q", "--detach"]).await;
    assert_eq!(answers.place(&repo.dir).await, Ok(Place::Detached { sha: repo.second.clone() }));
    // A tag with that name is not in the way.
    act(&["checkout", "-q", "main"]).await;
    let on_main = answers.place(&repo.dir).await.unwrap();
    assert!(matches!(&on_main, Place::Branch { branch, .. } if branch == "refs/heads/main"), "{on_main:?}");
    act(&["update-ref", "refs/tags/HEAD", &repo.first]).await;
    assert_eq!(answers.place(&repo.dir).await, Ok(on_main));
    act(&["update-ref", "-d", "refs/tags/HEAD"]).await;
    act(&["symbolic-ref", "HEAD", "refs/heads/empty"]).await;
    assert_eq!(answers.place(&repo.dir).await, Ok(Place::Unborn));
    // Nothing that Git trips over is "no repository".
    let head = repo.dir.join(".git/HEAD");
    std::fs::write(&head, "nonsense\n").unwrap();
    assert_eq!(answers.place(&repo.dir).await.unwrap_err().ended, Ended::Exited);
    std::fs::remove_file(&head).unwrap();
    assert!(answers.place(&repo.dir).await.is_err() && answers.common_dir(&repo.dir).await.is_err());
    let bare = test_dir("answers-bare");
    assert!(git(&bare, &["init", "-q", "--bare", "-b", "main"]).await.ok);
    assert!(answers.place(&bare).await.is_err());
}

// Git leaves out a branch it cannot read, says so on the side and exits with 0.
#[tokio::test]
async fn a_branch_git_cannot_read_is_not_a_branch_that_is_gone() {
    let repo = Repo::new().await;
    std::fs::write(repo.dir.join(".git/refs/heads/side"), "nonsense\n").unwrap();
    let got = Answers::never_reused().tip(&repo.dir, "refs/heads/side").await;
    assert!(got.as_ref().is_err_and(|e| !e.words.is_empty()), "{got:?}");
    // What is below a name is not the name.
    let repo = Repo::new().await;
    assert!(git(&repo.dir, &["branch", "deep/er"]).await.ok);
    assert_eq!(Answers::never_reused().tip(&repo.dir, "refs/heads/deep").await, Ok(None));
}

#[test]
fn a_reason_names_git_s_own_words() {
    let silent = |ended, words: &str| NoAnswer { ended, words: words.into() }.told();
    assert_eq!(silent(Ended::Exited, "fatal: detected dubious ownership\nTo add"), "git 报告了错误（fatal: detected dubious ownership）");
    assert_eq!(silent(Ended::Exited, ""), "git 报告了错误");
    assert_eq!(silent(Ended::TimedOut, "half a word"), "git 没有及时回应");
}
