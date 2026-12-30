//! What goes with a conversation: real repositories, real folders.

use super::super::leftovers::tests::{Place, commit, contents, leave, run, shut};
use super::super::removing::meanwhile;
use super::super::{git, tests::Outsider, tests::repo};
use super::*;
use crate::util::test_dir;

fn of<'a>(left: &'a [Left], name: &str) -> &'a Left {
    left.iter().find(|l| l.name() == name).unwrap_or_else(|| panic!("{name}: {left:?}"))
}

fn yes(left: &Left) -> Option<Confirmed> {
    if let Fate::Seen(seen) = &left.fate { Some(Confirmed::in_a_test(Some(seen.clone()))) } else { None }
}

/// As the route does it: a yes to what was seen.
async fn give_up(trees: &Worktrees, told: &[Left]) -> Vec<Kept> {
    let told: Vec<_> = told.iter().map(|l| (l.clone(), yes(l))).collect();
    let given = trees.give_up("s1", &told).await;
    given.cleaned.stay
}

fn listed(trees: &Worktrees, path: &Path) -> Leftover {
    let all = trees.list_of_leftovers().entries().unwrap();
    all.iter().find(|one| own_key(&one.path) == own_key(path)).cloned().unwrap_or_else(|| panic!("{path:?} is not in {all:?}"))
}

fn nothing_listed(trees: &Worktrees) -> bool {
    trees.list_of_leftovers().entries().unwrap().is_empty()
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

    let left = place.trees.left_by("s1").await.unwrap();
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
    assert_eq!(seen(&left), seen(&place.trees.left_by("s1").await.unwrap()), "and says the same twice");
    let there = still_there(&left);
    let branches: Vec<&String> = there.iter().filter(|line| line.starts_with("分支 ")).collect();
    assert!(branches.len() == 1 && branches[0].contains("agentoffice/t0、") && branches[0].contains("agentoffice/untouched"), "{there:?}");
    assert!(there.iter().any(|line| line.starts_with("t3：有提交还没有合入")), "{there:?}");

    // Without a yes nothing goes, not even the one with nothing in it; the log says so, and the list says nothing: the
    // conversation is there.
    crate::logging::taken_for_test();
    let given = place.trees.give_up("s1", &[]).await;
    assert_eq!(given.failed().len(), cases.len() + 1, "{given:?}");
    assert_eq!(contents(place.trees.base()), before);
    let lines = crate::logging::taken_for_test();
    let line = lines.iter().find(|line| line["fields"]["path"] == *untouched.to_string_lossy()).expect("it is in the log");
    assert!(line["fields"]["why"].as_str().unwrap().contains("没有给你看过"), "{line}");
    assert!(nothing_listed(&place.trees));

    let left = place.trees.left_by("s1").await.unwrap();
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
    let left = place.trees.left_by("s1").await.unwrap();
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

    let left = place.trees.left_by("s1").await.unwrap();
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
    let left = place.trees.left_by("s1").await.unwrap();
    let odd = of(&left, "odd");
    assert!(odd.asks() && !odd.unclear.is_empty(), "{odd:?}");

    // What git named is not told a second time.
    for dir in &dirs {
        fs::remove_file(dir.join("vendor/lib/unseen.c")).unwrap();
    }
    fs::remove_file(dirs[2].join("a.txt")).unwrap();
    let left = place.trees.left_by("s1").await.unwrap();
    assert!(!of(&left, "alone").asks() && of(&left, "committed").goes.is_empty(), "{left:?}");
    assert!(["changed", "ignored"].iter().all(|thread| of(&left, thread).goes.len() == 1), "{left:?}");
}

#[tokio::test]
async fn what_was_written_over_with_its_old_time_is_not_what_was_told() {
    let place = Place::new("wd-time").await;
    let dir = place.member("s1", "t1").await.execution_path;
    let file = dir.join("new.txt");
    fs::write(&file, "work\n").unwrap();
    let told = place.trees.left_by("s1").await.unwrap();
    let at = fs::metadata(&file).unwrap().modified().unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    fs::write(&file, "WORK\n").unwrap();
    let times = fs::FileTimes::new().set_modified(at);
    // POSIX has the time of the last change. Windows only tells one that was made anew, and for 15 s not even that.
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, at + Duration::from_secs(1));
    fs::File::options().write(true).open(&file).unwrap().set_times(times).unwrap();
    assert_ne!(seen(&told), seen(&place.trees.left_by("s1").await.unwrap()));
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

    let left = place.trees.left_by("s1").await.unwrap();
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
    let told = place.trees.left_by("s1").await.unwrap();

    // Written to again: the same file, so the same words.
    fs::write(dir.join("new.txt"), "work, and more\n").unwrap();
    let now = place.trees.left_by("s1").await.unwrap();
    assert_eq!(told[0].goes, now[0].goes);
    assert_ne!(seen(&told), seen(&now));
    // The same file again, now committed; and one more commit.
    let (was, mut digests) = (seen(&now), vec![seen(&told)]);
    commit(&dir, "one.txt").await;
    digests.push(seen(&place.trees.left_by("s1").await.unwrap()));
    commit(&dir, "two.txt").await;
    digests.push(seen(&place.trees.left_by("s1").await.unwrap()));
    assert!(!digests.contains(&was) && digests[1] != digests[2], "{digests:?}");

    let kept = give_up(&place.trees, &told).await;
    assert_eq!(kept.len(), 1, "the folder stays, and it is told");
    assert!(kept[0].why.contains("里面又变了"), "{kept:?}");
    assert_eq!(fs::read_to_string(dir.join("new.txt")).unwrap(), "work, and more\n", "under its own name");

    // In the last moment, by somebody who had a file open there.
    let told = place.trees.left_by("s1").await.unwrap();
    meanwhile::set(|_, going| fs::write(going.join("late.txt"), "work\n").unwrap());
    let kept = give_up(&place.trees, &told).await;
    assert_eq!(kept.len(), 1, "the folder stays, and it is told");
    assert!(kept[0].why.contains("里面又变了"), "{kept:?}");
    assert!(dir.join("late.txt").exists());

    // A member that began after the user was asked.
    let another = place.member("s1", "t2").await.execution_path;
    fs::write(another.join("new.txt"), "work\n").unwrap();
    let told = vec![of(&place.trees.left_by("s1").await.unwrap(), "t1").clone()];
    let kept = give_up(&place.trees, &told).await;
    assert_eq!(kept.iter().map(|k| &k.path).collect::<Vec<_>>(), [&another]);
    assert!(dir.join("late.txt").exists() && another.join("new.txt").exists(), "the conversation stays, and so all of it");
    assert!(nothing_listed(&place.trees));
}

