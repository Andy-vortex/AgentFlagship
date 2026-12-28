//! What goes with a conversation: real repositories, real folders.

use super::super::leftovers::tests::{Place, commit, contents, leave, run};
use super::super::removing::meanwhile;
use super::super::{git, tests::repo};
use super::*;
use crate::util::test_dir;

fn of<'a>(left: &'a [Left], name: &str) -> &'a Left {
    left.iter().find(|l| l.name() == name).unwrap_or_else(|| panic!("{name}: {left:?}"))
}

/// As the route does it: a yes to what was seen.
async fn give_up(trees: &Worktrees, told: &[Left]) -> Vec<Kept> {
    let yes = |l: &Left| match &l.fate {
        Fate::Seen(seen) => Some(Confirmed::in_a_test(Some(seen.clone()))),
        _ => None,
    };
    let told: Vec<_> = told.iter().map(|l| (l.clone(), yes(l))).collect();
    let given = trees.give_up("s1", &told).await;
    given.cleaned.stay
}

fn listed(trees: &Worktrees, path: &Path) -> Leftover {
    let all = trees.list_of_leftovers().entries().unwrap();
    all.iter().find(|one| own_key(&one.path) == own_key(path)).cloned().unwrap_or_else(|| panic!("{path:?} is not in {all:?}"))
}

#[tokio::test]
async fn everything_only_a_member_has_is_named_and_goes_only_with_a_yes() {
    let place = Place::new("wd-any").await;
    fs::write(place.ws.join(".git/info/exclude"), "*.log\n").unwrap();
    // The stash last: every work tree of the project tells of that one.
    let cases = [
        "changed",
        "untracked",
        "ignored",
        "committed",
        "own branch",
        "reset away",
        "detached",
        "half done",
        "locked",
        "skipped",
        "broken index",
        "no repository",
        "no git",
    ];
    let untouched = place.dir("untouched").await;
    let mut told = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let dir = place.dir(&format!("t{i}")).await;
        told.push(leave(case, &place.ws, &dir).await);
    }
    let before = contents(place.trees.base());

    let left = place.trees.left_by("s1").await;
    assert_eq!(left.len(), cases.len() + 1);
    let nothing = of(&left, "untouched");
    assert!(!nothing.asks(), "{nothing:?}");
    let stays = nothing.staying();
    assert!(stays.len() == 1 && stays[0].starts_with("分支 agentoffice/untouched 留着（仓库："), "{stays:?}");
    for (i, (case, (kind, words))) in cases.iter().zip(&told).enumerate() {
        let one = of(&left, &format!("t{i}"));
        assert!(one.asks() && matches!(one.fate, Fate::Seen(_)), "{case}: {one:?}");
        for (name, said) in [("lost", &one.goes), ("unclear", &one.unclear), ("stays", &one.stays)] {
            assert_eq!(said.iter().any(|line| line.contains(words)), name == *kind, "{case}, {name}: {one:?}");
        }
        // Whose project cannot be told, of that one the branch cannot be either.
        let known = !matches!(*case, "no repository" | "no git");
        assert_eq!(one.branch.as_ref().map(|(name, _)| name.clone()), known.then(|| format!("agentoffice/t{i}")), "{case}");
        assert_eq!(one.staying().iter().any(|line| line.contains(&format!("分支 agentoffice/t{i} 留着"))), known, "{case}");
    }
    assert_eq!(contents(place.trees.base()), before, "looking changes nothing");
    assert_eq!(seen(&left), seen(&place.trees.left_by("s1").await), "and says the same twice");
    let there = still_there(&left);
    let branches: Vec<&String> = there.iter().filter(|line| line.starts_with("分支 ")).collect();
    assert!(branches.len() == 1 && branches[0].contains("agentoffice/t0、") && branches[0].contains("agentoffice/untouched"), "{there:?}");
    assert!(there.iter().any(|line| line.starts_with("t3：有提交还没有合入")), "{there:?}");

    // Without a yes nothing goes, not even the one with nothing in it; the log and the list say so.
    crate::logging::taken_for_test();
    let given = place.trees.give_up("s1", &[]).await;
    assert_eq!(given.failed().len(), cases.len() + 1, "{given:?}");
    assert_eq!(contents(place.trees.base()), before);
    let lines = crate::logging::taken_for_test();
    let line = lines.iter().find(|line| line["fields"]["path"] == *untouched.to_string_lossy()).expect("it is in the log");
    assert!(line["fields"]["why"].as_str().unwrap().contains("没有给你看过"), "{line}");
    let one = listed(&place.trees, &untouched);
    assert_eq!((one.state, one.session.as_deref(), one.thread.as_deref()), (State::Left, Some("s1"), Some("untouched")));
    assert!(one.why.contains("删对话时它留着") && one.repository.is_some(), "{one:?}");

    let left = place.trees.left_by("s1").await;
    assert_eq!(give_up(&place.trees, &left).await, vec![]);
    assert!(!place.trees.base().join("s1").exists());
    assert_eq!(listed(&place.trees, &untouched).state, State::Removed);
    for (i, case) in cases.iter().enumerate() {
        assert!(place.branch(&format!("agentoffice/t{i}")).await, "{case}: the branch stays");
    }
    assert!(place.branch("agentoffice/untouched").await);
    assert!(!place.registered("t0").await && !place.registered("t8").await, "the locked one neither");
}

