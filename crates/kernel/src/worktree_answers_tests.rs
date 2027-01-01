//! Every question of `worktree_answers.rs`: what it answers in a real repository, that no way for a Git to end
//! without an answer is ever taken for one, and that a "no" beside a complaint is none. The rows here are compared
//! with the source and with the table at its top, so a new question or a new "no" fails here.

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::staged::{self, ENDS, asked_in, complain, stage};
use super::*;
use crate::util::{NoEntry, NoRight, TestDir, test_dir};
use crate::worktree::{git, git_with_env, started};

#[path = "worktree_gate_tests.rs"]
mod gate_tests;

/// A project on `main`: `first`, then `second`, which adds `new.txt` and changes `a.txt`; `side` leaves from
/// `first`. In the folder `a.txt` is edited, `staged.txt` is added and `loose.txt` is unknown to Git. `clean` has
/// one commit without a file, `unborn` none, and `plain` is no repository.
struct Repo {
    dir: TestDir,
    plain: TestDir,
    clean: TestDir,
    unborn: TestDir,
    first: String,
    second: String,
    side: String,
    /// What `second` holds: no commit.
    tree: String,
}

impl Repo {
    async fn new() -> Repo {
        let (dir, plain) = (test_dir("answers"), test_dir("answers-plain"));
        let (clean, unborn) = (test_dir("answers-clean"), test_dir("answers-unborn"));
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
        let empty = [&who[..], &["commit", "-q", "--allow-empty", "-m", "empty"]].concat();
        for (dir, args) in [(&clean, &["init", "-q", "-b", "main"][..]), (&clean, &empty), (&unborn, &["init", "-q", "-b", "main"])] {
            assert!(git(dir, args).await.ok, "{args:?}");
        }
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
        let tree = git(&dir, &["rev-parse", "HEAD^{tree}"]).await.stdout.trim().to_string();
        write("a.txt", "three\n");
        write("staged.txt", "s\n");
        act(&["add", "staged.txt"]).await;
        write("loose.txt", "l\n");
        // Without touching the folder.
        let kept = git(&dir, &["stash", "create"]).await.stdout.trim().to_string();
        act(&["stash", "store", "-m", "kept", &kept]).await;
        Repo { dir, plain, clean, unborn, first, second, side, tree }
    }

    fn holds(&self) -> impl Fn(&Path) -> bool + Clone + Send + Sync + use<> {
        let dirs = [&self.dir, &self.plain, &self.clean, &self.unborn].map(|d| d.to_path_buf());
        move |cwd| dirs.iter().any(|d| cwd.starts_with(d))
    }
}

type Shown = Result<String, NoAnswer>;
type Asked<'a> = Pin<Box<dyn Future<Output = Shown> + 'a>>;
type Ask = Box<dyn for<'a> Fn(&'a Answers, &'a Repo) -> Asked<'a>>;

/// One situation: the question's name, how it is put, and the answer as it has to read.
struct Row {
    question: &'static str,
    /// The "no" of the table at the top of `worktree_answers.rs` this one is; empty when it is none.
    no: &'static str,
    ask: Ask,
    truth: String,
}