/// Whether it changed after the yes could not be told, so the yes is not for it.
#[tokio::test]
async fn a_folder_that_was_not_seen_as_a_whole_stays_and_that_is_told() {
    let place = Place::new("wd-slow").await;
    let dir = place.dir("t1").await;
    let left = place.trees.left_by_within("s1", Duration::ZERO).await.unwrap();
    let one = &left[0];
    assert!(one.asks() && one.goes.is_empty() && one.unclear.is_empty(), "nothing of it is lost: {one:?}");
    assert!(one.stays[0].contains("没能及时看完") && one.stays[0].contains("会留着不删"), "{one:?}");
    let kept = give_up(&place.trees, &left).await;
    assert!(kept.len() == 1 && kept[0].why.contains("没能看全"), "{kept:?}");
    assert!(dir.join("a.txt").exists() && listed(&place.trees, &dir).why.contains("没能看全"));
    // There was time for it now.
    assert_eq!(give_up(&place.trees, &place.trees.left_by("s1").await.unwrap()).await, vec![]);
    assert!(!dir.exists());
}

#[tokio::test]
async fn a_quarantined_folder_and_what_the_kernel_did_not_put_there_stay() {
    let place = Place::new("wd-quarantine").await;
    let member = place.member("s1", "t1").await;
    let dir = member.execution_path.clone();
    fs::write(dir.join("new.txt"), "work\n").unwrap();
    place.quarantine(&member).await;
    let left = place.trees.left_by("s1").await.unwrap();
    let one = of(&left, "t1");
    assert!(one.asks() && !one.whole() && one.stays[0].contains("它在隔离清单里（") && one.stays[0].contains("会留着不删"), "{one:?}");
    let note = place.trees.base().join("s1/note.txt");
    fs::write(&note, "mine\n").unwrap();
    let left = place.trees.left_by("s1").await.unwrap();
    let one = of(&left, "note.txt");
    assert!(one.asks() && matches!(one.fate, Fate::Seen(_)) && one.unclear[0].contains("不是普通的文件夹"), "{one:?}");
    // Written to after that: the yes is not for it, as with a folder.
    fs::write(&note, "mine, and more\n").unwrap();

    let kept = give_up(&place.trees, &left).await;
    assert!(kept.len() == 2 && kept.iter().any(|k| k.path == dir && k.why.contains("隔离清单")), "{kept:?}");
    assert!(kept.iter().any(|k| k.path == note && k.why.contains("里面又变了")), "{kept:?}");
    assert!(note.exists() && dir.join("new.txt").exists());
    assert!(nothing_listed(&place.trees), "the conversation is there still");
    assert_eq!(give_up(&place.trees, &place.trees.left_by("s1").await.unwrap()).await.len(), 1, "seen as it is now, it goes");
    assert!(!note.exists() && listed(&place.trees, &dir).state == State::Left);

    // A stop left it under its other name; it is quarantined by its own.
    let going = dir.with_file_name(format!("t1{GOING}"));
    fs::rename(&dir, &going).unwrap();
    let left = place.trees.left_by("s1").await.unwrap();
    assert!(matches!(of(&left, "t1").fate, Fate::Quarantined(_)));
    assert_eq!(give_up(&place.trees, &left).await.len(), 1);
    fs::rename(&going, &dir).unwrap();

    // Quarantined after the look: the yes was for one whose member had ended.
    let member = place.member("s1", "t2").await;
    let left = place.trees.left_by("s1").await.unwrap();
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
    let told = place.trees.left_by("s1").await.unwrap().into_iter().map(|l| (l, None)).collect::<Vec<_>>();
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
    let told: Vec<_> = place.trees.left_by("s1").await.unwrap();
    let Fate::Seen(seen) = &told[0].fate else { panic!("{told:?}") };
    let yes = Confirmed::in_a_test(Some(seen.clone()));
    let given = place.trees.give_up("s1", &[(told[0].clone(), Some(yes))]).await;
    assert!(!dir.exists() && place.registered("t1").await);
    assert_eq!((given.gone.len(), given.refusal()), (1, None));
    let said = given.still_registered();
    assert!(said.len() == 1 && said[0].starts_with("t1：文件夹不在了；它在项目仓库里的登记可能还留着"), "{said:?}");
    let one = listed(&place.trees, &dir);
    assert!(one.state == State::Removed && one.still_registered, "{one:?}");
    // When another one could not go, this is told with it.
    let failed = vec![Kept { path: dir.with_file_name("t2"), why: "x".into() }];
    let cleaned = Cleaned { stay: failed, ..given.cleaned };
    assert!(Given { cleaned, ..given }.refusal().unwrap().contains(&said[0]));
}

/// What is in the folder of the conversation cannot be told: that is not nothing. Nothing is touched, and what cannot be
/// looked at, why and what to do is said.
#[tokio::test]
async fn a_conversation_that_cannot_be_looked_into_stays() {
    let place = Place::new("wd-no-look").await;
    let dir = place.trees.base().join("s1");
    fs::create_dir_all(place.trees.base()).unwrap();
    fs::write(&dir, "not a folder\n").unwrap();
    assert!(place.trees.left_by("s1").await.unwrap_err().contains("是一个文件或联接"));
    let given = place.trees.give_up("s1", &[]).await;
    let said = given.refusal().unwrap();
    assert!(
        said.starts_with("对话没有删，什么都没有动") && said.contains("是一个文件或联接") && said.contains(&dir.display().to_string()),
        "{said}"
    );
    assert_eq!(fs::read_to_string(&dir).unwrap(), "not a folder\n");
    assert!(nothing_listed(&place.trees));
}