/// Every work tree of a project tells of its stash: it is no loss.
#[tokio::test]
async fn what_was_stashed_stays() {
    let place = Place::new("wd-stash").await;
    let dir = place.dir("t1").await;
    leave("stashed", &place.ws, &dir).await;
    let left = place.trees.left_by("s1").await;
    let one = of(&left, "t1");
    assert!(one.asks() && one.goes.is_empty() && one.unclear.is_empty() && one.stays[0].contains("git stash 列表"), "{one:?}");
    assert_eq!(give_up(&place.trees, &left).await, vec![]);
    assert!(!git(&place.ws, &["stash", "list"]).await.stdout.is_empty());
}

/// The disk is gone through whatever git found: what git does not see would go with the yes to the rest.
#[tokio::test]
async fn what_git_does_not_see_is_on_the_list_whatever_else_is() {
    let place = Place::new("wd-unseen").await;
    let lib = repo("wd-unseen-lib").await;
    let from = lib.to_string_lossy().replace('\\', "/");
    run(&place.ws, &["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", &from, "vendor/lib"]).await;
    run(&place.ws, &["commit", "-q", "-m", "sub"]).await;
    let mut dirs = Vec::new();
    for thread in ["alone", "committed", "changed", "ignored"] {
        let dir = place.member("s1", thread).await.execution_path;
        fs::write(dir.join("vendor/lib/unseen.c"), "work\n").unwrap();
        let status = git(&dir, &["status", "--porcelain", "--untracked-files=all", "--ignored", "--ignore-submodules=none"]).await;
        assert_eq!(status.stdout, "", "git does not see it");
        dirs.push(dir);
    }
    commit(&dirs[1], "done.txt").await;
    fs::write(dirs[2].join("a.txt"), "work\n").unwrap();
    fs::write(place.ws.join(".git/info/exclude"), "*.log\nout/\n").unwrap();
    fs::create_dir(dirs[3].join("out")).unwrap();
    fs::write(dirs[3].join("out/x"), "work\n").unwrap();

    let left = place.trees.left_by("s1").await;
    let alone = of(&left, "alone");
    assert!(alone.goes.len() == 1 && alone.goes[0].contains("unseen.c"), "{alone:?}");
    let committed = of(&left, "committed");
    assert!(committed.stays.len() == 1 && committed.goes.len() == 1 && committed.goes[0].contains("unseen.c"), "{committed:?}");
    for (thread, named) in [("changed", "a.txt"), ("ignored", "out/")] {
        let one = of(&left, thread);
        assert!(one.goes.len() == 2 && one.goes[0].contains(named) && one.goes[1].contains("unseen.c"), "{one:?}");
    }

    // That the disk could not be gone through is told as well: a name no text comes back the same from.
    let odd = place.member("s1", "odd").await.execution_path;
    commit(&odd, "odd\u{fffd}.txt").await;
    let left = place.trees.left_by("s1").await;
    let odd = of(&left, "odd");
    assert!(odd.asks() && !odd.unclear.is_empty(), "{odd:?}");

    // What git named is not told a second time.
    for dir in &dirs {
        fs::remove_file(dir.join("vendor/lib/unseen.c")).unwrap();
    }
    fs::remove_file(dirs[2].join("a.txt")).unwrap();
    let left = place.trees.left_by("s1").await;
    assert!(!of(&left, "alone").asks() && of(&left, "committed").goes.is_empty(), "{left:?}");
    assert!(["changed", "ignored"].iter().all(|thread| of(&left, thread).goes.len() == 1), "{left:?}");
}