macro_rules! row {
    ($rows:ident, $question:ident, |$a:ident, $r:ident| $ask:expr, $truth:expr) => {
        row!($rows, $question, "", |$a, $r| $ask, $truth)
    };
    ($rows:ident, $question:ident, $no:literal, |$a:ident, $r:ident| $ask:expr, $truth:expr) => {
        $rows.push(Row {
            question: stringify!($question),
            no: $no,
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
    row!(rows, place, "in no repository", |a, r| a.place(&r.plain), shown(&Place::Nowhere));
    row!(rows, common_dir, |a, r| a.common_dir(&r.dir), shown(&Some(&common)));
    row!(rows, common_dir, "in no repository", |a, r| a.common_dir(&r.plain), shown(&None::<String>));
    row!(rows, top, |a, r| a.top(&r.dir), shown(&PathBuf::from(git_path(&r.dir))));
    row!(rows, in_work_tree, |a, r| a.in_work_tree(&r.dir), "true".into());
    row!(rows, head, |a, r| a.head(&r.dir), shown(second));
    row!(rows, can_say_no, "no such object", |a, r| a.can_say_no(&r.dir), "()".into());
    row!(rows, tip, |a, r| a.tip(&r.dir, "refs/heads/side"), shown(&Some(&r.side)));
    row!(rows, tip, "no such branch", |a, r| a.tip(&r.dir, "refs/heads/gone"), shown(&None::<String>));
    row!(rows, contains, |a, r| a.contains(&r.dir, &r.second, &r.first), "true".into());
    row!(rows, contains, "not below", |a, r| a.contains(&r.dir, &r.second, &r.side), "false".into());
    row!(rows, are_commits, |a, r| a.are_commits(&r.dir, &[&r.first, &r.second]), "true".into());
    row!(rows, are_commits, "not all are commits", |a, r| a.are_commits(&r.dir, &[&r.first, &r.tree]), "false".into());
    row!(rows, commit_of, |a, r| a.commit_of(&r.dir, "side"), shown(&Some(&r.side)));
    row!(rows, commit_of, "no such commit", |a, r| a.commit_of(&r.dir, "gone"), shown(&None::<String>));
    row!(rows, commit_of, "no such commit", |a, r| a.commit_of(&r.dir, &r.tree), shown(&None::<String>));
    row!(rows, common_ancestor, |a, r| a.common_ancestor(&r.dir, &r.second, &r.side), shown(first));
    row!(rows, between, |a, r| a.between(&r.dir, &r.first, &r.second, 5), shown(&[second]));
    row!(
        rows,
        work_tree,
        |a, r| a.work_tree(&r.dir, &|t| t.branch.as_deref() == Some("refs/heads/main")),
        shown(&Some(WorkTree { path: git_path(&r.dir), head: second.clone(), branch: Some("refs/heads/main".into()) }))
    );
    row!(rows, work_tree, "not registered", |a, r| a.work_tree(&r.dir, &|_| false), shown(&None::<WorkTree>));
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
    row!(rows, is_tracked, "not in the index", |a, r| a.is_tracked(&r.dir, "loose.txt"), "false".into());
    row!(
        rows,
        patch,
        |a, r| async { Ok::<_, NoAnswer>(a.patch(&r.dir, &r.second, 8192).await?.map(|p| p.contains("+three"))) },
        shown(&Some(true))
    );
    row!(rows, patch, |a, r| a.patch(&r.dir, &r.second, 10), shown(&None::<String>));
    row!(rows, patch_of, |a, r| async { Ok::<_, NoAnswer>(a.patch_of(&r.dir, "a.txt").await?.contains("+three")) }, "true".into());
    row!(
        rows,
        patch_of_from,
        |a, r| async { Ok::<_, NoAnswer>(a.patch_of_from(&r.dir, &r.first, "a.txt").await?.contains("+three")) },
        "true".into()
    );
    row!(rows, line_counts, |a, r| a.line_counts(&r.dir), shown(&[(Some(1), Some(1), "a.txt"), (Some(1), Some(0), "staged.txt")]));
    row!(
        rows,
        line_counts_from,
        |a, r| a.line_counts_from(&r.dir, &r.first),
        shown(&[(Some(1), Some(1), "a.txt"), (Some(1), Some(0), "new.txt"), (Some(1), Some(0), "staged.txt")])
    );
    row!(
        rows,
        kinds,
        |a, r| async { Ok::<_, NoAnswer>(a.kinds(&r.dir).await?.into_iter().collect::<BTreeSet<_>>()) },
        shown(&BTreeSet::from([("a.txt", "M"), ("staged.txt", "A")]))
    );
    row!(
        rows,
        kinds_from,
        |a, r| async { Ok::<_, NoAnswer>(a.kinds_from(&r.dir, &r.first).await?.into_iter().collect::<BTreeSet<_>>()) },
        shown(&BTreeSet::from([("a.txt", "M"), ("new.txt", "A"), ("staged.txt", "A")]))
    );
    row!(rows, hash_object, |a, r| a.hash_object(&r.dir, "a.txt", b"one\n"), shown(&"5626abf0f72e58d7a153368ba57db4c673c0e171"));
    row!(
        rows,
        stashes,
        |a, r| async { Ok::<_, NoAnswer>(a.stashes(&r.dir).await?.into_iter().map(|(_, said)| said).collect::<Vec<_>>()) },
        shown(&[format!("WIP on main: {} second", &second[..7])])
    );
    row!(rows, refs_under, |a, r| a.refs_under(&r.dir, "refs/heads/side"), shown(&["refs/heads/side"]));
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
    row!(rows, entry, "nothing at that path", |a, r| a.entry(&r.dir, &r.first, "new.txt"), shown(&None::<Entry>));
    row!(rows, root, |a, r| a.root(&r.dir, &r.second), shown(&["a.txt", "new.txt"]));
    row!(rows, sizes, |a, r| async { Ok::<_, NoAnswer>(a.sizes(&r.dir, &r.second).await?.contains("\tnew.txt")) }, "true".into());
    row!(rows, content, |a, r| a.content(&r.dir, &r.second, "new.txt"), shown(&Some("new\n")));
    row!(rows, content, "no such file", |a, r| a.content(&r.dir, &r.first, "new.txt"), shown(&None::<String>));
    row!(rows, setting, |a, r| a.setting(&r.dir, "core.autocrlf"), shown(&Some("false")));
    row!(rows, setting, "not set", |a, r| a.setting(&r.dir, "agentflagship.unset"), shown(&None::<String>));
    row!(rows, exclude_file, |a, r| a.exclude_file(&r.dir), shown(&r.dir.join(".git/info/exclude")));
    row!(
        rows,
        version,
        |a, r| async { Ok::<_, NoAnswer>(a.version(&r.dir).await?.starts_with(|c: char| c.is_ascii_digit())) },
        "true".into()
    );
    // Nothing there, and each says so.
    row!(rows, place, "no commit yet", |a, r| a.place(&r.unborn), shown(&Place::Unborn));
    row!(rows, in_work_tree, "not in a work tree", |a, r| async { a.in_work_tree(&r.dir.join(".git")).await }, "false".into());
    row!(rows, between, "no commit between", |a, r| a.between(&r.dir, &r.second, &r.first, 5), shown(&[""; 0]));
    row!(rows, status, "nothing to commit", |a, r| a.status(&r.clean), shown(&Status(String::new())));
    row!(rows, changed, "no such file", |a, r| a.changed(&r.dir, &r.first, &r.side), shown(&[""; 0]));
    row!(rows, gone, "no such file", |a, r| a.gone(&r.dir, &r.first, &r.second), shown(&[""; 0]));
    row!(rows, changed_on_the_way, "no such file", |a, r| a.changed_on_the_way(&r.dir, &r.first, &r.side), shown(&[""; 0]));
    row!(rows, touched, "no such file", |a, r| a.touched(&r.dir, &r.first, &r.side), shown(&[""; 0]));
    row!(rows, indexed, "no such file", |a, r| a.indexed(&r.clean, "HEAD"), shown(&[""; 0]));
    row!(rows, unstaged, "no such file", |a, r| a.unstaged(&r.clean), shown(&[""; 0]));
    row!(rows, edited, "no such file", |a, r| a.edited(&r.clean), shown(&[""; 0]));
    row!(rows, untracked, "no such file", |a, r| a.untracked(&r.clean), shown(&[""; 0]));
    row!(rows, patch, "no difference", |a, r| a.patch(&r.clean, "HEAD", 10), shown(&Some("")));
    row!(rows, patch_of, "no difference", |a, r| a.patch_of(&r.clean, "a.txt"), shown(&""));
    row!(rows, patch_of_from, "no difference", |a, r| a.patch_of_from(&r.clean, "HEAD", "a.txt"), shown(&""));
    row!(rows, line_counts, "no such file", |a, r| a.line_counts(&r.clean), shown(&[""; 0]));
    row!(rows, line_counts_from, "no such file", |a, r| a.line_counts_from(&r.clean, "HEAD"), shown(&[""; 0]));
    row!(rows, kinds, "no such file", |a, r| a.kinds(&r.clean), "{}".into());
    row!(rows, kinds_from, "no such file", |a, r| a.kinds_from(&r.clean, "HEAD"), "{}".into());
    row!(rows, refs_under, "no such ref", |a, r| a.refs_under(&r.dir, "refs/heads/gone/"), shown(&[""; 0]));
    row!(rows, raw_changes, "no difference", |a, r| a.raw_changes(&r.dir, &r.first, &r.side), shown(&""));
    row!(rows, root, "an empty commit", |a, r| a.root(&r.clean, "HEAD"), shown(&[""; 0]));
    row!(rows, sizes, "an empty commit", |a, r| a.sizes(&r.clean, "HEAD"), shown(&""));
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
    // Every "no" of the table is put to the proof, and none is given that has no sign there.
    let cells =
        |line: &'static str| line.strip_prefix("//! | `").map(|l| l.split('|').map(|c| c.trim().trim_matches('`')).collect::<Vec<_>>());
    let signs: Vec<Vec<&str>> = source.lines().filter_map(cells).collect();
    assert!(signs.iter().all(|row| row.len() == 6 && ["a", "b", "c"].contains(&row[2]) && !row[4].is_empty()), "{signs:?}");
    let documented: BTreeSet<(&str, &str)> = signs.iter().map(|row| (row[0], row[1])).collect();
    let proved: BTreeSet<(&str, &str)> = table(&repo).iter().filter(|r| !r.no.is_empty()).map(|r| (r.question, r.no)).collect();
    assert_eq!(proved, documented);
    // The sign that is written there is what Git does print.
    for row in table(&repo).iter().filter(|r| !r.no.is_empty() && r.no != "in no repository") {
        let sign = signs.iter().find(|s| (s[0], s[1]) == (row.question, row.no)).unwrap()[3];
        let sign = if sign == "as for `entry" { "nothing at all, and `<commit>:<file> missing`" } else { sign };
        let (_, asked) = runtime.block_on(started::during((row.ask)(&Answers::never_reused(), &repo)));
        // Asked by its input, which is not kept: those are looked at below.
        let with_input = asked.iter().any(|(_, args)| args[0] == "cat-file");
        let printed: Vec<String> = (asked.iter().filter(|(_, args)| args[0] != "cat-file"))
            .map(|(cwd, args)| runtime.block_on(git(cwd, &args.iter().map(String::as_str).collect::<Vec<_>>())).stdout)
            .collect();
        let words = sign.trim_start_matches('`').split('`').next().unwrap();
        let there = match sign {
            _ if sign.starts_with("nothing at all") || sign.starts_with("no line") => printed.contains(&String::new()),
            _ if sign.starts_with("the empty line") => printed.contains(&"\n".to_string()),
            _ if sign.starts_with("the line of the branch") => printed.iter().any(|p| behind_branch(p) == Some("")),
            _ if sign.starts_with("a list that begins") => {
                printed.iter().any(|p| p.starts_with(&format!("worktree {}\0", git_path(&repo.dir))))
            }
            _ if sign.starts_with("another id") || words.starts_with('<') => with_input,
            _ => printed.iter().any(|p| p.lines().any(|l| l == words)),
        };
        assert!(there, "{}: {sign}: {printed:?}", row.question);
        assert_eq!(sign.contains(" missing"), with_input && row.question != "are_commits", "{}: {sign}", row.question);
    }
    // The others can say no "no".
    let only: BTreeSet<&str> = asked.difference(&documented.iter().map(|d| d.0).collect()).copied().collect();
    assert_eq!(only, BTreeSet::from(["common_ancestor", "exclude_file", "hash_object", "head", "stashes", "top", "version"]));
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
                let ours = repo.holds();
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
        "patch_of_from",
        "raw_changes",
        "root",
        "sizes",
        "setting",
        "exclude_file",
    ];
    for row in table(&repo).into_iter().filter(|row| !free.contains(&row.question)) {
        let garbled = Git { ok: true, ended: Ended::Exited, code: Some(0), stdout: "?!\n".into(), stderr: String::new() };
        let ours = repo.holds();
        let _rule = stage(garbled, move |cwd, _| ours(cwd));
        let got = (row.ask)(&Answers::never_reused(), &repo).await;
        assert!(got.is_err(), "{}: {got:?}", row.question);
    }
}

// Exit 0, the usual output, and a complaint beside it: enough for a "yes", not for a "no".
#[tokio::test]
async fn a_no_beside_a_complaint_is_no_answer_and_a_yes_is_one() {
    let repo = Repo::new().await;
    for row in table(&repo) {
        // The disk says it, whatever Git does.
        let on_disk = row.no == "in no repository";
        let ours = repo.holds();
        let about_it = complain("error: object file is empty\n", move |cwd, args| ours(cwd) && !args.contains(&"--git-dir"));
        let got = (row.ask)(&Answers::never_reused(), &repo).await;
        drop(about_it);
        if row.no.is_empty() || on_disk {
            assert_eq!(got.as_deref(), Ok(row.truth.as_str()), "{}", row.question);
        } else {
            let silent = got.expect_err(row.question);
            assert!(silent.ended == Ended::Exited && silent.words.contains("object file is empty"), "{}: {silent:?}", row.question);
        }
    }
}

// The user's own settings make Git warn at every command. The children read them, and nothing is different.
#[tokio::test]
async fn a_setting_that_makes_git_warn_every_time_changes_no_answer() {
    let repo = Repo::new().await;
    let settings = repo.plain.join("settings");
    std::fs::write(&settings, "[core]\n\tfsyncMethod = no-such-method\n[agentflagship]\n\tseen = yes\n").unwrap();
    let settings = settings.to_string_lossy().into_owned();
    let env = || git_env(&[("GIT_CONFIG_GLOBAL", settings.as_str())]);
    let answers = Answers::with(env(), vec![], GIT_TIME_LIMIT);
    assert_eq!(answers.setting(&repo.dir, "agentflagship.seen").await, Ok(Some("yes".into())), "the settings are not read");
    let plain = answers.raw(&repo.clean, &STATUS, None).await;
    assert!(plain.ok && plain.stderr.contains("fsyncMethod"), "it does not warn: {plain:?}");
    for row in table(&repo) {
        assert_eq!((row.ask)(&answers, &repo).await.as_deref(), Ok(row.truth.as_str()), "{} {}", row.question, row.no);
    }
    // What it says beside that warning still counts.
    let _more = complain("error: object file is empty\n", asked_in(&repo.clean, &["status"]));
    let silent = answers.status(&repo.clean).await.unwrap_err();
    assert_eq!(silent.words, "error: object file is empty");
}

// The file of the branch is damaged: Git calls that "(initial)" too, and exits with 0.
#[tokio::test]
async fn a_damaged_branch_is_not_a_project_without_a_commit() {
    let repo = Repo::new().await;
    let (answers, branch) = (Answers::never_reused(), repo.dir.join(".git/refs/heads/main"));
    let zeros = "0".repeat(40) + "\n";
    for damage in ["", "\n", zeros.as_str(), "nonsense\n", "0123\n"] {
        std::fs::write(&branch, damage).unwrap();
        let got = answers.place(&repo.dir).await;
        assert!(got.as_ref().is_err_and(|e| e.ended == Ended::Exited), "{damage:?}: {got:?}");
        let got = answers.status(&repo.dir).await;
        assert!(got.is_err(), "{damage:?}: {got:?}");
        let got = answers.commit_of(&repo.dir, "main").await;
        assert!(got.is_err(), "{damage:?}: {got:?}");
    }
}

// The commit is recorded and cannot be read: Git prints "missing", complains and exits with 0.
#[tokio::test]
async fn a_commit_that_cannot_be_read_is_not_one_that_is_missing() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    let file = repo.dir.join(".git/objects").join(&repo.side[..2]).join(&repo.side[2..]);
    // Git writes them read-only.
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, "").unwrap();
    let side = repo.side.as_str();
    let printed = answers.raw(&repo.dir, &["cat-file", "--batch-check=%(objecttype)"], Some(format!("{side}\n").as_bytes())).await;
    assert_eq!((printed.ok, printed.stdout.trim()), (true, format!("{side} missing").as_str()), "{printed:?}");
    let by_name = answers.commit_of(&repo.dir, "side").await;
    assert!(by_name.as_ref().is_err_and(|e| e.ended == Ended::Exited && !e.words.is_empty()), "{by_name:?}");
    // An id is one the kernel has seen here. It is never told as one that was not, with a complaint or without.
    // Nor is a remark about the settings of the computer given for what Git said.
    let odd = repo.plain.join("odd");
    std::fs::write(&odd, "[core]\n\tfsyncMethod = no-such-method\n").unwrap();
    let warned = Answers::never_reused().under(&odd);
    for (answers, id, words) in
        [(&answers, side, "error: "), (&answers, MISSING, "fatal: "), (&warned, side, "error: "), (&warned, MISSING, "fatal: ")]
    {
        for got in
            [answers.are_commits(&repo.dir, &[&repo.first, id]).await.map(|_| ()), answers.commit_of(&repo.dir, id).await.map(|_| ())]
        {
            let silent = got.unwrap_err();
            assert_eq!(silent.ended, Ended::Lost);
            let told = silent.told();
            assert!(told.starts_with(&format!("提交 {} 以前在这个项目里，现在 git 找不到了（git 的原话：{words}", &id[..12])), "{told}");
        }
    }
}