/// A place that is behind a link that leads nowhere for now, and a folder that has another name for now, are not empty: not
/// before anything goes, and not afterwards either.
#[tokio::test]
async fn a_place_that_is_out_of_reach_or_renamed_is_not_empty() {
    let place = Place::new("wd-away").await;
    let volumes = test_dir("wd-away-volumes");
    let (usb, unplugged) = (volumes.join("usb"), volumes.join("unplugged"));
    fs::create_dir(&usb).unwrap();
    crate::util::dir_link(place.trees.base(), &usb);
    let dir = place.dir("t1").await;
    fs::write(dir.join("w.txt"), "work\n").unwrap();
    let whole = place.trees.base().join("s1");
    let renamed = place.trees.base().join(format!("s1{GOING}"));
    for (from, to, why) in [(&usb, &unplugged, "现在够不着"), (&whole, &renamed, "它现在叫 s1.deleting")] {
        fs::rename(from, to).unwrap();
        let (left, given) = (place.trees.left_by("s1").await, place.trees.give_up("s1", &[]).await);
        let mut after = Given::default();
        place.trees.look_again("s1", &mut after);
        fs::rename(to, from).unwrap();
        assert!(left.unwrap_err().contains(why));
        assert!(given.refusal().is_some_and(|said| said.contains("什么都没有动") && said.contains(why)), "{given:?}");
        assert!(after.refusal().is_some_and(|said| said.contains(why)), "{after:?}");
    }
    assert!(place.trees.left_by("s1").await.unwrap()[0].goes[0].contains("w.txt"));
}

/// Before the first one goes: what cannot be told is no leave to go on with the others.
#[test]
fn what_cannot_be_looked_at_or_asked_is_not_free() {
    let error = |kind| Err(std::io::Error::from(kind));
    assert!(is_no_folder(error(std::io::ErrorKind::PermissionDenied)).unwrap_err().contains("有的内容读不了"));
    assert_eq!(is_no_folder(error(std::io::ErrorKind::NotFound)), Ok(false));
    assert!(not_in_use(Occupancy::Unknown("x".into())).unwrap_err().contains("没能确认有没有程序在用它：x"));
    assert!(not_in_use(Occupancy::InUse(vec![])).is_err() && not_in_use(Occupancy::Idle).is_ok());
}

/// The folder of a member is there and a program is in it: that is said, and it is not quarantined for it. When the
/// program is gone the user is asked from the start.
#[tokio::test]
async fn a_folder_in_use_refuses_and_leaves_no_trace() {
    let place = Place::new("wd-in-use").await;
    let (one, two) = (place.dir("t1").await, place.dir("t2").await);
    fs::write(two.join("w.txt"), "work\n").unwrap();
    let before = contents(place.trees.base());
    let left = place.trees.left_by("s1").await.unwrap();
    let inside = Outsider::start(&two);
    let kept = give_up(&place.trees, &left).await;
    drop(inside);
    assert!(kept.len() == 1 && kept[0].path == two && kept[0].why.contains("有程序正在用它"), "{kept:?}");
    assert!(!kept[0].why.contains("隔离"), "{kept:?}");
    assert_eq!(contents(place.trees.base()), before, "the other one is there, too");
    assert!(place.trees.quarantine_list().list().await.is_empty() && nothing_listed(&place.trees));
    let again = place.trees.left_by("s1").await.unwrap();
    assert!(of(&again, "t2").goes[0].contains("w.txt") && seen(&again) == seen(&left), "{again:?}");
    assert_eq!(give_up(&place.trees, &again).await, vec![]);
    assert!(!one.exists() && !two.exists());
}

/// What a refusal in the last moment leaves on the list is what was there: the entry of before, or none.
#[tokio::test]
async fn a_refusal_in_the_last_moment_leaves_the_list_as_it_was() {
    let place = Place::new("wd-as-before").await;
    let dir = place.dir("t1").await;
    let refuse = async || {
        let left = place.trees.left_by("s1").await.unwrap();
        meanwhile::set(|_, going| fs::write(going.join("late.txt"), "work\n").unwrap());
        assert!(give_up(&place.trees, &left).await[0].why.contains("里面又变了"));
        fs::remove_file(dir.join("late.txt")).unwrap();
    };
    refuse().await;
    assert!(nothing_listed(&place.trees));
    // A start has put it down, and found its conversation since.
    let list = place.trees.list_of_leftovers();
    place.trees.put_down_kept("s1", &[Kept { path: dir.clone(), why: "x".into() }]).unwrap();
    list.change(|all| all[0].state = State::Used).unwrap();
    let before = list.entries().unwrap();
    refuse().await;
    assert_eq!(serde_json::to_value(list.entries().unwrap()).unwrap(), serde_json::to_value(before).unwrap());
}

/// They go in the order in which the user is told of them, whatever order the folder lists them in (`entries_of` turns it
/// round in tests); what a stop left half deleted goes before them.
#[tokio::test]
async fn they_go_by_name_whatever_order_they_are_listed_in() {
    let place = Place::new("wd-order").await;
    let mut names = Vec::new();
    for name in ["t3", "t1", "t2", "t9"] {
        names.push(place.dir(name).await);
    }
    names.sort();
    let left = place.trees.left_by("s1").await.unwrap();
    assert_eq!(left.iter().map(|one| one.path.clone()).collect::<Vec<_>>(), names);
    let half = names[3].with_file_name(format!("t9{GOING}"));
    fs::rename(&names[3], &half).unwrap();
    let listed = [&half, &names[0], &names[1], &names[2]].map(|path| path.clone());
    assert_eq!(place.trees.entries_of("s1").unwrap(), listed);
    fs::rename(&half, &names[3]).unwrap();
    let told: Vec<_> = left.into_iter().map(|one| (one.clone(), yes(&one))).collect();
    let given = place.trees.give_up("s1", &told).await;
    assert!(given.refusal().is_none() && given.gone == names, "{given:?}");
}