#[tokio::test]
async fn what_was_written_over_with_its_old_time_is_not_what_was_told() {
    let place = Place::new("wd-time").await;
    let dir = place.member("s1", "t1").await.execution_path;
    let file = dir.join("new.txt");
    fs::write(&file, "work\n").unwrap();
    let told = place.trees.left_by("s1").await;
    let at = fs::metadata(&file).unwrap().modified().unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    fs::write(&file, "WORK\n").unwrap();
    let times = fs::FileTimes::new().set_modified(at);
    // POSIX has the time of the last change. Windows only tells one that was made anew, and for 15 s not even that.
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, at + Duration::from_secs(1));
    fs::File::options().write(true).open(&file).unwrap().set_times(times).unwrap();
    assert_ne!(seen(&told), seen(&place.trees.left_by("s1").await));
    let kept = give_up(&place.trees, &told).await;
    assert!(kept.len() == 1 && kept[0].why.contains("里面又变了"), "{kept:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "WORK\n");
}

/// A stop in the middle of a deletion leaves a folder under its other name.
#[tokio::test]
async fn a_folder_half_deleted_is_told_under_the_name_of_its_thread() {
    let place = Place::new("wd-half").await;
    let dir = place.member("s1", "t1").await.execution_path;
    commit(&dir, "done.txt").await;
    fs::write(dir.join("new.txt"), "work\n").unwrap();
    let half = dir.with_file_name(format!("t1{GOING}"));
    fs::rename(&dir, &half).unwrap();
    fs::create_dir(&dir).unwrap();

    let left = place.trees.left_by("s1").await;
    let one = left.iter().find(|l| l.path == half).unwrap();
    assert_eq!(one.name(), "t1");
    assert!(one.goes.len() == 1 && one.goes[0].contains("new.txt"), "{one:?}");
    assert!(one.stays.len() == 1 && one.staying()[1].contains("分支 agentoffice/t1 留着"), "{one:?}");
    assert_eq!(place.trees.give_up("s1", &[]).await.failed().len(), 2);
    assert!(half.join("new.txt").exists());
    assert_eq!(give_up(&place.trees, &left).await, vec![]);
    assert!(!half.exists() && place.branch("agentoffice/t1").await);
}

#[tokio::test]
async fn a_yes_does_not_cover_what_came_after_it() {
    let place = Place::new("wd-late").await;
    let dir = place.member("s1", "t1").await.execution_path;
    fs::write(dir.join("new.txt"), "work\n").unwrap();
    let told = place.trees.left_by("s1").await;

    // Written to again: the same file, so the same words.
    fs::write(dir.join("new.txt"), "work, and more\n").unwrap();
    let now = place.trees.left_by("s1").await;
    assert_eq!(told[0].goes, now[0].goes);
    assert_ne!(seen(&told), seen(&now));
    // The same file again, now committed; and one more commit.
    let (was, mut digests) = (seen(&now), vec![seen(&told)]);
    commit(&dir, "one.txt").await;
    digests.push(seen(&place.trees.left_by("s1").await));
    commit(&dir, "two.txt").await;
    digests.push(seen(&place.trees.left_by("s1").await));
    assert!(!digests.contains(&was) && digests[1] != digests[2], "{digests:?}");

    let kept = give_up(&place.trees, &told).await;
    assert_eq!(kept.len(), 1, "the folder stays, and it is told");
    assert!(kept[0].why.contains("里面又变了"), "{kept:?}");
    assert_eq!(fs::read_to_string(dir.join("new.txt")).unwrap(), "work, and more\n", "under its own name");

    // In the last moment, by somebody who had a file open there.
    let told = place.trees.left_by("s1").await;
    meanwhile::set(|_, going| fs::write(going.join("late.txt"), "work\n").unwrap());
    let kept = give_up(&place.trees, &told).await;
    assert_eq!(kept.len(), 1, "the folder stays, and it is told");
    assert!(kept[0].why.contains("里面又变了"), "{kept:?}");
    assert!(dir.join("late.txt").exists());

    // A member that began after the user was asked.
    let another = place.member("s1", "t2").await.execution_path;
    fs::write(another.join("new.txt"), "work\n").unwrap();
    let told = vec![of(&place.trees.left_by("s1").await, "t1").clone()];
    let kept = give_up(&place.trees, &told).await;
    assert_eq!(kept.iter().map(|k| &k.path).collect::<Vec<_>>(), [&another]);
    assert!(!dir.exists() && another.join("new.txt").exists());
}