/// What a test does to the objects of a repository.
#[derive(Clone, Copy, Debug)]
enum Damage {
    /// They are in one pack, and its index may not be read: Git finds none of them and says nothing.
    Index,
    /// They are borrowed from another folder, which is gone: Git says so at every command.
    LenderGone,
    /// As above, and the file that names the folder may not be read.
    LenderUnread,
}

/// The objects of `dir` cannot be found until this is dropped. With `head`, those of the commit it is at still can.
async fn lose(dir: &Path, damage: Damage, head: bool) -> Option<NoRight> {
    let objects = dir.join(".git/objects");
    let loose = |id: &str| objects.join(&id[..2]).join(&id[2..]);
    let listed = git(dir, &["rev-list", "--objects", "--no-walk", "HEAD"]).await.stdout;
    let of_head: Vec<PathBuf> = listed.lines().map(|l| loose(l.split(' ').next().unwrap())).collect();
    let kept: Vec<(PathBuf, Vec<u8>)> = of_head.into_iter().map(|p| (p.clone(), std::fs::read(&p).unwrap())).collect();
    let mut denied = None;
    if let Damage::Index = damage {
        assert!(git(dir, &["repack", "-a", "-d", "-q"]).await.ok);
    } else {
        std::fs::rename(&objects, dir.join(".git/lent")).unwrap();
        std::fs::create_dir_all(objects.join("info")).unwrap();
        std::fs::write(objects.join("info/alternates"), git_path(&dir.join(".git/lent")) + "\n").unwrap();
    }
    if head {
        for (path, bytes) in kept.iter().filter(|(path, _)| !path.exists()) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }
    assert!(git(dir, &["fsck", "--connectivity-only"]).await.ok, "{damage:?}: broken before it is damaged");
    match damage {
        Damage::Index => {
            let packs = std::fs::read_dir(objects.join("pack")).unwrap().map(|e| e.unwrap().path());
            let index: Vec<PathBuf> = packs.filter(|p| p.extension().is_some_and(|e| e == "idx")).collect();
            assert_eq!(index.len(), 1);
            denied = Some(NoRight::new(&index[0]));
        }
        Damage::LenderGone => std::fs::rename(dir.join(".git/lent"), dir.join(".git/away")).unwrap(),
        Damage::LenderUnread => denied = Some(NoRight::new(&objects.join("info/alternates"))),
    }
    denied
}