/// After the first one that cannot go no other one goes, and how many were not touched is said.
#[tokio::test]
async fn after_one_that_cannot_go_the_others_are_left_alone() {
    let place = Place::new("wd-spared").await;
    let dirs = [place.dir("t1").await, place.dir("t2").await, place.dir("t3").await];
    let left = place.trees.left_by("s1").await.unwrap();
    // Of the first one, before the last look at it.
    meanwhile::set(|_, going| fs::write(going.join("late.txt"), "work\n").unwrap());
    let told: Vec<_> = left.into_iter().map(|one| (one.clone(), yes(&one))).collect();
    let given = place.trees.give_up("s1", &told).await;
    assert!(dirs.iter().all(|dir| dir.exists()) && given.gone.is_empty() && given.spared == 2, "{given:?}");
    assert!(dirs[0].join("late.txt").exists(), "the first by name is the first to go: {given:?}");
    assert!(given.refusal().is_some_and(|said| said.contains("里面又变了")), "{given:?}");
}

/// A refusal says of a branch that it stays only when it was found.
#[tokio::test]
async fn a_branch_that_was_not_there_is_not_said_to_stay() {
    let place = Place::new("wd-no-branch").await;
    let (one, two) = (place.dir("t1").await, place.dir("t2").await);
    run(&one, &["checkout", "-q", "--detach"]).await;
    run(&place.ws, &["branch", "-D", "agentoffice/t1"]).await;
    let left = place.trees.left_by("s1").await.unwrap();
    let late = two.join("late.txt");
    meanwhile::set(move |_, _| fs::write(late, "work\n").unwrap());
    let told: Vec<_> = left.into_iter().map(|one| (one.clone(), yes(&one))).collect();
    let said = place.trees.give_up("s1", &told).await.refusal().unwrap();
    assert!(!one.exists() && two.exists() && said.contains("另外 1 个文件夹已经删掉了") && !said.contains("分支"), "{said}");
}

/// Not all of it was seen: what was is told, and that there may be more.
#[test]
fn what_was_seen_of_a_folder_is_told_when_it_was_not_all() {
    let report = Report { lost: vec!["b.txt".into()], unclear: vec!["超时".into()], ..Report::default() };
    let one = Left::new("/w/s1/t1".into(), report, None);
    assert!(!one.whole() && one.asks() && one.goes == ["b.txt"], "{one:?}");
    assert!(one.stays[0].contains("里面没能看全（超时），会留着不删"), "{one:?}");
}

/// One that came while the others went would be left behind without a word.
#[tokio::test]
async fn what_comes_while_the_others_go_keeps_the_conversation() {
    let place = Place::new("wd-came").await;
    let dir = place.dir("t1").await;
    let left = place.trees.left_by("s1").await.unwrap();
    let new = dir.with_file_name("t9");
    let at = new.clone();
    meanwhile::set(move |_, _| fs::create_dir(&at).unwrap());
    let kept = give_up(&place.trees, &left).await;
    assert!(kept.len() == 1 && kept[0].path == new && kept[0].why.contains("没有给你看过"), "{kept:?}");
    assert!(new.exists() && !dir.exists());
}

/// A quarantine list that cannot be read is not an empty one.
#[tokio::test]
async fn a_quarantine_list_that_cannot_be_read_keeps_the_folder() {
    let place = Place::new("wd-no-list").await;
    let dir = place.dir("t1").await;
    let left = place.trees.left_by("s1").await.unwrap();
    place.trees.quarantine_list().broken_for_test();
    let now = place.trees.left_by("s1").await.unwrap();
    assert!(!now[0].whole() && now[0].asks() && now[0].stays[0].contains("隔离清单读不全"), "{now:?}");
    let kept = give_up(&place.trees, &left).await;
    assert!(kept.len() == 1 && kept[0].why.contains("隔离清单读不全") && dir.exists(), "{kept:?}");
}

/// A folder that went before, by whomever, and is registered still: that is something left, whatever the list said of it at
/// the last start. When the registration is gone as well, nothing is.
#[tokio::test]
async fn a_registration_from_before_is_told_with_the_conversation() {
    let place = Place::new("wd-before").await;
    let gone = place.dir("t1").await;
    let list = place.trees.list_of_leftovers();
    place.trees.put_down_kept("s1", &[Kept { path: gone.clone(), why: "x".into() }]).unwrap();
    fs::remove_dir_all(&gone).unwrap();
    for state in [State::Left, State::Gone, State::Used] {
        list.change(|all| (all[0].state, all[0].still_registered) = (state, false)).unwrap();
        let given = place.trees.give_up("s1", &[]).await;
        assert_eq!(given.refusal(), None);
        let said = given.stays(list.path());
        assert!(said.len() == 2 && said[0].starts_with("t1：") && said[0].contains("登记还留着"), "{said:?}");
        let one = listed(&place.trees, &gone);
        assert!(one.state == State::Gone && one.still_registered && place.trees.left_of("s1").0.len() == 2, "{one:?}");
    }
    // Its project cannot be asked: it may be.
    let away = place.ws.with_extension("away");
    fs::rename(&*place.ws, &away).unwrap();
    let said = place.trees.give_up("s1", &[]).await.stays(list.path());
    fs::rename(&away, &*place.ws).unwrap();
    assert!(said.len() == 2 && said[0].contains("可能还留着"), "{said:?}");

    run(&place.ws, &["worktree", "prune"]).await;
    assert_eq!(place.trees.give_up("s1", &[]).await.stays(list.path()), Vec::<String>::new());
}

/// A list that broke was put aside, and what was on it is on no other. What stays is not on a list to rely on then: nothing
/// goes until the user has seen to it. When nothing stays, that something may be missing is told.
#[tokio::test]
async fn a_list_that_was_put_aside_keeps_what_has_to_be_on_one() {
    let place = Place::new("wd-aside").await;
    let (idle, member) = (place.dir("t2").await, place.member("s1", "t1").await);
    place.quarantine(&member).await;
    let left = place.trees.left_by("s1").await.unwrap();
    let list = place.trees.list_of_leftovers();
    let aside = list.path().with_file_name("worktree-leftovers.broken-1.json");
    fs::write(&aside, "{ no list").unwrap();
    let told = || left.iter().map(|one| (one.clone(), yes(one))).collect::<Vec<_>>();
    let said = place.trees.give_up("s1", &told()).await.refusal().unwrap();
    assert!(said.contains("什么都没有动") && said.contains("以前的清单坏了") && said.contains(&aside.display().to_string()), "{said}");
    assert!(idle.exists() && member.execution_path.exists() && nothing_listed(&place.trees));
    let said = place.trees.give_up("s2", &[]).await.stays(list.path());
    assert!(said.len() == 1 && said[0].contains("以前的清单坏了"), "{said:?}");
    fs::remove_file(&aside).unwrap();
    let given = place.trees.give_up("s1", &told()).await;
    assert!(given.refusal().is_none() && !idle.exists() && member.execution_path.exists(), "{given:?}");
    assert_eq!(listed(&place.trees, &member.execution_path).state, State::Left);
}