/// Whether it changed after the yes could not be told, so the yes is not for it.
#[tokio::test]
async fn a_folder_that_was_not_seen_as_a_whole_stays_and_that_is_told() {
    let place = Place::new("wd-slow").await;
    let dir = place.dir("t1").await;
    let left = place.trees.left_by_within("s1", Duration::ZERO).await;
    let one = &left[0];
    assert!(one.asks() && one.goes.is_empty() && one.unclear.is_empty(), "nothing of it is lost: {one:?}");
    assert!(one.stays[0].contains("没能及时看完") && one.stays[0].contains("会留着不删"), "{one:?}");
    let kept = give_up(&place.trees, &left).await;
    assert!(kept.len() == 1 && kept[0].why.contains("没能看全"), "{kept:?}");
    assert!(dir.join("a.txt").exists() && listed(&place.trees, &dir).why.contains("没能看全"));
    // There was time for it now.
    assert_eq!(give_up(&place.trees, &place.trees.left_by("s1").await).await, vec![]);
    assert!(!dir.exists());
}

#[tokio::test]
async fn a_quarantined_folder_and_what_the_kernel_did_not_put_there_stay() {
    let place = Place::new("wd-quarantine").await;
    let member = place.member("s1", "t1").await;
    let dir = member.execution_path.clone();
    fs::write(dir.join("new.txt"), "work\n").unwrap();
    place.quarantine(&member).await;
    let left = place.trees.left_by("s1").await;
    assert!(!of(&left, "t1").asks() && of(&left, "t1").stays[0].contains("会留着不删"), "{left:?}");
    let note = place.trees.base().join("s1/note.txt");
    fs::write(&note, "mine\n").unwrap();
    let left = place.trees.left_by("s1").await;
    let one = of(&left, "note.txt");
    assert!(one.asks() && matches!(one.fate, Fate::Seen(_)) && one.unclear[0].contains("不是普通的文件夹"), "{one:?}");
    // Written to after that: the yes is not for it, as with a folder.
    fs::write(&note, "mine, and more\n").unwrap();

    let kept = give_up(&place.trees, &left).await;
    assert!(kept.len() == 2 && kept.iter().any(|k| k.path == dir && k.why.contains("隔离清单")), "{kept:?}");
    assert!(kept.iter().any(|k| k.path == note && k.why.contains("里面又变了")), "{kept:?}");
    assert!(note.exists() && dir.join("new.txt").exists());
    assert!([&note, &dir].iter().all(|path| listed(&place.trees, path).state == State::Left));
    assert_eq!(give_up(&place.trees, &place.trees.left_by("s1").await).await.len(), 1, "seen as it is now, it goes");
    assert!(!note.exists());

    // A stop left it under its other name; it is quarantined by its own.
    let going = dir.with_file_name(format!("t1{GOING}"));
    fs::rename(&dir, &going).unwrap();
    let left = place.trees.left_by("s1").await;
    assert_eq!(of(&left, "t1").fate, Fate::Quarantined);
    assert_eq!(give_up(&place.trees, &left).await.len(), 1);
    fs::rename(&going, &dir).unwrap();

    // Quarantined after the look: the yes was for one whose member had ended.
    let member = place.member("s1", "t2").await;
    let left = place.trees.left_by("s1").await;
    assert!(matches!(of(&left, "t2").fate, Fate::Seen(_)));
    place.quarantine(&member).await;
    assert_eq!(give_up(&place.trees, &left).await.len(), 2);
    assert!(member.execution_path.join("a.txt").exists());
}