// The rule of the table, whatever Git says or does not say: with objects that cannot be found, an answer is the true
// one or there is none.
#[tokio::test]
async fn no_question_is_answered_wrongly_when_objects_cannot_be_found() {
    for damage in [Damage::Index, Damage::LenderGone, Damage::LenderUnread] {
        for head in [false, true] {
            let repo = Repo::new().await;
            let warns = repo.plain.join("warns");
            std::fs::write(&warns, "[core]\n\tfsyncMethod = no-such-method\n").unwrap();
            let _denied = (lose(&repo.dir, damage, head).await, lose(&repo.clean, damage, head).await);
            for answers in [Answers::never_reused(), Answers::never_reused().under(&warns)] {
                let mut none = BTreeSet::new();
                for row in table(&repo) {
                    match (row.ask)(&answers, &repo).await {
                        Ok(got) => assert_eq!(got, row.truth, "{damage:?}, head {head}: {} {}", row.question, row.no),
                        Err(_) => _ = none.insert(row.question),
                    }
                }
                // The scene is what it is meant to be. Without the commit that is a witness, no name is "not there".
                let lost = ["contains", "are_commits", "between", "changed", "common_ancestor"];
                assert!(lost.iter().all(|q| none.contains(q)), "{damage:?}, head {head}: {none:?}");
                for (question, got) in [
                    ("tip", answers.tip(&repo.dir, "refs/heads/gone").await.map(|_| ())),
                    ("commit_of", answers.commit_of(&repo.dir, "gone").await.map(|_| ())),
                    ("is_tracked", answers.is_tracked(&repo.dir, "loose.txt").await.map(|_| ())),
                    ("head", answers.head(&repo.dir).await.map(|_| ())),
                ] {
                    // Nor with one: the disk shows that not everything can be read.
                    let answered = head && question == "head";
                    assert_eq!(got.is_ok(), answered, "{damage:?}, head {head}: {question}: {got:?}");
                }
                for id in [&repo.first, &repo.side] {
                    let got = answers.are_commits(&repo.dir, &[id]).await;
                    assert!(got.as_ref().is_err_and(|e| e.ended == Ended::Lost), "{damage:?}, head {head}: {got:?}");
                }
            }
        }
    }
}