/// A list that cannot be read is not one with nothing on it.
#[tokio::test]
async fn an_unreadable_list_of_leftovers_is_told() {
    let place = Place::new("wd-unread").await;
    let list = place.trees.list_of_leftovers();
    let given = place.trees.give_up("s1", &[]).await;
    assert_eq!(given.stays(list.path()), Vec::<String>::new());
    fs::create_dir_all(list.path().parent().unwrap()).unwrap();
    fs::write(list.path(), "{ no list").unwrap();
    let given = place.trees.give_up("s1", &[]).await;
    let said = given.stays(list.path());
    assert!(given.refusal().is_none() && said.len() == 1 && said[0].contains("读不了") && said[0].contains("还有没有登记"), "{said:?}");
}

/// The yes is to all that was told: also to which branch stays, and to words that no file stands for.
#[test]
fn a_digest_is_of_all_that_was_told() {
    let one = Left {
        path: "/w/s1/t1".into(),
        goes: vec!["a".into()],
        unclear: vec![],
        stays: vec![],
        branch: Some(("agentoffice/t1".into(), "/p".into())),
        fate: Fate::Seen("0".repeat(64)),
    };
    let was = seen(std::slice::from_ref(&one));
    let others = [
        Left { branch: None, ..one.clone() },
        Left { branch: Some(("agentoffice/t1".into(), "/q".into())), ..one.clone() },
        Left { goes: vec!["b".into()], ..one.clone() },
        Left { unclear: vec!["c".into()], ..one.clone() },
        Left { stays: vec!["d".into()], ..one.clone() },
        Left { fate: Fate::Seen("1".repeat(64)), ..one.clone() },
    ];
    for other in others {
        assert_ne!(seen(std::slice::from_ref(&other)), was, "{other:?}");
    }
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
    let left = trees.left_by("s1").await.unwrap();
    assert_eq!(give_up(trees, &left).await.len(), 1);
    let (said, unsure) = trees.left_of("s1");
    assert!(said.len() == 2 && said[0].starts_with("t1：成员的文件夹") && said[0].contains("隔离清单"), "{said:?}");
    assert!(said[1].contains(&list.path().display().to_string()) && unsure.is_none(), "{said:?}, {unsure:?}");
    assert_eq!(trees.left_of("s2"), (vec![], None), "of another conversation");

    // When it cannot be put down, the conversation stays, and so does what could go.
    let idle = place.dir("t2").await;
    let left = trees.left_by("s1").await.unwrap();
    let before = list.entries().unwrap();
    let lock = list.path().with_extension("lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    let told: Vec<_> = left.into_iter().map(|one| (one.clone(), yes(&one))).collect();
    let given = trees.give_up("s1", &told).await;
    let said = given.refusal().unwrap();
    assert!(said.contains("对话没有删，什么都没有动") && said.contains("锁不上"), "{said}");
    assert!(said.contains(&member.execution_path.display().to_string()), "{said}");
    assert!(idle.exists() && member.execution_path.exists() && given.gone.is_empty());
    assert_eq!(serde_json::to_value(list.entries().unwrap()).unwrap(), serde_json::to_value(before).unwrap());
}

/// A start marks an entry whose conversation is there. When that is deleted and the folder stays, it is left over again.
#[tokio::test]
async fn what_stays_is_left_over_whatever_the_list_said() {
    let place = Place::new("wd-again").await;
    let dir = place.dir("t1").await;
    place.trees.put_down_kept("s1", &[Kept { path: dir.clone(), why: "x".into() }]).unwrap();
    for state in [State::Used, State::Gone, State::Removed] {
        place.trees.list_of_leftovers().change(|all| all[0].state = state).unwrap();
        assert_eq!(give_up(&place.trees, &place.trees.left_by_within("s1", Duration::ZERO).await.unwrap()).await.len(), 1);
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
    assert!(said.contains("另外 1 个文件夹已经删掉了，分支 agentoffice/t0 留着") && !other.exists(), "{said}");
    let there = id.clone();
    assert!(state.db.call(move |conn| crate::repo::get_session(conn, &there)).await.unwrap().is_some());
    assert_eq!(fs::read_to_string(member.execution_path.join("late.txt")).unwrap(), "work\n");
    assert_eq!(fs::read_to_string(&file).unwrap(), "work, and more\n");
    let all = Worktrees::new(&data).list_of_leftovers().entries().unwrap();
    assert!(all.len() == 1 && all[0].state == list::State::Removed, "of the one that is there it says nothing: {all:?}");

    // The registration of one cannot be told: its folder does not say whose it is any more.
    let bare = Worktrees::new(&data).prepare(&state.db, &ws, &id, "t3", Some("HEAD")).await.unwrap().execution_path;
    fs::remove_file(bare.join(".git")).unwrap();
    let (status, now) = delete(None).await;
    assert!(status == 409 && now["members"][0]["goes"][0].as_str().unwrap().contains("late.txt"), "{now}");
    let (status, gone) = delete(Some(now["seen"].as_str().unwrap().into())).await;
    let stays = gone["stays"].as_array().unwrap();
    assert!(status == 200 && stays.len() == 3 && stays[0].as_str().unwrap().contains("分支 agentoffice/t1 留着"), "{gone}");
    assert!(stays[1].as_str().unwrap().starts_with("t3：文件夹不在了；"), "{gone}");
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
    let target = crate::worktree_quarantine::Target {
        path: member.execution_path.clone(),
        workspace_path: ws.to_path_buf(),
        branch_name: member.branch_name,
        thread_id: None,
    };
    assert!(trees.quarantine(&target, crate::worktree_quarantine::Kind::Unconfirmed, "退出未确认", &[]).await);
    crate::logging::taken_for_test();
    let told = trees.left_by(&id).await.unwrap();
    let asked = crate::routes::delete_session(State(state.clone()), At(id.clone()), Query(Default::default())).await.unwrap();
    assert_eq!(asked.status(), 409, "nobody looked into it: the user is asked");
    let asked = axum::body::to_bytes(asked.into_body(), usize::MAX).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&asked).unwrap()["members"][0]["whole"], false);
    let yes = Query([("discard".to_string(), seen(&told))].into_iter().collect());
    let answer = crate::routes::delete_session(State(state.clone()), At(id), yes).await.unwrap();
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

/// Folders that cannot be looked into: the route keeps the conversation, whatever the request agrees to.
#[tokio::test]
async fn the_route_keeps_a_conversation_it_cannot_look_into() {
    let at = Route::new("wd-route-blind").await;
    let dir = Worktrees::new(&at.data).base().join(&at.id);
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    fs::write(&dir, "not a folder\n").unwrap();
    for discard in [None, Some("0".repeat(64)), Some(seen(&[]))] {
        let refused = at.delete(discard).await.unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code), (409, Some("SESSION_FOLDERS_STAY")));
        assert!(refused.message.contains("是一个文件或联接") && refused.message.contains("然后再删一次"), "{}", refused.message);
        assert!(at.there().await);
    }
}