/// One without a yes is not taken for one the user was told would stay: the conversation stays with it.
#[tokio::test]
async fn seen_but_without_a_yes_is_a_failure() {
    let place = Place::new("wd-no-yes").await;
    let dir = place.dir("t1").await;
    let told = place.trees.left_by("s1").await.into_iter().map(|l| (l, None)).collect::<Vec<_>>();
    let given = place.trees.give_up("s1", &told).await;
    assert!(given.told.is_empty() && given.failed().len() == 1 && dir.exists(), "{given:?}");
    assert!(given.refusal().unwrap().contains("没有你对它的确认"));
}

/// The folder is gone, and nobody could tell whether the project still has it registered: that is told, and is no
/// reason to keep the conversation.
#[tokio::test]
async fn a_registration_that_did_not_go_is_told() {
    let place = Place::new("wd-registered").await;
    let dir = place.dir("t1").await;
    leave("no git", &place.ws, &dir).await;
    let told: Vec<_> = place.trees.left_by("s1").await;
    let Fate::Seen(seen) = &told[0].fate else { panic!("{told:?}") };
    let yes = Confirmed::in_a_test(Some(seen.clone()));
    let given = place.trees.give_up("s1", &[(told[0].clone(), Some(yes))]).await;
    assert!(!dir.exists() && place.registered("t1").await);
    assert_eq!((given.gone.len(), given.refusal()), (1, None));
    let said = given.still_registered();
    assert!(said.len() == 1 && said[0].starts_with("t1：文件夹删掉了；它在项目仓库里的登记可能还留着"), "{said:?}");
    let one = listed(&place.trees, &dir);
    assert!(one.state == State::Removed && one.still_registered, "{one:?}");
    // When another one could not go, this is told with it.
    let failed = vec![Kept { path: dir.with_file_name("t2"), why: "x".into() }];
    let cleaned = Cleaned { stay: failed, ..given.cleaned };
    assert!(Given { cleaned, ..given }.refusal().unwrap().contains(&said[0]));
}

/// What is in the folder of the conversation cannot be told: that is not nothing. It stays, and the user is told so.
#[tokio::test]
async fn a_conversation_that_cannot_be_looked_into_is_told_and_stays() {
    let place = Place::new("wd-no-look").await;
    let dir = place.trees.base().join("s1");
    fs::create_dir_all(place.trees.base()).unwrap();
    fs::write(&dir, "not a folder\n").unwrap();
    let left = place.trees.left_by("s1").await;
    assert!(left.len() == 1 && left[0].asks() && left[0].stays[0].contains("是一个文件或联接"), "{left:?}");
    // Not told before: a failure. Told before: none, and then the answer and the list have it.
    let given = place.trees.give_up("s1", &[]).await;
    assert!(given.refusal().is_some_and(|why| why.contains("是一个文件或联接")), "{given:?}");
    let given = place.trees.give_up("s1", &[(left[0].clone(), None)]).await;
    assert_eq!((given.refusal(), given.cleaned.stay.len(), given.stays(Path::new("the list")).len()), (None, 1, 1), "{given:?}");
    let one = listed(&place.trees, &dir);
    assert!(one.state == State::Left && one.session.as_deref() == Some("s1") && one.thread.is_none(), "{one:?}");
    assert_eq!(fs::read_to_string(&dir).unwrap(), "not a folder\n");
}