// The file with the settings is not the only thing Git says every time: one line is only taken away for the same one.
#[tokio::test]
async fn a_complaint_is_only_known_by_the_whole_line() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    let every_time = |args: &[&str]| args.contains(&"--git-dir");
    for (always, beside) in [
        ("warning: one thing\n", "warning: another thing\n"),
        ("warning: one thing\n", "warning: one thing and more\n"),
        ("warning: one thing and more\n", "warning: one thing\n"),
    ] {
        let ours = repo.holds();
        let _always = complain(always, move |cwd, args| ours(cwd) && every_time(args));
        let _beside = complain(beside, asked_in(&repo.clean, &["status"]));
        let silent = answers.status(&repo.clean).await.expect_err(beside);
        assert_eq!(silent.words, beside.trim());
        let _same = complain(beside, asked_in(&repo.clean, &["--git-dir"]));
        assert_eq!(answers.status(&repo.clean).await, Ok(Status(String::new())));
    }
    // Not asked what it always says, nothing is taken away.
    for (end, ..) in ENDS {
        let _beside = complain("warning: one thing\n", asked_in(&repo.clean, &["status"]));
        let _silent = stage(staged::end(end), asked_in(&repo.clean, &["--git-dir"]));
        assert!(answers.status(&repo.clean).await.is_err(), "{end}");
    }
}