/// That is no dead end: what cannot be read, why and what to do is said, and once it can be read again the user is asked as
/// ever, and the conversation goes.
#[tokio::test]
async fn a_conversation_goes_once_its_folders_can_be_read_again() {
    let at = Route::new("wd-route-again").await;
    let dir = at.member("t1").await;
    fs::write(dir.join("w.txt"), "work\n").unwrap();
    let place = dir.parent().unwrap().to_path_buf();
    if shut(&place, true) {
        let refused = at.delete(None).await;
        shut(&place, false);
        let refused = refused.unwrap_err();
        assert_eq!(refused.code, Some("SESSION_FOLDERS_STAY"));
        for words in [&*place.to_string_lossy(), "os error", "把盘接回来、把权限改回来，或者关掉占着它的程序"] {
            assert!(refused.message.contains(words), "{words}: {}", refused.message);
        }
        assert!(at.there().await && dir.join("w.txt").exists());
    }
    assert_eq!(at.delete(None).await.unwrap(), 409, "the user is asked");
    let left = Worktrees::new(&at.data).left_by(&at.id).await.unwrap();
    assert!(left[0].goes[0].contains("w.txt"), "{left:?}");
    assert_eq!(at.delete(Some(seen(&left))).await.unwrap(), 200);
    assert!(!at.there().await && !dir.exists());
}

/// The project has lost its own git folder for now, or git does not like it, and there is a repository above. That one has
/// no registration and no branch of a member, which says nothing: both may be there still, the user is told so, and the
/// list keeps it.
#[tokio::test]
async fn a_repository_above_the_project_does_not_answer_for_a_conversation() {
    for (how, state, known) in [
        ("away", State::Left, true),
        ("away", State::Gone, false),
        ("away", State::Used, false),
        ("no refs", State::Left, true),
        ("no refs", State::Used, false),
        ("empty HEAD", State::Left, true),
        ("empty HEAD", State::Used, false),
    ] {
        let at = Route::new("wd-above").await;
        let (app, trees) = (at.ws.join("app"), Worktrees::new(&at.data));
        fs::create_dir(&app).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "test@example.invalid"],
            &["config", "user.name", "Test"],
            &["config", "commit.gpgsign", "false"],
        ] {
            run(&app, args).await;
        }
        commit(&app, "app.txt").await;
        let member = async |thread| trees.prepare(&at.state.db, &app, &at.id, thread, Some("HEAD")).await.unwrap().execution_path;
        let (gone, here) = (member("t1").await, member("t2").await);
        trees.put_down_kept(&at.id, &[Kept { path: gone.clone(), why: "x".into() }]).unwrap();
        fs::remove_dir_all(&gone).unwrap();
        let list = trees.list_of_leftovers();
        let as_it_was = |all: &mut Vec<Leftover>| {
            all[0].state = state;
            all[0].registration = all[0].registration.take().filter(|_| known);
        };
        list.change(as_it_was).unwrap();
        let own = match how {
            "away" => app.join(".git"),
            "no refs" => app.join(".git/refs"),
            _ => app.join(".git/HEAD"),
        };
        let kept = app.join("kept");
        fs::rename(&own, &kept).unwrap();
        if how == "empty HEAD" {
            fs::write(&own, "").unwrap();
        }

        assert_eq!(at.delete(None).await.unwrap(), 409);
        let left = trees.left_by(&at.id).await.unwrap();
        assert!(left[0].unclear.iter().any(|line| line.contains("没能确认分支 agentoffice/t2 还在不在")), "{how}: {left:?}");
        let (status, answer) = at.answer(Some(seen(&left))).await.unwrap();
        assert!(status == 200 && !here.exists(), "{answer}");
        let stays: Vec<&str> = answer["stays"].as_array().unwrap().iter().map(|line| line.as_str().unwrap()).collect();
        list.checked(Some(Ok(1)));
        assert!(!list.read().nothing(), "{how}");
        // And so it is.
        if how == "empty HEAD" {
            fs::remove_file(&own).unwrap();
        }
        fs::rename(&kept, &own).unwrap();
        let known = git(&app, &["worktree", "list"]).await.stdout;
        assert!(known.contains("/t1 ") && known.contains("/t2 "), "{how}: {known}");
        for (thread, dir, state) in [("t1", &gone, State::Gone), ("t2", &here, State::Removed)] {
            let still = |line: &str| line.contains("登记可能还留着") || line.contains("登记还留着");
            let told = |line: &&str| line.starts_with(&format!("{thread}：文件夹不在了；")) && still(line);
            assert!(stays.iter().any(told), "{how}, {thread}: {stays:?}");
            let one = listed(&trees, dir);
            assert!(one.state == state && one.still_registered && one.note.as_deref().is_some_and(still), "{how}: {one:?}");
        }
    }
}

