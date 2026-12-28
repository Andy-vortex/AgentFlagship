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
    /// Git is just taking it away (Windows; elsewhere it is there or gone, and it is as [`Part::Shut`]).
    Leaves(&'static str),
    /// Of the one pack that has everything, the file with this ending.
    PackGone(&'static str),
    PackShut(&'static str),
    /// The history is cut off.
    Shallow,
}

use Part::{Gone, Leaves, PackGone, PackShut, Shallow, Shut};

/// The entry of the work tree every repository of these tests has registered.
const ENTRY: &str = "worktrees/linked";

/// What is not asked of a history that is cut off, not even for the "yes".
const HISTORY: [&str; 6] = ["contains", "between", "changed_on_the_way", "touched", "common_ancestor", "can_say_no"];

const DAMAGES: [Part; 24] = [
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
    Leaves("worktrees/linked/gitdir"),
    Leaves("worktrees/linked/HEAD"),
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
            Gone(part) | Shut(part) | Leaves(part) if absent(&store.join(part)) => {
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
            #[cfg(windows)]
            Leaves(part) => Some(Box::new(crate::util::BeingRemoved::new(&store.join(part)))),
            #[cfg(unix)]
            Leaves(part) => shut(store.join(part)),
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
            // It is about another work tree than the one that is asked in, and matters for the "no" of the list only.
            Gone(part) | Shut(part) | Leaves(part) if part.starts_with("worktrees") => row.question != "work_tree",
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
    let shut = [Shut("HEAD"), Shut("index"), Shut("commondir"), Shut("gitdir")];
    for part in [Gone("HEAD"), Gone("index"), Gone("commondir"), Gone("")].into_iter().chain(shut) {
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
            assert!(answers.place(&linked).await.is_err() && answers.work_tree(&linked, &|_| false).await.is_err());
        }
    }
}

// "No commit yet" is about every work tree: the only commit there is may be known by another one alone.
#[tokio::test]
async fn a_project_is_not_without_a_commit_because_another_work_tree_cannot_be_read() {
    let repo = Repo::new().await;
    let (dir, linked) = (&repo.clean, repo.plain.join("linked"));
    for args in [
        &["-c", "core.logAllRefUpdates=false", "worktree", "add", "-q", "--detach", &linked.to_string_lossy()][..],
        &["update-ref", "-d", "refs/heads/main"],
    ] {
        assert!(git(dir, args).await.ok, "{args:?}");
    }
    let _ = std::fs::remove_dir_all(dir.join(".git/logs"));
    let entry = dir.join(".git/worktrees/linked");
    let _ = std::fs::remove_dir_all(entry.join("logs"));
    let answers = Answers::never_reused();
    assert_eq!(answers.place(dir).await, Ok(Place::Adrift));
    let shut = NoRight::new(&entry.join("HEAD"));
    let got = answers.place(dir).await;
    assert!(got.is_err(), "{got:?}");
    drop(shut);
    assert_eq!(answers.place(dir).await, Ok(Place::Adrift));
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
    assert!(answers.work_tree(&repo.dir, &|_| false).await.is_err());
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

// The disk alone says that a work tree is registered: only of its root, and only while both name each other.
#[tokio::test]
async fn a_work_tree_is_registered_by_its_own_entry_alone() {
    let repo = Repo::new().await;
    let linked = repo.plain.join("linked");
    settled(&repo.dir, &linked).await;
    let entry = repo.dir.join(".git").join(ENTRY);
    std::fs::create_dir(linked.join("inside")).unwrap();
    let copy = repo.plain.join("copy");
    std::fs::create_dir(&copy).unwrap();
    std::fs::copy(linked.join(".git"), copy.join(".git")).unwrap();
    for (folder, is) in [(&*repo.dir, true), (&linked, true), (&linked.join("inside"), false), (&copy, false), (&repo.plain, false)] {
        assert_eq!(gate::registers(folder), is, "{}", folder.display());
    }
    for part in ["gitdir", "commondir"] {
        let shut = NoRight::new(&entry.join(part));
        assert!(!gate::registers(&linked), "{part}");
        drop(shut);
        assert!(gate::registers(&linked), "{part}");
    }
    std::fs::remove_dir_all(&entry).unwrap();
    assert!(!gate::registers(&linked));
}

// However the place is written, it is the folder that counts.
#[test]
fn a_registered_place_is_found_in_every_spelling() {
    let base = crate::util::test_dir("gate-places");
    let root = base.join("root");
    let (inner, beside) = (root.join("src/Inner"), base.join("root-beside"));
    for folder in [&inner, &beside, &root.join("other")] {
        std::fs::create_dir_all(folder).unwrap();
    }
    crate::util::dir_link(&base.join("way"), &root.join("src"));
    let entry = root.join(".git/worktrees/e");
    std::fs::create_dir_all(&entry).unwrap();
    let plain = inner.join(".git").to_string_lossy().into_owned();
    let mut spellings = vec![
        plain.clone(),
        plain.replace('\\', "/"),
        format!("{plain}/\n"),
        base.join("way/Inner/.git").to_string_lossy().into_owned(),
        root.join("other/../src/Inner/.git").to_string_lossy().into_owned(),
        "../../../src/Inner/.git\n".into(),
    ];
    if cfg!(windows) {
        spellings.extend([plain.to_uppercase(), plain.to_lowercase(), format!(r"\\?\{plain}"), format!(r"\\?\{plain}").replace('\\', "/")]);
    }
    for spelling in spellings {
        std::fs::write(entry.join("gitdir"), &spelling).unwrap();
        let found = gate::registered_below(&root).unwrap();
        assert_eq!(found.has(&inner), Ok(true), "{spelling}");
        for folder in [root.join("src"), root.join("other"), root.join("gone")] {
            assert_eq!(found.has(&folder), Ok(false), "{spelling}: {}", folder.display());
        }
    }
    // Not below the root: the root itself, one whose name only begins like it, and one that is gone.
    for place in [root.join(".git"), beside.join(".git"), root.join("gone/.git")] {
        std::fs::write(entry.join("gitdir"), place.to_string_lossy().as_bytes()).unwrap();
        let found = gate::registered_below(&root).unwrap();
        for folder in [&inner, &root.join("src"), &root.join("gone")] {
            assert_eq!(found.has(folder), Ok(false), "{}: {}", place.display(), folder.display());
        }
    }
    // What is no place at all is not "nowhere".
    for nothing in ["", "\n", "src/Inner", "\u{fffd}/.git"] {
        std::fs::write(entry.join("gitdir"), nothing).unwrap();
        let found = gate::registered_below(&root).unwrap();
        assert!(found.has(&base.join("e")).is_err(), "{nothing:?}");
        assert_eq!(found.has(&inner), Ok(false), "{nothing:?}");
    }
}

// As Git 2.56 names them.
#[tokio::test]
async fn a_registration_is_known_by_the_name_of_its_folder() {
    let repo = Repo::new().await;
    let registry = repo.dir.join(".git/worktrees");
    std::fs::create_dir_all(&registry).unwrap();
    let names = || std::fs::read_dir(&registry).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<BTreeSet<_>>();
    for (n, name) in
        ["inner", "inner", "Inner 2", "a.b~1", "x.lock", "中 文", "@{", ".dot", "y.LOCK", "z.LOCK.lock"].into_iter().enumerate()
    {
        let before = names();
        let place = repo.plain.join(format!("in{n}")).join(name);
        let done = git(&repo.dir, &["worktree", "add", "-q", "--detach", &place.to_string_lossy()]).await;
        assert!(done.ok, "{name}: {done:?}");
        let made = names().difference(&before).next().cloned().expect(name);
        assert!(gate::named_after(&made, name), "{made} for {name}");
        assert!(!gate::named_after(&made, "other"), "{made}");
    }
    assert!(!gate::named_after("inner", "inner2") && !gate::named_after("o1", "src"));
}

/// `<plain>/member` with its list of older registrations, and at `in` in it the place a registration names that is
/// older: that one, and the place. `there`: something is at the place of the work tree while the list is made.
async fn with_an_older_one(repo: &Repo, there: bool) -> (PathBuf, PathBuf, PathBuf) {
    let member = repo.plain.join("member");
    let inner = member.join("in");
    let add = async |to: &Path| {
        let done = git(&repo.dir, &["worktree", "add", "-q", "-f", "--detach", &to.to_string_lossy()]).await;
        assert!(done.ok, "{done:?}");
    };
    add(&member).await;
    add(&inner).await;
    if !there {
        std::fs::remove_dir_all(&member).unwrap();
    }
    let list = gate::before(&repo.dir, &member);
    if !there {
        add(&member).await;
        std::fs::create_dir(&inner).unwrap();
    }
    list.keep(&member);
    (member, inner, repo.dir.join(".git/worktrees/in"))
}

// That a registration was on the list once is not enough: it has to be known now that it is still the same one. What
// cannot be read at this moment is not old.
#[tokio::test]
async fn a_registration_that_cannot_be_looked_at_now_is_not_taken_for_an_old_one() {
    let repo = Repo::new().await;
    let (member, inner, entry) = with_an_older_one(&repo, false).await;
    let found = || gate::registered_below(&member).unwrap();
    assert_eq!(found().has(&inner), Ok(false), "the scene: it is known to be old");
    let shut = NoRight::new(&entry.join("gitdir"));
    let told = found().has(&inner);
    assert!(told.as_ref().is_err_and(|why| why.contains("gitdir")), "{told:?}");
    drop(shut);
    assert_eq!(found().has(&inner), Ok(false));
    // What it says can be read, and not which folder it is.
    let away = repo.plain.join("away");
    std::fs::rename(&entry, &away).unwrap();
    crate::util::dir_link(&entry, &away);
    let now = found();
    assert_eq!(now.has(&inner), Ok(true));
    let why = now.may_be_old(&inner);
    assert!(why.is_some_and(|why| why.contains("读不了") && why.contains("in")), "{why:?}");
}

// Only while nothing is at the place of a work tree is nothing below it. A list that was made with something there
// would call a work tree old that is in use, so there is none.
#[tokio::test]
async fn no_list_is_made_of_a_place_where_something_is() {
    let repo = Repo::new().await;
    let (member, inner, entry) = with_an_older_one(&repo, true).await;
    assert!(inner.join(".git").is_file() && entry.join("gitdir").is_file(), "the scene: a work tree in use");
    let found = gate::registered_below(&member).unwrap();
    assert_eq!(found.has(&inner), Ok(true));
    let why = found.may_be_old(&inner);
    assert!(why.is_some_and(|why| why.contains("没有创建时的登记名单")), "{why:?}");
    assert!(!repo.dir.join(".git/worktrees/member/agentoffice-registered-before.json").exists());
}