// Some answers take more than one command. What Git complains of beside any one of them counts.
#[tokio::test]
async fn a_complaint_beside_the_second_command_counts_too() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    for (dir, words) in [
        (&repo.dir, &["merge-base"][..]),
        (&repo.unborn, &["--porcelain=v2"]),
        (&repo.unborn, &["for-each-ref"]),
        (&repo.unborn, &["cat-file"]),
        (&repo.unborn, &["--reflog"]),
    ] {
        let _beside = complain("error: object file is empty\n", asked_in(dir, words));
        let got = match words[0] {
            "merge-base" => answers.contains(dir, &repo.second, &repo.side).await.map(|_| ()),
            _ => answers.place(dir).await.map(|_| ()),
        };
        let silent = got.expect_err(words[0]);
        assert_eq!(silent.words, "error: object file is empty", "{words:?}");
    }
}

// A tag and a remote branch are names too; one Git cannot read is not one that is not there.
#[tokio::test]
async fn a_name_of_any_kind_that_cannot_be_read_is_not_missing() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    for kind in ["heads", "tags", "remotes"] {
        assert_eq!(answers.commit_of(&repo.dir, "v1").await, Ok(None), "{kind}");
        let file = repo.dir.join(".git/refs").join(kind).join("v1");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "0".repeat(40) + "\n").unwrap();
        let got = answers.commit_of(&repo.dir, "v1").await;
        assert!(got.is_err(), "{kind}: {got:?}");
        std::fs::remove_file(&file).unwrap();
    }
}

#[test]
fn a_folder_the_disk_does_not_tell_of_is_unread() {
    use crate::worktree::{NoStart, can_look};
    // No system has an answer for such a name; it is not one that is gone.
    assert_eq!(can_look(Path::new("a\0b")), Err(NoStart::Unread));
    assert_eq!(can_look(&test_dir("can-look").join("gone")), Err(NoStart::Gone));
}