/// For who did not get the answer: what stays, and whether that is all. Only a list that is up to date can say nothing.
#[tokio::test]
async fn what_stays_is_told_again_and_whether_that_is_all() {
    let place = Place::new("wd-told-again").await;
    let (trees, list) = (&place.trees, place.trees.list_of_leftovers());
    let (said, unsure) = trees.left_of("s1");
    assert!(said.is_empty() && unsure.is_some_and(|why| why.contains("还没有查完")), "nobody has looked yet");
    list.checked(Some(Ok(1)));
    assert!(trees.left_of("s1").1.is_some_and(|why| why.contains("不见了")), "there is no list");
    list.change(|_| ()).unwrap();
    assert_eq!(trees.left_of("s1"), (vec![], None));

    let member = place.member("s1", "t1").await;
    place.quarantine(&member).await;
    let left = trees.left_by("s1").await;
    assert_eq!(give_up(trees, &left).await.len(), 1);
    let (said, unsure) = trees.left_of("s1");
    assert!(said.len() == 2 && said[0].starts_with("t1：成员的文件夹") && said[0].contains("隔离清单"), "{said:?}");
    assert!(said[1].contains(&list.path().display().to_string()) && unsure.is_none(), "{said:?}, {unsure:?}");
    assert_eq!(trees.left_of("s2"), (vec![], None), "of another conversation");

    // When it cannot be put down, both the answer and the list say so.
    let lock = list.path().with_extension("lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    let told: Vec<_> = left.into_iter().map(|one| (one, None)).collect();
    let given = trees.give_up("s1", &told).await;
    let said = given.stays(list.path());
    assert!(said.len() == 1 && said[0].contains("没能都记进残留清单") && said[0].contains("锁不上"), "{said:?}");
    assert!(trees.left_of("s1").1.is_some_and(|why| why.contains("没能记进来")));
    assert!(!list.read().nothing());
}

/// A start marks an entry whose conversation is there. When that is deleted and the folder stays, it is left over again.
#[tokio::test]
async fn what_stays_is_left_over_whatever_the_list_said() {
    let place = Place::new("wd-again").await;
    let dir = place.dir("t1").await;
    assert_eq!(place.trees.give_up("s1", &[]).await.failed().len(), 1);
    for state in [State::Used, State::Gone, State::Removed] {
        place.trees.list_of_leftovers().change(|all| all[0].state = state).unwrap();
        assert_eq!(give_up(&place.trees, &place.trees.left_by_within("s1", Duration::ZERO).await).await.len(), 1);
        let one = listed(&place.trees, &dir);
        assert!(one.state == State::Left && one.note.as_ref().is_some_and(|note| note.contains("没能看全")), "{one:?}");
    }
}

#[tokio::test]
async fn a_repository_is_found_by_a_relative_path_too() {
    let (ws, data) = (repo("wd-relative").await, test_dir("wd-relative-data"));
    let dir = data.join("tree");
    fs::create_dir(&dir).unwrap();
    let up = crate::worktree_quarantine::resolve(&dir).components().count() - 1;
    let ws = crate::worktree_quarantine::resolve(&ws);
    let rest: PathBuf = ws.components().skip_while(|c| !matches!(c, std::path::Component::Normal(_))).collect();
    // One `..` less than there are parts, the drive of Windows being one of its own.
    let ups = "../".repeat(if cfg!(windows) { up - 1 } else { up });
    let at = format!("{ups}{}/.git/worktrees/tree", rest.to_string_lossy().replace('\\', "/"));
    fs::write(dir.join(".git"), format!("gitdir: {at}\n")).unwrap();
    assert_eq!(owning_repository(&dir).map(|p| crate::worktree_quarantine::path_key(&p)), Some(crate::worktree_quarantine::path_key(&ws)));
}

/// The route: nothing goes while a member is at work, nor before a yes to what is there now.
#[tokio::test]
async fn the_route_asks_before_it_deletes() {
    use super::super::list;
    use crate::orchestrator::managed::{RunCtl, sample_run};
    use axum::extract::{Path as At, Query, State};
    let ws = repo("wd-route").await;
    let (data, state) = crate::orchestrator::exit_confirm::test_state("wd-route-data");
    let workspace = ws.to_string_lossy().into_owned();
    let session = state.db.call(move |conn| crate::repo::ensure_default_session(conn, &workspace, "claude")).await.unwrap();
    let id = session["id"].as_str().unwrap().to_string();
    let member = Worktrees::new(&data).prepare(&state.db, &ws, &id, "t1", Some("HEAD")).await.unwrap();
    let file = member.execution_path.join("new.txt");
    fs::write(&file, "work\n").unwrap();
    let delete = |discard: Option<String>| {
        let query = discard.map(|d| ("discard".to_string(), d)).into_iter().collect();
        let asked = crate::routes::delete_session(State(state.clone()), At(id.clone()), Query(query));
        async move {
            let answer = asked.await.unwrap();
            let status = answer.status().as_u16();
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
            (status, serde_json::from_slice::<Value>(&body).unwrap())
        }
    };

    let (run, abort) = sample_run("run_1", &id);
    let run = std::sync::Arc::new(tokio::sync::Mutex::new(run));
    let ctl = state.orchestrator.registry().insert(run, |order| RunCtl::new("run_1", &id, abort, order)).unwrap();
    let refused = crate::routes::delete_session(State(state.clone()), At(id.clone()), Query(Default::default())).await;
    assert_eq!(refused.err().and_then(|e| e.code), Some("SESSION_AT_WORK"), "a member may write there");
    ctl.reported();

    let (status, asked) = delete(None).await;
    assert_eq!((status, &asked["code"], &asked["changed"]), (409, &json!("SESSION_HAS_WORK"), &json!(false)));
    assert!(asked["members"][0]["goes"][0].as_str().unwrap().contains("new.txt"), "{asked}");
    // Another file, between the two clicks; then the one that was told of is written to.
    fs::write(member.execution_path.join("second.txt"), "work\n").unwrap();
    let (status, more) = delete(Some(asked["seen"].as_str().unwrap().into())).await;
    assert_eq!((status, &more["changed"]), (409, &json!(true)), "the old yes is not for a file that came since");
    assert!(more["members"][0]["goes"][0].as_str().unwrap().contains("second.txt"), "{more}");
    fs::write(&file, "work, and more\n").unwrap();
    let (status, again) = delete(Some(more["seen"].as_str().unwrap().into())).await;
    assert_eq!((status, &again["changed"]), (409, &json!(true)), "the old yes is not for what came since");
    assert_eq!(fs::read_to_string(&file).unwrap(), "work, and more\n");
    let there = id.clone();
    assert!(state.db.call(move |conn| crate::repo::get_session(conn, &there)).await.unwrap().is_some());
    // The yes is for this. In the last moment another file comes, by a program that had the folder open: all of it stays,
    // the conversation too, and nobody says that it is deleted. Another one, with nothing in it, was gone by then.
    let other = Worktrees::new(&data).prepare(&state.db, &ws, &id, "t0", Some("HEAD")).await.unwrap().execution_path;
    let changed = member.execution_path.clone();
    meanwhile::set(move |dir, going| late(dir, going, changed));
    let mut asked = Query::<std::collections::HashMap<String, String>>::default();
    asked.0.insert("discard".into(), again["seen"].as_str().unwrap().into());
    let refused = crate::routes::delete_session(State(state.clone()), At(id.clone()), asked).await.err().unwrap();
    assert_eq!(refused.code, Some("SESSION_FOLDERS_STAY"));
    let said = refused.message;
    assert!(said.starts_with("对话没有删：") && said.contains("t1（") && said.contains("里面又变了"), "{said}");
    assert!(said.contains("另外 1 个文件夹已经删掉了") && !other.exists(), "{said}");
    let there = id.clone();
    assert!(state.db.call(move |conn| crate::repo::get_session(conn, &there)).await.unwrap().is_some());
    assert_eq!(fs::read_to_string(member.execution_path.join("late.txt")).unwrap(), "work\n");
    assert_eq!(fs::read_to_string(&file).unwrap(), "work, and more\n");
    let one = listed(&Worktrees::new(&data), &member.execution_path);
    assert!(one.state == list::State::Left && one.note.as_ref().is_some_and(|why| why.contains("里面又变了")), "{one:?}");

    // The registration of one cannot be told: its folder does not say whose it is any more.
    let bare = Worktrees::new(&data).prepare(&state.db, &ws, &id, "t3", Some("HEAD")).await.unwrap().execution_path;
    fs::remove_file(bare.join(".git")).unwrap();
    let (status, now) = delete(None).await;
    assert!(status == 409 && now["members"][0]["goes"][0].as_str().unwrap().contains("late.txt"), "{now}");
    let (status, gone) = delete(Some(now["seen"].as_str().unwrap().into())).await;
    let stays = gone["stays"].as_array().unwrap();
    assert!(status == 200 && stays.len() == 3 && stays[0].as_str().unwrap().contains("分支 agentoffice/t1 留着"), "{gone}");
    assert!(stays[1].as_str().unwrap().starts_with("t3：文件夹删掉了；"), "{gone}");
    assert!(stays[2].as_str().unwrap().contains(list::FILE), "{gone}");
    // Who did not get that answer is told by the next one; this start has not looked for others, so it may not be all.
    let answer = crate::routes::get_session(State(state.clone()), At(id.clone()), Query(Default::default())).await.unwrap();
    assert_eq!(answer.status(), 404);
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["code"], "SESSION_NOT_FOUND");
    let left = body["left"].as_array().unwrap();
    assert!(left.len() == 2 && left[0].as_str().unwrap().starts_with("t3：它在项目仓库里的登记"), "{body}");
    assert!(body["leftUnsure"].as_str().unwrap().contains("还没有查完"), "{body}");
    assert!(!member.execution_path.exists(), "gone when the answer says so");
    let there = id.clone();
    assert!(state.db.call(move |conn| crate::repo::get_session(conn, &there)).await.unwrap().is_none());
    state.db.close();
}