/// Nor is it said that there is no branch when git says nothing of the project, or when nobody knows where the member was
/// registered, so that the answer may be one of another repository.
#[tokio::test]
async fn a_branch_nobody_can_tell_of_is_not_left_out() {
    let at = Route::new("wd-unsure").await;
    let dir = at.member("t1").await;
    let known = item(&dir);
    assert!(branch_of(&known).await.unwrap().is_some());
    let unknown = Item { path: dir.clone(), repository: Some(at.ws.to_path_buf()), registration: None };
    let said = branch_of(&unknown).await.unwrap_err();
    assert!(said.contains("没能确认分支 agentoffice/t1 还在不在"), "{said}");
    fs::write(at.ws.join(".git/config"), "[core\n").unwrap();
    let said = branch_of(&known).await.unwrap_err();
    assert!(said.contains("没能确认分支 agentoffice/t1 还在不在"), "{said}");
}

/// A project that is a folder of a repository has no git folder of its own, and nothing is wrong with that: its members go
/// with the conversation, and when nothing is registered any more nothing is said to be.
#[tokio::test]
async fn a_project_inside_a_repository_loses_its_conversation_as_ever() {
    let at = Route::new("wd-inside").await;
    let (sub, trees) = (at.ws.join("sub"), Worktrees::new(&at.data));
    fs::create_dir(&sub).unwrap();
    commit(&at.ws, "sub/b.txt").await;
    let member = async |thread| trees.prepare(&at.state.db, &sub, &at.id, thread, Some("HEAD")).await.unwrap().execution_path;
    let (gone, here) = (member("t1").await, member("t2").await);
    trees.put_down_kept(&at.id, &[Kept { path: gone.clone(), why: "x".into() }]).unwrap();
    // As an entry from the quarantine list has it. Where the folder was registered is known, so that place is asked.
    trees.list_of_leftovers().change(|all| all[0].repository = Some(sub.clone())).unwrap();
    fs::remove_dir_all(&gone).unwrap();
    run(&at.ws, &["worktree", "prune", "--expire", "now"]).await;
    let (status, answer) = at.answer(None).await.unwrap();
    assert!(status == 200 && !here.exists() && !at.there().await, "{answer}");
    let stays = answer["stays"].as_array().unwrap();
    assert!(stays.len() == 1 && stays[0].as_str().unwrap().starts_with("分支 agentoffice/t2 留着"), "{answer}");
    let known = git(&at.ws, &["worktree", "list"]).await.stdout;
    assert!(!known.contains("/t1 ") && !known.contains("/t2 "), "{known}");
}

/// While one request deletes it, no other one asks or deletes, and whoever looks is told so.
#[tokio::test]
async fn one_request_at_a_time_deletes_a_conversation() {
    let at = Route::new("wd-route-twice").await;
    let dir = at.member("t1").await;
    let registry = at.state.orchestrator.registry().clone();
    let second = async {
        while !registry.being_deleted(&at.id) {
            tokio::task::yield_now().await;
        }
        let refused = at.delete(None).await.unwrap_err();
        assert_eq!((refused.code, dir.exists()), (Some("SESSION_BEING_DELETED"), true));
        assert_eq!(at.shown().await["deleting"], true);
    };
    assert_eq!(at.shown().await["deleting"], false);
    // Also when the look is over and the folders go.
    let (going, seen_going) = (registry.clone(), std::rc::Rc::new(std::cell::Cell::new(false)));
    let (id, told) = (at.id.clone(), seen_going.clone());
    meanwhile::set_last(move |_, _| told.set(going.being_deleted(&id)));
    let (first, ()) = tokio::join!(at.delete(None), second);
    assert_eq!(first.unwrap(), 200);
    assert!(seen_going.get());
    assert!(!registry.being_deleted(&at.id) && !at.there().await && !dir.exists());
}

/// A member that begins between the look and the deletion, or while the folders go: a run, or a member alone.
#[tokio::test]
async fn who_begins_meanwhile_keeps_the_conversation() {
    for last in [false, true] {
        let at = Route::new("wd-route-begins").await;
        let dir = at.member("t1").await;
        let (state, id) = (at.state.clone(), at.id.clone());
        let begin = move || {
            let (run, abort) = crate::orchestrator::managed::sample_run("run_1", &id);
            let run = std::sync::Arc::new(tokio::sync::Mutex::new(run));
            let ctl = |order| crate::orchestrator::managed::RunCtl::new("run_1", &id, abort, order);
            assert!(state.orchestrator.registry().insert(run, ctl).is_some());
        };
        let refused = if last {
            meanwhile::set_last(move |_, _| begin());
            at.delete(None).await.unwrap_err()
        } else {
            let registry = at.state.orchestrator.registry().clone();
            let first_checked = async {
                while !registry.being_deleted(&at.id) {
                    tokio::task::yield_now().await;
                }
                begin();
            };
            tokio::join!(at.delete(None), first_checked).0.unwrap_err()
        };
        assert_eq!(refused.code, Some("SESSION_AT_WORK"));
        assert!(at.there().await);
        assert_eq!(refused.message.contains("有 1 个成员的工作文件夹在这之前已经删掉了"), last, "{}", refused.message);
        assert_eq!(dir.exists(), !last, "nothing goes once somebody has begun");
    }
}