// The second look: a list that leaves something out without a word is caught by the object itself.
#[tokio::test]
async fn a_list_that_leaves_something_out_is_no_answer() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    let empty = |words: &[&str]| {
        let nothing = Git { ok: true, ended: Ended::Exited, code: Some(0), stdout: String::new(), stderr: String::new() };
        stage(nothing, asked_in(&repo.dir, words))
    };
    {
        let _rule = empty(&["for-each-ref"]);
        assert!(answers.tip(&repo.dir, "refs/heads/side").await.is_err());
        assert!(answers.commit_of(&repo.dir, "side").await.is_ok());
    }
    {
        let _rule = empty(&["ls-tree"]);
        assert!(answers.entry(&repo.dir, &repo.second, "a.txt").await.is_err());
        assert!(answers.content(&repo.dir, &repo.second, "a.txt").await.is_err());
        // The commit that was asked about has to be there, not just the one the folder is at.
        assert!(answers.entry(&repo.dir, MISSING, "no-such").await.is_err());
    }
    {
        let _rule = empty(&["ls-files"]);
        assert!(answers.is_tracked(&repo.dir, "a.txt").await.is_err());
    }
    {
        let _rule = empty(&["merge-base"]);
        assert!(answers.common_ancestor(&repo.dir, &repo.first, &repo.second).await.is_err());
        assert!(answers.contains(&repo.dir, &repo.second, &repo.side).await.is_err());
    }
    // "No commit yet" of a branch that has one.
    let ours = repo.holds();
    let _place = stage(staged::end("exit 128, silent"), move |cwd, args| ours(cwd) && args.contains(&"--symbolic-full-name"));
    let printed = "# branch.oid (initial)\n# branch.head main\n".to_string();
    let initial = Git { ok: true, ended: Ended::Exited, code: Some(0), stdout: printed, stderr: String::new() };
    let _status = stage(initial, asked_in(&repo.dir, &["--porcelain=v2"]));
    let got = answers.place(&repo.dir).await;
    assert!(got.is_err(), "{got:?}");
}

// Both commits are there, and one between them is not: Git counts "1" without a word, as if one was not below.
#[tokio::test]
async fn a_history_with_a_hole_does_not_say_what_is_below() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    let act = async |args: &[&str]| assert!(git(&repo.dir, args).await.ok, "{args:?}");
    act(&["commit", "-q", "--allow-empty", "-m", "third"]).await;
    let top = answers.head(&repo.dir).await.unwrap();
    assert_eq!(answers.contains(&repo.dir, &top, &repo.first).await, Ok(true));
    std::fs::remove_file(repo.dir.join(".git/objects").join(&repo.second[..2]).join(&repo.second[2..])).unwrap();
    let count = ["rev-list", "--count", "--max-count=1", &repo.first, &format!("^{top}"), "--"];
    // Without a remark about the settings of this computer.
    let none = repo.plain.join("none");
    std::fs::write(&none, "").unwrap();
    let printed = Answers::never_reused().under(&none).raw(&repo.dir, &count, None).await;
    assert_eq!((printed.ok, printed.stdout.trim(), printed.stderr.as_str()), (true, "1", ""));
    let got = answers.contains(&repo.dir, &top, &repo.first).await;
    assert!(got.is_err(), "{got:?}");
}

#[tokio::test]
async fn what_is_below_does_not_depend_on_the_clock() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    let past = [("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z")];
    for _ in 0..12 {
        let args = [&who[..], &["commit", "-q", "--allow-empty", "-m", "past"]].concat();
        assert!(git_with_env(&repo.dir, &args, GIT_TIME_LIMIT, &past).await.ok);
    }
    let top = answers.head(&repo.dir).await.unwrap();
    let count = ["rev-list", "--count", "--max-count=1", &repo.second, &format!("^{top}"), "--"];
    assert_eq!(answers.raw(&repo.dir, &count, None).await.stdout.trim(), "1", "Git is not misled any more");
    assert_eq!(answers.contains(&repo.dir, &top, &repo.second).await, Ok(true));
    assert_eq!(answers.contains(&repo.dir, &top, &repo.side).await, Ok(false));
    // Nothing in common at all.
    let alone = git(&repo.dir, &[&who[..], &["commit-tree", "-m", "alone", &repo.tree]].concat()).await.stdout;
    assert_eq!(answers.contains(&repo.dir, &top, alone.trim()).await, Ok(false));
}

// A project without a commit has no witness to read; that it has none is proved first.
#[tokio::test]
async fn a_project_without_a_commit_can_still_say_no() {
    let (repo, answers) = (Repo::new().await, Answers::never_reused());
    assert_eq!(answers.tip(&repo.unborn, "refs/heads/gone").await, Ok(None));
    assert_eq!(answers.is_tracked(&repo.unborn, "a.txt").await, Ok(false));
    // Its branch is not one without a commit, only one that cannot be read.
    std::fs::write(repo.unborn.join(".git/refs/heads/main"), "nonsense\n").unwrap();
    assert!(answers.tip(&repo.unborn, "refs/heads/gone").await.is_err());
}