/// Writes into `wanted` in the moment before it goes, whichever folder goes first.
fn late(dir: &Path, going: &Path, wanted: PathBuf) {
    if dir == wanted {
        return fs::write(going.join("late.txt"), "work\n").unwrap();
    }
    meanwhile::set(move |dir, going| late(dir, going, wanted));
}

/// The answer of the route, and what the log says of the folder that could not go.
#[tokio::test]
async fn what_stays_after_a_conversation_is_in_the_log() {
    use axum::extract::{Path as At, Query, State};
    let ws = repo("wd-log").await;
    let (data, state) = crate::orchestrator::exit_confirm::test_state("wd-log-data");
    let workspace = ws.to_string_lossy().into_owned();
    let session = state.db.call(move |conn| crate::repo::ensure_default_session(conn, &workspace, "claude")).await.unwrap();
    let id = session["id"].as_str().unwrap().to_string();
    let trees = Worktrees::new(&data);
    let member = trees.prepare(&state.db, &ws, &id, "t1", Some("HEAD")).await.unwrap();
    let target =
        Target { path: member.execution_path.clone(), workspace_path: ws.to_path_buf(), branch_name: member.branch_name, thread_id: None };
    assert!(trees.quarantine(&target, crate::worktree_quarantine::Kind::Unconfirmed, "退出未确认", &[]).await);
    crate::logging::taken_for_test();
    let answer = crate::routes::delete_session(State(state.clone()), At(id), Query(Default::default())).await.unwrap();
    assert_eq!(answer.status(), 200);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let path = member.execution_path.to_string_lossy();
    let mut lines = Vec::new();
    // Only against hanging; the clean-up goes on after the answer.
    while std::time::Instant::now() < until {
        lines.extend(crate::logging::taken_for_test());
        if let Some(line) = lines.iter().find(|line| line["fields"]["path"] == *path && line["fields"]["why"].is_string()) {
            assert_eq!(line["component"], "WORKTREE");
            assert!(line["fields"]["why"].as_str().unwrap().contains("隔离清单"), "{line}");
            assert!(member.execution_path.join("a.txt").exists());
            state.db.close();
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the log says nothing about it: {lines:?}");
}

/// That the database names no run of it is no reason to delete a candidate: the database may be another one.
#[tokio::test]
async fn a_start_lists_a_candidate_and_leaves_it() {
    let (data, state) = crate::orchestrator::exit_confirm::test_state("wd-candidate-data");
    let temp = test_dir("wd-candidate-temp");
    let checkout = temp.join("agentoffice-run-0a0b0c0d/checkout");
    fs::create_dir_all(&checkout).unwrap();
    fs::write(checkout.join(".git"), format!("gitdir: {}\n", temp.join("gone/.git/worktrees/checkout").display())).unwrap();
    fs::write(checkout.join("accepted.txt"), "not merged yet\n").unwrap();
    let before = contents(&temp);
    let mut found = crate::orchestrator::orphans::unaccounted(&temp, crate::orchestrator::orphans::owner_of(&temp), &[]).unwrap();
    found.iter_mut().for_each(|kept| kept.path.push("checkout"));
    let trees = Worktrees::new(&data);
    super::super::unused::list_on_start(&state, trees.clone(), tokio::spawn(async { Ok(found) })).await.unwrap();
    let one = listed(&trees, &checkout);
    assert!(one.state == State::Left && one.why.contains("够不着"), "{one:?}");
    assert_eq!(contents(&temp), before);
    state.db.close();
}