/// An open undo of a write-back keeps the conversation even through the new ask-then-delete flow,
/// both when it is open beforehand and when it opens right before the database deletion.
#[tokio::test]
async fn an_open_undo_keeps_the_conversation_even_in_the_new_delete_flow() {
    let register_local = |conn: &rusqlite::Connection, id: &str, mirror: &Path| {
        let m = mirror.to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, ignore_user, limits, status, status_detail, created_at, updated_at)
             VALUES (?1, ?2, ?3, 1, 'h', '[]', '{}', 'READY', '', 1, 1)",
            rusqlite::params![id, format!("{m}-root"), m],
        )
        .unwrap();
    };
    let open_undo = |conn: &rusqlite::Connection, session_id: &str, mirror: &Path| {
        let run = serde_json::json!({
            "runId": "run_undo_1",
            "sessionId": session_id,
            "workspace": mirror.to_string_lossy(),
            "goal": "改说明",
            "threadIds": [],
            "targetKind": "localFolder",
            "writeBack": {
                "id": "wb-1",
                "state": "written",
                "files": ["说明.txt"],
                "undo": { "id": "un-1", "state": "writing" }
            }
        });
        conn.execute(
            "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES ('orchestration_run:run_undo_1', ?1, 1)",
            [run.to_string()],
        )
        .unwrap();
    };

    // 1. Undo already open when the user starts deleting a conversation that also has unsaved member work:
    // refused immediately with SESSION_UNDO_OPEN, nothing lost.
    {
        let at = Route::new("wd-undo-open-before").await;
        let dir = at.member("t1").await;
        fs::write(dir.join("work.txt"), "unsaved\n").unwrap();
        let (sid, ws) = (at.id.clone(), at.ws.to_path_buf());
        at.state
            .db
            .call(move |conn| {
                register_local(conn, "000000000001", &ws);
                open_undo(conn, &sid, &ws);
                Ok(())
            })
            .await
            .unwrap();
        let refused = at.answer(None).await.unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code), (409, Some("SESSION_UNDO_OPEN")));
        assert!(at.there().await);
        assert_eq!(fs::read_to_string(dir.join("work.txt")).unwrap(), "unsaved\n");
    }

    // 2. New ask-then-delete flow: ask returns SESSION_HAS_WORK + seen, then undo opens before confirm (?discard=<seen>):
    // refused with SESSION_UNDO_OPEN, nothing lost.
    {
        let at = Route::new("wd-undo-open-between").await;
        let dir = at.member("t1").await;
        fs::write(dir.join("work.txt"), "unsaved\n").unwrap();
        let ws = at.ws.to_path_buf();
        at.state
            .db
            .call(move |conn| {
                register_local(conn, "000000000002", &ws);
                Ok(())
            })
            .await
            .unwrap();
        let (status, ask) = at.answer(None).await.unwrap();
        assert_eq!((status, ask["code"].as_str()), (409, Some("SESSION_HAS_WORK")));
        let seen = ask["seen"].as_str().unwrap().to_string();
        let (sid, ws) = (at.id.clone(), at.ws.to_path_buf());
        at.state
            .db
            .call(move |conn| {
                open_undo(conn, &sid, &ws);
                Ok(())
            })
            .await
            .unwrap();
        let refused = at.answer(Some(seen)).await.unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code), (409, Some("SESSION_UNDO_OPEN")));
        assert!(at.there().await);
        assert_eq!(fs::read_to_string(dir.join("work.txt")).unwrap(), "unsaved\n");
    }

    // 3. Race: undo opens after the opening check (during worktree deletion, right before repo::delete_session):
    // must still be refused with 409 SESSION_UNDO_OPEN inside the delete transaction, keeping the conversation.
    {
        let at = Route::new("wd-undo-open-mid").await;
        let dir = at.member("t1").await;
        fs::write(dir.join("work.txt"), "unsaved\n").unwrap();
        let ws = at.ws.to_path_buf();
        at.state
            .db
            .call(move |conn| {
                register_local(conn, "000000000003", &ws);
                Ok(())
            })
            .await
            .unwrap();
        let (status, ask) = at.answer(None).await.unwrap();
        assert_eq!((status, ask["code"].as_str()), (409, Some("SESSION_HAS_WORK")));
        let seen = ask["seen"].as_str().unwrap().to_string();
        let (data, sid, ws) = (at.data.to_path_buf(), at.id.clone(), at.ws.to_path_buf());
        meanwhile::set_last(move |_, _| {
            let opened = crate::db::open_database(&data).unwrap();
            open_undo(&opened.conn, &sid, &ws);
        });
        let refused = at.answer(Some(seen)).await.unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code), (409, Some("SESSION_UNDO_OPEN")));
        assert!(at.there().await, "the conversation must stay when an undo opened before delete");
        assert!(refused.message.contains("有 1 个成员的工作文件夹在这之前已经删掉了"), "{}", refused.message);
    }
}

/// A conversation in the database of a kernel, and the routes of it.
struct Route {
    ws: crate::util::TestDir,
    data: crate::util::TestDir,
    state: crate::server::Shared,
    id: String,
}

impl Route {
    async fn new(name: &str) -> Route {
        let ws = repo(name).await;
        let (data, state) = crate::orchestrator::exit_confirm::test_state(&format!("{name}-data"));
        let workspace = ws.to_string_lossy().into_owned();
        let session = state.db.call(move |conn| crate::repo::ensure_default_session(conn, &workspace, "claude")).await.unwrap();
        Route { ws, data, state, id: session["id"].as_str().unwrap().to_string() }
    }

    async fn member(&self, thread: &str) -> PathBuf {
        Worktrees::new(&self.data).prepare(&self.state.db, &self.ws, &self.id, thread, Some("HEAD")).await.unwrap().execution_path
    }

    async fn delete(&self, discard: Option<String>) -> crate::error::ApiResult<u16> {
        self.answer(discard).await.map(|(status, _)| status)
    }

    async fn answer(&self, discard: Option<String>) -> crate::error::ApiResult<(u16, Value)> {
        use axum::extract::{Path as At, Query, State};
        let query = Query(discard.map(|d| ("discard".to_string(), d)).into_iter().collect());
        let answer = crate::routes::delete_session(State(self.state.clone()), At(self.id.clone()), query).await?;
        let status = answer.status().as_u16();
        Ok((status, serde_json::from_slice(&axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap()).unwrap()))
    }

    async fn shown(&self) -> Value {
        use axum::extract::{Path as At, Query, State};
        let answer = crate::routes::get_session(State(self.state.clone()), At(self.id.clone()), Query(Default::default())).await.unwrap();
        serde_json::from_slice(&axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap()).unwrap()
    }

    async fn there(&self) -> bool {
        self.shown().await["session"].is_object()
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        self.state.db.close();
    }
}
