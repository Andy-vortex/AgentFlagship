//! Every question against every damage there is a gate for (`worktree_gate.rs`): what is missing or may not be read is
//! never told as "there is none".

use super::*;

/// Something that is given back when it is dropped.
type Hold = Box<dyn std::any::Any>;

/// What is wrong with the storage of a repository.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    /// This file or folder is gone.
    Gone(&'static str),
    /// It may not be read.
    Shut(&'static str),
    /// Of the one pack that has everything, the file with this ending.
    PackGone(&'static str),
    PackShut(&'static str),
    /// The history is cut off.
    Shallow,
}

use Part::{Gone, PackGone, PackShut, Shallow, Shut};

/// The entry of the work tree every repository of these tests has registered.
const ENTRY: &str = "worktrees/linked";

/// What is not asked of a history that is cut off, not even for the "yes".
const HISTORY: [&str; 6] = ["contains", "between", "changed_on_the_way", "touched", "common_ancestor", "can_say_no"];

const DAMAGES: [Part; 22] = [
    Gone("HEAD"),
    Shut("HEAD"),
    Gone("refs"),
    Shut("refs"),
    Shut("refs/heads"),
    Shut("refs/heads/side"),
    Gone("packed-refs"),
    Shut("packed-refs"),
    Gone("objects"),
    Shut("objects"),
    Shut("objects/pack"),
    PackGone("idx"),
    PackShut("idx"),
    PackShut("pack"),
    Gone("worktrees"),
    Shut("worktrees"),
    Shut(ENTRY),
    Gone("worktrees/linked/gitdir"),
    Shut("worktrees/linked/gitdir"),
    Gone("index"),
    Shut("index"),
    Shallow,
];

impl Part {
    async fn harm(self, dir: &Path) -> Option<Hold> {
        let store = dir.join(".git");
        let shut = |path: PathBuf| -> Option<Hold> {
            if path.is_dir() { Some(Box::new(NoEntry::new(&path))) } else { Some(Box::new(NoRight::new(&path))) }
        };
        match self {
            Gone(part) | Shut(part) if absent(&store.join(part)) => {
                // A project without a commit has some of them not yet.
                assert!(dir.join("unborn").exists() || part == "refs/heads/side", "{self:?} at {}", dir.display());
                None
            }
            Gone(part) => {
                let path = store.join(part);
                if path.is_dir() { std::fs::rename(&path, store.join("away")) } else { std::fs::remove_file(&path) }.unwrap();
                Some(Box::new(()))
            }
            Shut(part) => shut(store.join(part)),
            PackGone(ending) | PackShut(ending) => {
                let files = std::fs::read_dir(store.join("objects/pack")).ok()?.map(|e| e.unwrap().path());
                let file = files.into_iter().find(|p| p.extension().is_some_and(|e| e == ending))?;
                if let PackGone(_) = self {
                    std::fs::remove_file(file).unwrap();
                    return Some(Box::new(()));
                }
                shut(file)
            }
            Shallow => {
                let at = git(dir, &["rev-list", "--max-count=1", "--all"]).await.stdout;
                if at.is_empty() {
                    return None;
                }
                std::fs::write(store.join("shallow"), at).unwrap();
                Some(Box::new(()))
            }
        }
    }

    /// Whether this "no" can still be had: it is not about what is wrong, and the disk does not show that something is.
    fn leaves(self, row: &Row) -> bool {
        match self {
            // Of a ref nobody asks for, Git still says that it cannot read it.
            Shut("refs/heads/side") => true,
            // The logs of the refs that were in it tell of it.
            Gone("packed-refs") => row.question != "tip",
            // Known and left (open-questions.md): nothing on the disk says that there was one. The work tree itself does.
            Gone("worktrees") => true,
            // One may be in the making; it matters for the list only.
            Gone(part) if part.starts_with("worktrees/") => row.question != "work_trees",
            // To Git these objects are not there. A commit or file it cannot find is not taken for one that was never
            // there, and what it compares or lists then fails.
            PackGone(_) => true,
            Shallow => !HISTORY.contains(&row.question),
            // Asked inside of the storage, which has no files.
            Gone("index") => row.question == "in_work_tree",
            _ => false,
        }
    }
}

/// All in one pack and in the list of refs; the branch it is on has moved since, so that is loose. One work tree is
/// registered.
async fn settled(dir: &Path, linked: &Path) {
    let act = async |args: &[&str]| {
        let done = git(dir, args).await;
        assert!(done.ok, "{args:?}: {done:?}");
    };
    act(&["branch", "-f", "side", if git(dir, &["rev-parse", "--verify", "side"]).await.ok { "side" } else { "HEAD" }]).await;
    act(&["worktree", "add", "-q", "-b", "linked", &linked.to_string_lossy()]).await;
    // Under the same name everywhere.
    let entry = dir.join(".git").join(ENTRY);
    std::fs::rename(dir.join(".git/worktrees").read_dir().unwrap().next().unwrap().unwrap().path(), &entry).unwrap();
    std::fs::write(linked.join(".git"), format!("gitdir: {}\n", git_path(&entry))).unwrap();
    act(&["pack-refs", "--all"]).await;
    act(&["repack", "-a", "-d", "-q"]).await;
    let head = git(dir, &["rev-parse", "HEAD"]).await.stdout;
    std::fs::write(dir.join(".git/refs/heads/main"), head).unwrap();
    let side = git(dir, &["rev-parse", "side"]).await.stdout;
    std::fs::write(dir.join(".git/refs/heads/side"), side).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn no_question_takes_what_is_damaged_for_what_is_not_there() {
    let (mut refused, mut wrong) = (BTreeSet::new(), Vec::new());
    for some in DAMAGES.chunks(6) {
        let mut damages = tokio::task::JoinSet::new();
        for &damage in some {
            damages.spawn_blocking(move || tokio::runtime::Handle::current().block_on(against(damage)));
        }
        // All of them end before one that is wrong ends the test, and with it the commands of the others.
        while let Some(done) = damages.join_next().await {
            match done {
                Ok(some) => refused.extend(some),
                Err(e) => wrong.push(e.to_string()),
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // Every "no" of the table was refused for some damage, but the one about a folder that is in no repository.
    let all: BTreeSet<_> = table(&Repo::new().await).iter().filter(|r| !r.no.is_empty()).map(|r| (r.question, r.no)).collect();
    let never: Vec<_> = all.difference(&refused).collect();
    assert_eq!(never, [&("common_dir", "in no repository"), &("place", "in no repository")]);
}

/// The "no"s that could not be had.
async fn against(damage: Part) -> BTreeSet<(&'static str, &'static str)> {
    let repo = Repo::new().await;
    std::fs::write(repo.unborn.join("unborn"), "").unwrap();
    settled(&repo.dir, &repo.plain.join("of-dir")).await;
    settled(&repo.clean, &repo.plain.join("of-clean")).await;
    let truths: Vec<Shown> = {
        let answers = Answers::never_reused();
        let mut all = vec![];
        for row in table(&repo) {
            all.push((row.ask)(&answers, &repo).await);
        }
        all
    };
    let harmed = [damage.harm(&repo.dir).await, damage.harm(&repo.clean).await];
    assert!(harmed.iter().all(Option::is_some), "{damage:?}: nothing was damaged");
    let of_unborn = damage.harm(&repo.unborn).await;
    let mut refused = BTreeSet::new();
    let answers = Answers::never_reused();
    for (row, truth) in table(&repo).into_iter().zip(&truths) {
        let truth = truth.as_ref().unwrap_or_else(|e| panic!("{damage:?}: {} {} before it: {e:?}", row.question, row.no));
        let got = (row.ask)(&answers, &repo).await;
        let on_disk = row.no == "in no repository";
        let elsewhere = row.no == "no commit yet" && of_unborn.is_none();
        match got {
            Ok(got) if row.no.is_empty() || on_disk || elsewhere || damage.leaves(&row) => {
                let other = match damage {
                    // What was made of the index is another thing without one.
                    Gone("index") => row.no.is_empty(),
                    Gone("worktrees") => row.question == "work_trees",
                    // The list is whole; of the one whose branch is lost it says that it is at no commit.
                    Gone("packed-refs") => row.question == "work_trees" && got.contains("of-dir"),
                    _ => false,
                };
                assert!(got == *truth || other, "{damage:?}: {} {}: {got}", row.question, row.no);
                assert!(damage != Shallow || !HISTORY.contains(&row.question), "{} {}: {got}", row.question, row.no);
            }
            Ok(got) => panic!("{damage:?}: {} says {:?}: {got}", row.question, row.no),
            Err(_) => _ = refused.insert((row.question, row.no)),
        }
    }
    // These are there, or were: one ref only in the list of packed ones, one only as a file, and a file of the index.
    for name in ["linked", "side"] {
        assert_ne!(answers.tip(&repo.dir, &format!("refs/heads/{name}")).await, Ok(None), "{damage:?}: {name}");
        assert_ne!(answers.commit_of(&repo.dir, name).await, Ok(None), "{damage:?}: {name}");
    }
    assert_ne!(answers.is_tracked(&repo.dir, "a.txt").await, Ok(false), "{damage:?}");
    drop(harmed);
    refused
}

// The same of a linked work tree, which keeps some of its parts in the repository it belongs to.
#[tokio::test(flavor = "multi_thread")]
async fn a_work_tree_whose_registration_is_damaged_gives_no_no() {
    for part in [Gone("HEAD"), Gone("index"), Gone("commondir"), Shut("HEAD"), Shut("index"), Shut("commondir"), Gone("")] {
        let repo = Repo::new().await;
        let (linked, entry) = (repo.plain.join("linked"), repo.dir.join(".git").join(ENTRY));
        settled(&repo.dir, &linked).await;
        let answers = Answers::never_reused();
        assert_eq!(answers.is_tracked(&linked, "no-such").await, Ok(false), "{part:?}");
        assert_eq!(answers.tip(&linked, "refs/heads/gone").await, Ok(None), "{part:?}");
        let _shut = match part {
            Gone("") => {
                std::fs::remove_dir_all(&entry).unwrap();
                None
            }
            Gone(name) => {
                std::fs::remove_file(entry.join(name)).unwrap();
                None
            }
            Shut(name) => Some(NoRight::new(&entry.join(name))),
            _ => unreachable!(),
        };
        assert!(answers.is_tracked(&linked, "no-such").await.is_err(), "{part:?}");
        assert!(answers.tip(&linked, "refs/heads/gone").await.is_err(), "{part:?}");
        // Without an index, Git says that every file is to be deleted. That is no "nothing to commit".
        let status = answers.status(&linked).await;
        assert!(status.is_err() || part == Gone("index") && status != Ok(Status(String::new())), "{part:?}: {status:?}");
        if part == Gone("") {
            assert!(answers.place(&linked).await.is_err() && answers.work_trees(&linked, true).await.is_err());
        }
    }
}

// The list of the packed refs is whole and does not have it, but its log is left: Git takes that away with a branch.
#[tokio::test]
async fn a_branch_of_which_only_the_log_is_left_is_no_missing_branch() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    assert!(git(&repo.dir, &["pack-refs", "--all"]).await.ok);
    for (name, lost) in [("removed", false), ("lost", true)] {
        let reference = format!("refs/heads/{name}");
        assert!(git(&repo.dir, &["-c", "core.logAllRefUpdates=true", "branch", name]).await.ok);
        assert!(repo.dir.join(".git/logs").join(&reference).is_file());
        if lost {
            std::fs::remove_file(repo.dir.join(".git").join(&reference)).unwrap();
            let silent = answers.tip(&repo.dir, &reference).await.unwrap_err();
            assert!(silent.told().contains("refs/heads/lost 有记录，现在却找不到它"), "{silent:?}");
        } else {
            assert!(git(&repo.dir, &["branch", "-D", name]).await.ok);
            assert_eq!(answers.tip(&repo.dir, &reference).await, Ok(None));
        }
    }
}

// Within one check nothing is looked at twice; but what was looked at for one question is not what another one needs.
#[tokio::test]
async fn a_look_for_one_question_is_none_for_another() {
    let repo = Repo::new().await;
    settled(&repo.dir, &repo.plain.join("linked")).await;
    std::fs::remove_file(repo.dir.join(".git").join(ENTRY).join("gitdir")).unwrap();
    let answers = Answers::of_one_check(std::time::Duration::from_secs(30));
    assert_eq!(answers.is_tracked(&repo.dir, "no-such").await, Ok(false));
    assert!(answers.work_trees(&repo.dir, true).await.is_err());
}

// What the disk says, in the user's words: which part it is, not a remark of Git.
#[tokio::test]
async fn the_reason_names_the_part() {
    let repo = Repo::new().await;
    let answers = Answers::never_reused();
    let index = repo.clean.join(".git/index");
    std::fs::remove_file(&index).unwrap();
    let silent = answers.is_tracked(&repo.clean, "a.txt").await.unwrap_err();
    assert_eq!(silent.ended, Ended::Unsound);
    let told = silent.told();
    assert!(told.starts_with("项目的 git 数据不完整：缺少 ") && told.ends_with("index"), "{told}");
    std::fs::write(repo.dir.join(".git/shallow"), &repo.first).unwrap();
    let silent = answers.contains(&repo.dir, &repo.second, &repo.side).await.unwrap_err();
    assert!(silent.told().contains("浅克隆"), "{silent:?}");
    let silent = answers.can_say_no(&repo.dir).await.unwrap_err();
    assert!(silent.told().contains("git fetch --unshallow"), "{silent:?}");
}