// "No commit yet" is said of the whole project: the branch it is on may be at none for many reasons.
#[tokio::test]
async fn a_project_with_a_history_is_not_one_without_a_commit() {
    let answers = Answers::never_reused();
    for scene in ["branch file gone", "packed refs gone", "HEAD names no branch", "a branch of its own"] {
        let repo = Repo::new().await;
        let act = async |args: &[&str]| assert!(git(&repo.dir, args).await.ok, "{args:?}");
        let store = repo.dir.join(".git");
        act(&["stash", "clear"]).await;
        match scene {
            // The other branch goes too: only the logs know of the history then.
            "branch file gone" => {
                std::fs::remove_file(store.join("refs/heads/main")).unwrap();
                std::fs::remove_file(store.join("refs/heads/side")).unwrap();
                assert_eq!(git(&repo.dir, &["for-each-ref"]).await.stdout, "");
            }
            "packed refs gone" => {
                act(&["pack-refs", "--all"]).await;
                std::fs::remove_file(store.join("packed-refs")).unwrap();
            }
            "HEAD names no branch" => act(&["symbolic-ref", "HEAD", "refs/heads/no-such"]).await,
            _ => act(&["checkout", "-q", "--orphan", "own"]).await,
        }
        assert_eq!(answers.place(&repo.dir).await, Ok(Place::Adrift), "{scene}");
        // Nor when it cannot be told.
        for (end, ended, ..) in ENDS {
            let _silent = stage(staged::end(end), asked_in(&repo.dir, &["--reflog"]));
            assert_eq!(answers.place(&repo.dir).await.unwrap_err().ended, ended, "{scene}: {end}");
        }
        // Such a branch is no witness that there is nothing.
        assert!(answers.commit_of(&repo.dir, "gone").await.is_err(), "{scene}");
    }
}

// The settings and attributes of the user may have Git start other programs for a difference, or colour it.
#[tokio::test]
async fn no_program_of_the_users_is_started_for_a_difference() {
    let repo = Repo::new().await;
    let (settings, attributes) = (repo.plain.join("settings"), repo.plain.join("attributes"));
    std::fs::write(&attributes, "* diff=own\n").unwrap();
    let text = "[diff]\n\texternal = no-such-program\n[color]\n\tui = always\n[diff \"own\"]\n\ttextconv = no-such-program\n";
    std::fs::write(&settings, format!("{text}[core]\n\tattributesFile = {}\n", git_path(&attributes))).unwrap();
    let answers = Answers::never_reused().under(&settings);
    let bare = answers.raw(&repo.dir, &["diff", "HEAD"], None).await;
    assert!(!bare.ok && bare.stderr.contains("no-such-program"), "the settings are not read: {bare:?}");
    for row in table(&repo) {
        assert_eq!((row.ask)(&answers, &repo).await.as_deref(), Ok(row.truth.as_str()), "{} {}", row.question, row.no);
    }
}

// "In no repository" is said of the disk, and of every folder above.
#[tokio::test]
async fn a_folder_is_outside_only_when_every_one_above_it_was_looked_at() {
    let answers = Answers::never_reused();
    let (bare, broken, shut) = (test_dir("answers-bare"), test_dir("answers-broken"), test_dir("answers-shut"));
    assert!(git(&bare, &["init", "-q", "--bare", "-b", "main"]).await.ok);
    assert!(git(&broken, &["init", "-q"]).await.ok);
    std::fs::remove_file(broken.join(".git/HEAD")).unwrap();
    for (top, below) in [(&bare, "refs/heads"), (&broken, "one/two")] {
        let folder = top.join(below);
        std::fs::create_dir_all(&folder).unwrap();
        for cwd in [top.to_path_buf(), folder] {
            assert!(!outside_of_git(&cwd), "{}", cwd.display());
            let got = answers.place(&cwd).await;
            assert!(got.is_err(), "{}: {got:?}", cwd.display());
        }
    }
    assert!(answers.common_dir(&broken.join("one/two")).await.is_err());
    // A `.git` the disk does not tell about.
    std::fs::create_dir_all(shut.join(".git")).unwrap();
    assert!(!outside_of_git(&shut));
    let _denied = NoEntry::new(&shut);
    let told = shut.join(".git").symlink_metadata();
    assert!(told.as_ref().is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound), "{told:?}");
    assert!(std::fs::canonicalize(&shut).is_ok() && !outside_of_git(&shut));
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
    // A history of its own is to begin; the project is not one without a commit.
    assert_eq!(answers.place(&repo.dir).await, Ok(Place::Adrift));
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
    // Remarks about the settings come first.
    for wrong in ["error: cannot lock ref", "fatal: bad object x"] {
        let words = format!("warning: unknown value\nhint: one\n{wrong}\nerror: more");
        assert_eq!(silent(Ended::Exited, &words), format!("git 报告了错误（{wrong}）"));
    }
    assert_eq!(silent(Ended::Exited, "warning: unknown value\nhint: one"), "git 报告了错误（warning: unknown value）");
    // A merge says on its standard output what is in conflict.
    let ended = |stderr: &str| {
        let stdout = "Auto-merging a.txt\nCONFLICT (content): in a.txt\n".to_string();
        Git { ok: false, ended: Ended::Exited, code: Some(1), stdout, stderr: stderr.into() }.done().unwrap_err().words
    };
    for (stderr, words) in [("", "CONFLICT (content): in a.txt"), ("warning: x", "CONFLICT (content): in a.txt"), ("error: y", "error: y")]
    {
        assert_eq!(ended(stderr), words);
    }
    assert_eq!(silent(Ended::Exited, ""), "git 报告了错误");
    assert_eq!(silent(Ended::TimedOut, "half a word"), "git 没有及时回应");
    assert_eq!(silent(Ended::Unsure, "读不了文件夹 C:\\Git"), "没能确认 git 在不在（读不了文件夹 C:\\Git）");
}
