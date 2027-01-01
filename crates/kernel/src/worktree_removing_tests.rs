//! What a yes of the user deletes, and what it does not.

use super::super::leftovers::tests::{Place, commit, contents, run};
use super::super::leftovers::{Report, look};
use super::super::list::List;
use super::super::tests::{Outsider, after_a_start};
use super::*;
use crate::util::{dir_link, test_dir};
use crate::worktree::git;
use crate::worktree_quarantine::path_key;

fn yes() -> Confirmed {
    Confirmed::in_a_test(None)
}

fn yes_strike() -> ConfirmedStrikeOut {
    ConfirmedStrikeOut::in_a_test()
}

fn to(report: &Report) -> Confirmed {
    assert!(report.seen.is_some(), "{report:?}");
    Confirmed::in_a_test(report.seen.clone())
}

fn entry(place: &Place, dir: &Path) -> Leftover {
    let all = place.trees.list_of_leftovers().entries().unwrap();
    all.iter().find(|one| path_key(&one.path) == path_key(dir)).cloned().unwrap_or_else(|| panic!("{all:?}"))
}

#[tokio::test]
async fn a_folder_the_user_gave_up_goes_with_its_registration_and_not_its_branch() {
    let place = Place::new("wr-yes").await;
    let member = place.member("s1", "t1").await;
    let dir = member.execution_path.clone();
    commit(&dir, "one.txt").await;
    fs::write(dir.join("new.txt"), "work\n").unwrap();
    place.quarantine(&member).await;
    // Locked by the member itself.
    run(&place.ws, &["worktree", "lock", &dir.to_string_lossy()]).await;
    let report = place.look(&dir).await;
    assert!(report.lost[0].contains("new.txt"), "{report:?}");
    crate::logging::taken_for_test();
    place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap();
    let lines = crate::logging::taken_for_test();
    assert!(!dir.exists() && !place.registered("t1").await);
    assert!(place.branch("agentoffice/t1").await, "the commit is there still");
    assert!(!place.trees.is_quarantined(&dir).await);
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.note.as_deref()), (State::Removed, Some("删掉了")));
    let said: Vec<&str> = lines.iter().filter_map(|line| line["message"].as_str()).collect();
    let (begins, ends) = (said.iter().position(|s| s.contains("正在删")), said.iter().position(|s| s.contains("工作目录删掉了")));
    assert!(begins.is_some() && begins < ends, "{said:?}");

    // What is left of one whose folder is gone: the registration, with a commit nothing else has.
    let dir = place.dir("t2").await;
    run(&dir, &["checkout", "-q", "--detach"]).await;
    commit(&dir, "two.txt").await;
    fs::remove_dir_all(&dir).unwrap();
    let report = place.look(&dir).await;
    assert!(!report.nothing(), "{report:?}");
    place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap();
    assert!(!place.registered("t2").await && place.branch("agentoffice/t2").await);
}

/// First it is put down, then it goes. Without that nothing goes.
#[tokio::test]
async fn what_cannot_be_put_down_is_not_deleted() {
    let place = Place::new("wr-down").await;
    let dir = place.dir("t1").await;
    let before = contents(&dir);
    let file = place.trees.list_of_leftovers().path().to_path_buf();
    for (how, why) in [("folder", "没有删：要先记下来才能删"), ("broken", "没有删：要先记下来才能删")] {
        match how {
            "folder" => fs::create_dir(&file).unwrap(),
            _ => fs::write(&file, "{").unwrap(),
        }
        let kept = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
        assert!(kept.contains(why), "{kept}");
        assert!(contents(&dir) == before && place.registered("t1").await, "{how}");
        let _ = fs::remove_dir(&file).or_else(|_| fs::remove_file(&file));
    }
    // At the moment it goes the disk says that it is going, and who said so.
    let (list, at) = (List::of(&place.data), dir.clone());
    let confirmed = yes();
    let when = confirmed.at();
    meanwhile::set(move |_, going| {
        let all = list.entries().unwrap();
        let one = all.iter().find(|one| one.path == at).unwrap();
        assert_eq!((one.state, one.confirmed_at), (State::Removing, Some(when)));
        assert!(one.run.is_some() && going.join("a.txt").exists());
    });
    place.trees.remove(&place.item(&dir), &confirmed).await.unwrap();
    assert!(!dir.exists());

    // That it goes now cannot be put down: it has its name back.
    let dir = place.dir("t2").await;
    let block = |file: &Path| {
        let file = file.to_path_buf();
        move |_: &Path, _: &Path| {
            fs::rename(&file, file.with_extension("kept")).unwrap();
            fs::create_dir(&file).unwrap();
        }
    };
    let free = || {
        fs::remove_dir(&file).unwrap();
        fs::rename(file.with_extension("kept"), &file).unwrap();
    };
    let before = contents(&dir);
    meanwhile::set(block(&file));
    let kept = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    free();
    assert!(kept.contains("没有删：要先记下来才能动它"), "{kept}");
    assert!(contents(&dir) == before && place.registered("t2").await);
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.touched), (State::Removing, false));

    // What came of it cannot be put down: it is still down that something of it is gone. Nobody is at it any more, so
    // the user can have it looked for again.
    meanwhile::set_last(block(&file));
    assert_eq!(place.trees.remove(&place.item(&dir), &yes()).await, Ok(None));
    free();
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.touched), (State::Removing, true));
    assert_eq!(place.trees.remove(&place.item(&dir), &yes()).await, Ok(None));
    assert_eq!(entry(&place, &dir).state, State::Removed);
}

#[tokio::test]
async fn what_changed_since_the_user_looked_stays() {
    let place = Place::new("wr-late").await;
    let dir = place.dir("t1").await;
    let old = place.look(&dir).await;
    fs::write(dir.join("new.txt"), "work\n").unwrap();
    let kept = place.trees.remove(&place.item(&dir), &to(&old)).await.unwrap_err();
    assert!(kept.contains("又变了") && dir.join("new.txt").exists(), "{kept}");
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.now_at), (State::Left, None));

    // The same size: only when it was written says that it changed.
    let old = place.look(&dir).await;
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(dir.join("new.txt"), "wOrk\n").unwrap();
    assert!(place.trees.remove(&place.item(&dir), &to(&old)).await.unwrap_err().contains("又变了"));

    // Only git's notes of it: a commit that no file shows.
    let old = place.look(&dir).await;
    run(&dir, &["checkout", "-q", "--detach"]).await;
    run(&dir, &["commit", "-q", "--allow-empty", "-m", "only here"]).await;
    assert!(place.trees.remove(&place.item(&dir), &to(&old)).await.unwrap_err().contains("又变了"));
    assert!(place.registered("t1").await && dir.exists());

    // In the last moment, by somebody who had a file open there.
    meanwhile::set(|dir, going| {
        assert!(!dir.exists(), "nobody finds it by its name");
        fs::write(going.join("late.txt"), "work\n").unwrap();
    });
    let kept = place.trees.remove(&place.item(&dir), &to(&place.look(&dir).await)).await.unwrap_err();
    assert!(kept.contains("又变了"), "{kept}");
    assert_eq!(fs::read_to_string(dir.join("late.txt")).unwrap(), "work\n", "under its own name again");

    // Somebody who made the folder anew: neither of the two goes.
    meanwhile::set(|dir, going| {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join("anew.txt"), "work\n").unwrap();
        fs::write(going.join("later.txt"), "work\n").unwrap();
    });
    let kept = place.trees.remove(&place.item(&dir), &to(&place.look(&dir).await)).await.unwrap_err();
    let going = dir.with_file_name("t1.deleting");
    assert!(kept.contains("它现在叫 t1.deleting"), "{kept}");
    assert!(dir.join("anew.txt").exists() && going.join("later.txt").exists());
    assert_eq!(entry(&place, &dir).now_at.as_ref(), Some(&going));
    // The one under the other name can go by itself, and leaves the registration to the one that has the name.
    let kept = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    assert!(kept.contains("要先处理那一份"), "{kept}");
    place.trees.remove(&place.item(&going), &yes()).await.unwrap();
    assert!(!going.exists() && dir.join("anew.txt").exists());
    assert!(entry(&place, &going).note.unwrap().contains("登记还留着：同名的文件夹还在"));
    // And when the registration goes with that one, the first is not said to have it still.
    assert_eq!(place.trees.remove(&place.item(&dir), &yes()).await, Ok(None));
    let one = entry(&place, &going);
    assert!(!one.still_registered && one.note.as_ref().unwrap().contains("后来也拆掉了"), "{one:?}");
}

#[tokio::test]
async fn a_folder_in_use_stays() {
    let place = Place::new("wr-use").await;
    let dir = place.dir("t1").await;
    let outsider = Outsider::start(&dir);
    let kept = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    assert!(kept.contains("有程序正在用它") || kept.contains("有程序正开着它里面的文件"), "{kept}");
    assert!(dir.join("a.txt").exists());
    drop(outsider);

    // One that came in at the last moment.
    let dir = place.dir("t2").await;
    let late = std::rc::Rc::new(std::cell::RefCell::new(None));
    let into = late.clone();
    meanwhile::set(move |_, going| *into.borrow_mut() = Some(Outsider::start(going)));
    let kept = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    assert!(kept.contains("有程序正在用它"), "{kept}");
    let at = if dir.exists() { dir.clone() } else { dir.with_file_name("t2.deleting") };
    assert!(at.join("a.txt").exists(), "{kept}");
    drop(late.borrow_mut().take());
}

#[tokio::test]
async fn a_folder_that_cannot_be_renamed_stays() {
    let place = Place::new("wr-rename").await;
    let dir = place.dir("t1").await;
    #[cfg(windows)]
    let held = fs::File::open(dir.join("a.txt")).unwrap();
    #[cfg(unix)]
    let mode = |bits| fs::set_permissions(dir.parent().unwrap(), std::os::unix::fs::PermissionsExt::from_mode(bits)).unwrap();
    #[cfg(unix)]
    {
        mode(0o500);
        if fs::write(dir.with_file_name("probe"), "x").is_ok() {
            return; // Root may write anywhere.
        }
    }
    let kept = place.trees.remove(&place.item(&dir), &yes()).await;
    #[cfg(windows)]
    drop(held);
    #[cfg(unix)]
    mode(0o700);
    assert!(kept.as_ref().is_err_and(|why| why.contains("或者没有权限")), "{kept:?}");
    assert!(dir.join("a.txt").exists() && !dir.with_file_name("t1.deleting").exists());
}

#[tokio::test]
async fn only_what_is_the_programs_own_can_be_deleted_from_here() {
    let place = Place::new("wr-own").await;
    let outside = test_dir("wr-own-outside");
    fs::create_dir(outside.join("kept")).unwrap();
    let dir = place.dir("t1").await;
    fs::create_dir(dir.join("deep")).unwrap();
    for path in [outside.join("kept"), place.ws.to_path_buf(), place.trees.base().to_path_buf(), dir.join("deep"), place.data.join("logs")]
    {
        let kept = place.trees.remove(&place.item(&path), &yes()).await.unwrap_err();
        assert!(kept.contains("不能从这里删"), "{}: {kept}", path.display());
    }
    assert!(outside.join("kept").exists() && dir.join("deep").exists());
    // Of a link only the link itself.
    let link = place.trees.base().join("s1").join("link");
    dir_link(&link, &outside);
    assert!(place.look(&link).await.unclear[0].contains("不是普通的文件夹"));
    place.trees.remove(&place.item(&link), &yes()).await.unwrap();
    assert!(link.symlink_metadata().is_err() && outside.join("kept").is_dir());
}

/// The registration of another member, which this folder's `.git` leads to, is not taken away with it.
#[tokio::test]
async fn the_registration_of_another_one_stays() {
    let place = Place::new("wr-other").await;
    let (dir, other) = (place.dir("t1").await, place.dir("t2").await);
    fs::copy(other.join(".git"), dir.join(".git")).unwrap();
    assert!(place.look(&dir).await.unclear.iter().any(|why| why.contains("登记属于别的文件夹")));
    place.trees.remove(&place.item(&dir), &yes()).await.unwrap();
    assert!(!dir.exists() && place.registered("t2").await && git(&other, &["status"]).await.ok);
    // Nor that of a work tree the user made.
    let mine = test_dir("wr-other-mine");
    run(&place.ws, &["worktree", "add", "-q", "-b", "mine", &mine.join("t3").to_string_lossy()]).await;
    fs::remove_dir_all(mine.join("t3")).unwrap();
    let dir = place.dir("t3").await;
    place.trees.remove(&place.item(&dir), &yes()).await.unwrap();
    assert!(place.registered("t3").await && place.branch("mine").await);
}

/// Git not willing to forget a folder is not a success without a word.
#[tokio::test]
async fn a_registration_that_stays_is_told() {
    let place = Place::new("wr-stays").await;
    let dir = place.dir("t1").await;
    let own = place.ws.join(".git/worktrees/t1");
    meanwhile::set(move |dir, _| {
        // Git finds no work tree of this name any more, and refuses.
        fs::write(own.join("gitdir"), format!("{}\n", dir.join("git").display())).unwrap();
    });
    crate::logging::taken_for_test();
    place.trees.remove(&place.item(&dir), &yes()).await.unwrap();
    assert!(!dir.exists());
    let note = entry(&place, &dir).note.unwrap();
    assert!(place.ws.join(".git/worktrees/t1").exists());
    assert!(note.contains("登记还留着：git 没有答应"), "{note}");
}

#[tokio::test]
async fn a_name_that_windows_shortens_is_looked_into_and_goes_whole() {
    let place = Place::new("wr-dot").await;
    let dir = place.dir("t1").await;
    for name in ["sub", "sub."] {
        fs::create_dir(literal(&dir).join(name)).unwrap();
    }
    fs::write(literal(&dir).join("sub.").join("work.txt"), "hours\n").unwrap();
    let report = look(&place.item(&dir)).await;
    assert!(!report.nothing(), "{report:?}");
    place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap();
    assert!(!dir.exists() && dir.parent().unwrap().exists());
}

/// A project with the submodule `vendor/lib`, and a member's folder with a commit in it that is nowhere else.
async fn with_a_submodule(place: &Place, label: &str, thread: &str) -> PathBuf {
    let lib = crate::worktree::tests::repo(label).await;
    run(&place.ws, &["submodule", "--quiet", "add", &lib.to_string_lossy().replace('\\', "/"), "vendor/lib"]).await;
    run(&place.ws, &["commit", "-q", "-m", "sub"]).await;
    let dir = place.dir(thread).await;
    let sub = dir.join("vendor/lib");
    run(&dir, &["submodule", "--quiet", "update", "--init"]).await;
    for (key, value) in [("user.email", "test@example.invalid"), ("user.name", "Test")] {
        run(&sub, &["config", key, value]).await;
    }
    commit(&sub, "only-here.c").await;
    dir
}

/// A folder that is there under another name is not deleted, so that is not said, and its registration, with what only
/// that has, stays.
#[tokio::test]
async fn a_folder_under_another_name_is_not_said_to_be_deleted() {
    let place = Place::new("wr-aside").await;
    let sub = with_a_submodule(&place, "wr-aside-lib", "t1").await;
    let member = place.member("s1", "t2").await;
    place.quarantine(&member).await;
    for (dir, name) in [(&sub, "t1.af-probe-1234-0"), (&member.execution_path, "t2.deleting"), (&sub, "t1.deleting.af-probe-1-1")] {
        let thread = name_of(dir);
        let aside = dir.with_file_name(name);
        fs::rename(dir, &aside).unwrap();
        let before = (contents(&aside), contents(&place.ws.join(".git/worktrees")));
        let kept = place.trees.remove(&place.item(dir), &yes()).await.unwrap_err();
        assert!(kept.contains(&format!("没有删：文件夹还在，它现在叫 {name}")), "{kept}");
        assert!((contents(&aside), contents(&place.ws.join(".git/worktrees"))) == before, "{name}");
        let one = entry(&place, dir);
        assert_eq!((one.state, one.now_at.as_ref(), one.still_registered), (State::Left, Some(&aside), false));
        assert_eq!(place.trees.is_quarantined(dir).await, thread == "t2");
        // And from there the list leads to it, also when it has its name back.
        assert_eq!(one.item().path, aside);
        fs::rename(&aside, dir).unwrap();
        assert_eq!(one.item().path, *dir);
        // Whoever still has the other name is told the same.
        let kept = place.trees.remove(&place.item(&aside), &yes()).await.unwrap_err();
        assert!(kept.contains(&format!("它现在叫 {thread}；")) && place.registered(&thread).await, "{kept}");
        assert!(place.look(&aside).await.unclear[0].contains(&format!("现在叫 {thread}")));
    }
    // One that had the name before goes by itself: that the folder is quarantined is said of the one that has it.
    let old = member.execution_path.with_file_name("t2.deleting");
    fs::create_dir(&old).unwrap();
    place.trees.remove(&place.item(&old), &yes()).await.unwrap();
    assert!(!old.exists() && place.trees.is_quarantined(&member.execution_path).await);
    // Neither does git forget one whose folder goes while the same one is there under another name.
    let (common, dir) = (place.ws.join(".git"), sub);
    let aside = dir.with_file_name("t1.af-probe-1234-0");
    fs::rename(&dir, &aside).unwrap();
    let list = place.trees.list_of_leftovers();
    let why = unregister(&common, &dir, Word::User(&yes(), &list)).await.unwrap_err().into_words();
    assert!(why.contains("同名的文件夹还在，现在叫 t1.af-probe-1234-0"), "{why}");
    assert!(common.join("worktrees/t1/modules/vendor/lib/HEAD").exists());
}

/// Each of the two is told: the folder, and what the project has of it.
#[tokio::test]
async fn what_is_still_registered_is_told_when_the_folder_goes() {
    let place = Place::new("wr-rest").await;
    let detached = |dir: PathBuf| async move {
        run(&dir, &["checkout", "-q", "--detach"]).await;
        commit(&dir, "only-here.txt").await;
        dir
    };
    // A deletion stopped after `.git` went: the project still has a commit that nothing else has.
    let dir = detached(place.dir("t1").await).await;
    fs::remove_file(dir.join(".git")).unwrap();
    let report = place.look(&dir).await;
    assert!(report.lost.iter().any(|said| said.contains("有提交不在任何分支上")), "{report:?}");
    // What changes there after the look counts as well.
    run(&place.ws, &["worktree", "lock", &dir.to_string_lossy()]).await;
    assert!(place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap_err().contains("又变了"));
    let report = place.look(&dir).await;
    assert_eq!(place.trees.remove(&place.item(&dir), &to(&report)).await, Ok(None));
    assert!(!dir.exists() && !place.registered("t1").await);
    assert!(!entry(&place, &dir).still_registered);

    // The project is not there: its drive is not plugged in.
    let dir = detached(place.dir("t2").await).await;
    let away = place.ws.with_extension("away");
    fs::rename(&*place.ws, &away).unwrap();
    let report = place.look(&dir).await;
    assert!(report.unclear.iter().any(|why| why.contains("项目现在也够不着")), "{report:?}");
    crate::logging::taken_for_test();
    let rest = place.trees.remove(&place.item(&dir), &yes()).await.unwrap().unwrap();
    assert!(rest.contains("登记可能还留着") && rest.contains("够不着") && rest.contains("接上以后可以再看一遍"), "{rest}");
    assert!(crate::logging::taken_for_test().iter().any(|line| line["message"].as_str().unwrap().contains("登记可能还在")));
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.still_registered), (State::Removed, true));
    assert_eq!(one.note, Some(format!("文件夹删掉了；{rest}")));
    // Once more while it is away: there is nothing to say yes to or to delete, and that is said.
    let report = look(&one.item()).await;
    assert!(report.seen.is_none() && !report.nothing(), "not all of it was seen: {report:?}");
    let kept = place.trees.remove(&one.item(), &yes()).await.unwrap_err();
    assert!(kept.contains("没有删：文件夹已经不在了；它的项目现在也够不着"), "{kept}");
    assert_eq!((entry(&place, &dir).state, entry(&place, &dir).still_registered), (State::Gone, true));
    // Plugged in again.
    fs::rename(&away, &*place.ws).unwrap();
    let report = look(&entry(&place, &dir).item()).await;
    assert!(report.lost.iter().any(|said| said.contains("有提交不在任何分支上")), "{report:?}");
    // Whose registration changed since is not dropped either.
    let own = place.ws.join(".git/worktrees/t2");
    fs::write(own.join("ORIG_HEAD"), "x\n").unwrap();
    let kept = place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap_err();
    assert!(kept.contains("又变了") && own.exists(), "{kept}");
    let report = place.look(&dir).await;
    assert_eq!(place.trees.remove(&place.item(&dir), &to(&report)).await, Ok(None));
    assert!(!own.exists());
    assert_eq!((entry(&place, &dir).state, entry(&place, &dir).still_registered), (State::Removed, false));

    // Nobody knows whose it is.
    let dir = place.dir("t3").await;
    fs::remove_file(dir.join(".git")).unwrap();
    let rest = place.trees.remove(&Item { path: dir.clone(), repository: None, registration: None }, &yes()).await.unwrap().unwrap();
    assert!(rest.contains("不知道它属于哪个项目") && place.registered("t3").await, "{rest}");
}

/// The data folder was moved or restored somewhere else, or git's notes are not whole: `.git` leads to a registration that
/// does not name this folder. It stays, and that is told for as long as it is there.
#[tokio::test]
async fn a_registration_that_names_another_place_is_told() {
    let place = Place::new("wr-moved").await;
    for (thread, gitdir) in [("t1", Some("somewhere/else/t1/.git")), ("t2", None)] {
        let dir = place.dir(thread).await;
        run(&dir, &["checkout", "-q", "--detach"]).await;
        commit(&dir, "only-here.txt").await;
        let own = place.ws.join(".git/worktrees").join(thread);
        match gitdir {
            Some(at) => fs::write(own.join("gitdir"), format!("{}\n", place.data.join(at).display())).unwrap(),
            None => fs::remove_file(own.join("gitdir")).unwrap(),
        }
        let report = place.look(&dir).await;
        assert!(report.unclear.iter().any(|why| why.contains("登记属于别的文件夹")), "{report:?}");
        let rest = place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap().unwrap();
        assert!(rest.contains("登记可能还留着") && rest.contains("还在") && rest.contains(thread), "{rest}");
        assert!(!dir.exists() && own.join("HEAD").exists());
        let one = entry(&place, &dir);
        assert_eq!((one.state, one.still_registered), (State::Removed, true));
        // Nor is it forgotten when the user asks again.
        let report = look(&one.item()).await;
        assert!(report.unclear.iter().any(|why| why.contains("还在")) && report.seen.is_none(), "{report:?}");
        let kept = place.trees.remove(&one.item(), &yes()).await.unwrap_err();
        assert!(kept.contains("没有删：文件夹已经不在了；它的登记"), "{kept}");
        assert!(entry(&place, &dir).still_registered && own.exists());
        // Until somebody took it away.
        fs::remove_dir_all(&own).unwrap();
        assert_eq!(place.trees.remove(&entry(&place, &dir).item(), &yes()).await, Ok(None));
        let one = entry(&place, &dir);
        assert_eq!((one.state, one.still_registered, one.registration), (State::Removed, false, None));
    }
    // One that serves another folder, which is there, is not what is left of this one.
    let (dir, other) = (place.dir("t3").await, place.dir("t4").await);
    fs::copy(other.join(".git"), dir.join(".git")).unwrap();
    fs::remove_dir_all(place.ws.join(".git/worktrees/t3")).unwrap();
    assert_eq!(place.trees.remove(&place.item(&dir), &yes()).await, Ok(None));
    assert!(git(&other, &["status"]).await.ok);
    // What cannot be told is not taken for nothing.
    let dir = place.dir("t5").await;
    fs::write(dir.join(".git"), "no git file\n").unwrap();
    fs::remove_dir_all(place.ws.join(".git/worktrees/t5")).unwrap();
    let rest = place.trees.remove(&place.item(&dir), &yes()).await.unwrap();
    assert!(rest.as_ref().is_some_and(|rest| rest.contains("登记可能还留着")), "{rest:?}");
}

/// Git takes away what it can of the registration, and what says whose it was may be the first to go.
#[tokio::test]
async fn a_registration_that_goes_only_in_part_is_told() {
    let place = Place::new("wr-part").await;
    let dir = place.dir("t1").await;
    let own = place.ws.join(".git/worktrees/t1");
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        // Others may read it, not delete it.
        fs::File::options().read(true).share_mode(1).open(own.join("HEAD")).unwrap()
    };
    #[cfg(unix)]
    let mode = |bits| fs::set_permissions(own.join("logs"), std::os::unix::fs::PermissionsExt::from_mode(bits)).unwrap();
    #[cfg(unix)]
    {
        mode(0o500);
        if fs::write(own.join("logs/probe"), "x").is_ok() {
            return; // Root may write anywhere.
        }
    }
    let rest = place.trees.remove(&place.item(&dir), &yes()).await.unwrap();
    #[cfg(windows)]
    drop(held);
    #[cfg(unix)]
    mode(0o700);
    assert!(!dir.exists() && own.exists());
    assert!(rest.as_ref().is_some_and(|rest| rest.contains("登记还留着：git 没有答应")), "{rest:?}");
    assert!(entry(&place, &dir).still_registered);
}

/// The drive with the work trees is not there, and the link that leads to it is.
#[tokio::test]
async fn what_is_behind_a_link_that_leads_nowhere_is_not_said_to_be_gone() {
    for level in ["worktrees", "s1"] {
        let place = Place::new("wr-away").await;
        let drive = test_dir("wr-away-drive");
        let base = place.trees.base().to_path_buf();
        let link = if level == "worktrees" { base.clone() } else { base.join("s1") };
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::create_dir(drive.join("d")).unwrap();
        dir_link(&link, &drive.join("d"));
        let dir = place.dir("t1").await;
        fs::write(dir.join("new.txt"), "work\n").unwrap();
        let find = |all: &[Leftover]| all.iter().find(|one| one.path.ends_with("s1/t1")).cloned().unwrap();
        if level == "worktrees" {
            after_a_start(&place.trees, &[]).await;
        } else {
            let one = json!({ "path": dir, "repository": *place.ws, "why": "x", "foundAt": 1, "state": "left" });
            place.trees.list_of_leftovers().change(|all| all.push(serde_json::from_value(one).unwrap())).unwrap();
        }
        fs::rename(drive.join("d"), drive.join("unplugged")).unwrap();
        for item in [place.item(&dir), find(&place.trees.list_of_leftovers().entries().unwrap()).item()] {
            let report = look(&item).await;
            assert!(report.seen.is_none() && report.unclear.iter().any(|why| why.contains("够不着")), "{report:?}");
            assert!(place.trees.remove(&item, &yes()).await.is_err());
        }
        let one = find(&after_a_start(&place.trees, &[]).await);
        assert_eq!(one.state, State::Left);
        assert!(one.note.as_ref().unwrap().contains("现在看不到它"), "{one:?}");
        assert!(level == "s1" || !place.trees.unused(None, vec![]).unread.is_empty(), "nobody looked there");
        let kept = place.trees.strike_out(&dir, &yes_strike()).await.unwrap_err();
        assert!(kept.contains("看不到文件夹还在不在"), "{kept}");
        let cleaned = place.trees.cleanup_session("s1", &yes()).await;
        assert!(cleaned.stay.len() == 1 && cleaned.stay[0].path.ends_with("s1"), "{cleaned:?}");
        fs::rename(drive.join("unplugged"), drive.join("d")).unwrap();
        assert!(dir.join("new.txt").exists() && place.registered("t1").await);
        let one = find(&after_a_start(&place.trees, &[]).await);
        assert_eq!((one.state, one.note), (State::Left, None));
        // Nor is it struck off as one that its conversation uses again.
        assert_eq!(find(&after_a_start(&place.trees, &["s1"]).await).state, if level == "s1" { State::Left } else { State::Used });
        fs::rename(drive.join("d"), drive.join("unplugged")).unwrap();
        assert!(place.trees.strike_out(&dir, &yes_strike()).await.unwrap_err().contains("看不到文件夹还在不在"));
        fs::rename(drive.join("unplugged"), drive.join("d")).unwrap();
    }
}

/// The same for a member that was put into quarantine: that list has the place a link led to at that time, which says
/// nothing of the link.
#[tokio::test]
async fn a_quarantined_folder_behind_a_link_that_leads_nowhere_stays_quarantined() {
    for known in [false, true] {
        let place = Place::new("wr-mount").await;
        let volumes = test_dir("wr-mount-volumes");
        let base = place.trees.base().to_path_buf();
        fs::create_dir(volumes.join("usb")).unwrap();
        dir_link(&base, &volumes.join("usb"));
        let member = place.member("s1", "t1").await;
        place.quarantine(&member).await;
        let dir = member.execution_path;
        fs::write(dir.join("new.txt"), "work\n").unwrap();
        let sessions: &[&str] = if known { &["s1"] } else { &[] };
        // Put down once by the place the link led to.
        let one = json!({ "path": volumes.join("usb/s1/t1"), "session": "s1", "repository": *place.ws, "why": "x", "foundAt": 1, "state": "left" });
        place.trees.list_of_leftovers().change(|all| all.push(serde_json::from_value(one).unwrap())).unwrap();
        let only = |all: Vec<Leftover>| {
            assert_eq!(all.len(), 1, "{all:?}");
            all.into_iter().next().unwrap()
        };
        let one = only(after_a_start(&place.trees, sessions).await);
        assert_eq!((one.state, &one.path), (State::Left, &dir), "{one:?}");
        fs::rename(volumes.join("usb"), volumes.join("unplugged")).unwrap();
        let one = only(after_a_start(&place.trees, sessions).await);
        assert!(one.state == State::Left && one.note.as_ref().unwrap().contains("现在看不到它"), "{one:?}");
        let report = look(&one.item()).await;
        assert!(report.seen.is_none() && report.unclear.iter().any(|why| why.contains("够不着")), "{report:?}");
        assert!(place.trees.remove(&one.item(), &yes()).await.is_err() && place.trees.remove(&place.item(&dir), &yes()).await.is_err());
        let kept = place.trees.strike_out(&one.path, &yes_strike()).await.unwrap_err();
        assert!(kept.contains("看不到文件夹还在不在"), "{kept}");
        fs::rename(volumes.join("unplugged"), volumes.join("usb")).unwrap();
        // It is as it was, and what was said while it was away is said no more.
        let one = only(after_a_start(&place.trees, sessions).await);
        assert_eq!((one.state, one.note), (State::Left, None));
        assert!(place.trees.is_quarantined(&dir).await);
        let cleaned = place.trees.cleanup_session("s1", &yes()).await;
        assert!(cleaned.stay.len() == 1 && dir.join("new.txt").exists(), "{cleaned:?}");
    }
}

/// The place a link leads to is there and empty, like a mount folder without its drive: that looks as if everything had
/// been deleted. As long as the project knows the folder, or cannot say, its quarantine stays.
#[tokio::test]
async fn a_folder_struck_off_while_its_registration_may_be_there_stays_quarantined() {
    for project_away in [false, true] {
        let place = Place::new("wr-empty").await;
        let volumes = test_dir("wr-empty-volumes");
        let (usb, unplugged) = (volumes.join("usb"), volumes.join("unplugged"));
        fs::create_dir(&usb).unwrap();
        dir_link(place.trees.base(), &usb);
        let member = place.member("s1", "t1").await;
        place.quarantine(&member).await;
        let dir = member.execution_path;
        fs::write(dir.join("new.txt"), "work\n").unwrap();
        after_a_start(&place.trees, &[]).await;
        fs::rename(&usb, &unplugged).unwrap();
        fs::create_dir(&usb).unwrap();
        let elsewhere = test_dir("wr-empty-ws");
        if project_away {
            fs::rename(&*place.ws, elsewhere.join("ws")).unwrap();
        }
        // Struck off as often as the user likes.
        for _ in 0..2 {
            let one = after_a_start(&place.trees, &[]).await.remove(0);
            assert_eq!((one.state, one.still_registered), (State::Gone, true));
            let rest = place.trees.strike_out(&dir, &yes_strike()).await.unwrap().unwrap();
            assert!(rest.contains("还在隔离清单里") && rest.contains("盘没有接上"), "{rest}");
            assert!(place.trees.is_quarantined(&dir).await);
        }
        if project_away {
            fs::rename(elsewhere.join("ws"), &*place.ws).unwrap();
        }
        fs::remove_dir(&usb).unwrap();
        fs::rename(&unplugged, &usb).unwrap();
        let cleaned = place.trees.cleanup_session("s1", &yes()).await;
        assert!(cleaned.stay.len() == 1 && dir.join("new.txt").exists(), "{cleaned:?}");
        // It really is gone, and the project does not know it any more.
        fs::remove_dir_all(&dir).unwrap();
        run(&place.ws, &["worktree", "prune", "--expire", "now"]).await;
        after_a_start(&place.trees, &[]).await;
        assert_eq!(place.trees.strike_out(&dir, &yes_strike()).await, Ok(None));
        assert!(!place.trees.is_quarantined(&dir).await);
    }
}

/// A project with a repository of its own, in a folder of the repository of `place`.
async fn project_inside(place: &Place) -> PathBuf {
    let app = place.ws.join("app");
    fs::create_dir(&app).unwrap();
    run(&app, &["init", "-q", "-b", "main"]).await;
    for (key, value) in [("user.email", "test@example.invalid"), ("user.name", "Test"), ("commit.gpgsign", "false")] {
        run(&app, &["config", key, value]).await;
    }
    commit(&app, "app.txt").await;
    app
}

/// Git looks for a repository in the folders above, too. One it finds there says nothing of a project that has lost its
/// own for now.
#[tokio::test]
async fn a_repository_above_the_project_does_not_answer_for_it() {
    let list_has = async |app: &Path, thread: &str| git(app, &["worktree", "list"]).await.stdout.contains(&format!("/{thread} "));
    for how in ["away", "empty", "no HEAD"] {
        let place = Place::new("wr-above").await;
        let app = project_inside(&place).await;
        let member = async |thread: &str| place.trees.prepare(&place.db.0, &app, "s1", thread, Some("HEAD")).await.unwrap();
        // Of the first the list has its registration; of the second only the quarantine list knows the project.
        let (one, here) = (member("t1").await.execution_path, member("t3").await.execution_path);
        after_a_start(&place.trees, &[]).await;
        let two = member("t2").await;
        let target = crate::worktree_quarantine::Target {
            path: two.execution_path.clone(),
            workspace_path: app.clone(),
            branch_name: two.branch_name.clone(),
            thread_id: None,
        };
        assert!(place.trees.quarantine(&target, crate::worktree_quarantine::Kind::Shutdown, "x", &[]).await);
        let two = two.execution_path;
        fs::remove_dir_all(&one).unwrap();
        fs::remove_dir_all(&two).unwrap();
        let (own, kept) = (app.join(".git"), app.join("kept"));
        let (from, to) = if how == "no HEAD" { (own.join("HEAD"), own.join("HEAD.kept")) } else { (own.clone(), kept) };
        fs::rename(&from, &to).unwrap();
        if how == "empty" {
            fs::create_dir(&own).unwrap();
        }
        // Nor does another project the entry names, when it is known where the folder was registered.
        let name_another =
            |all: &mut Vec<Leftover>| all.iter_mut().find(|at| at.path == one).unwrap().repository = Some(place.ws.to_path_buf());
        place.trees.list_of_leftovers().change(name_another).unwrap();
        for dir in [&one, &two] {
            after_a_start(&place.trees, &[]).await;
            let at = entry(&place, dir);
            assert_eq!((at.state, at.still_registered), (State::Gone, true), "{how}: {at:?}");
            // What is registered can be seen when only `HEAD` is not there.
            let said = if how == "no HEAD" && dir == &one { "登记还留着" } else { "登记可能还留着（" };
            assert!(at.note.as_ref().unwrap().contains(said), "{how}: {at:?}");
            // Neither may it be deleted as something that is known to be nothing.
            let bare = Item { path: dir.clone(), repository: Some(app.clone()), registration: None };
            for item in [at.item(), bare] {
                let report = look(&item).await;
                assert!(report.seen.is_none() && !report.unclear.is_empty(), "{how}: {report:?}");
                let kept = place.trees.remove(&item, &yes()).await.unwrap_err();
                assert!(kept.contains("文件夹已经不在了；"), "{how}: {kept}");
            }
        }
        assert!(place.trees.is_quarantined(&two).await, "{how}");
        let list = place.trees.list_of_leftovers();
        list.change(|all| all.retain(|at| at.path != here)).unwrap();
        list.checked(Some(Ok(1)));
        assert!(!list.read().nothing(), "{how}");
        // One that is there goes; that its registration does is not claimed.
        let project = if how == "empty" { place.ws.to_path_buf() } else { app.clone() };
        let item = Item { path: here.clone(), repository: Some(project), registration: None };
        assert_eq!(registered_as(&item).await.is_err(), how != "no HEAD", "{how}");
        let rest = place.trees.remove(&item, &yes()).await.unwrap();
        let said = if how == "no HEAD" { "现在不是完整的 git 仓库" } else { "可能还留着" };
        assert!(!here.exists() && rest.as_ref().is_some_and(|rest| rest.contains(said)), "{how}: {rest:?}");
        if how == "empty" {
            fs::remove_dir(&own).unwrap();
        }
        fs::rename(&to, &from).unwrap();
        after_a_start(&place.trees, &[]).await;
        for (dir, thread) in [(&one, "t1"), (&two, "t2"), (&here, "t3")] {
            assert!(entry(&place, dir).still_registered && list_has(&app, thread).await, "{how}: {thread}");
        }
        assert!(entry(&place, &one).note.unwrap().ends_with("登记还留着"), "{how}");
    }
}

/// Git also passes over a `.git` in which the disk shows nothing wrong at first sight, and goes on to the repository above.
/// Whatever it is that git does not like about it, that other repository does not answer for the project.
#[tokio::test]
async fn git_is_not_believed_when_it_answers_from_another_repository() {
    let mut wrong = Vec::new();
    for how in ["no refs", "empty HEAD", "damaged HEAD", "commondir that leads nowhere"] {
        let place = Place::new("wr-passed").await;
        let app = project_inside(&place).await;
        let git_dir = app.join(".git");
        let member = async |session: &str, thread: &str| {
            place.trees.prepare(&place.db.0, &app, session, thread, Some("HEAD")).await.unwrap().execution_path
        };
        let (gone, here, deleted) = (member("s1", "t1").await, member("s1", "t2").await, member("s2", "t3").await);
        after_a_start(&place.trees, &["s2"]).await;
        let listed = entry(&place, &here).item();
        fs::remove_dir_all(&gone).unwrap();
        let head = fs::read(git_dir.join("HEAD")).unwrap();
        match how {
            "no refs" => fs::rename(git_dir.join("refs"), git_dir.join("refs.kept")).unwrap(),
            "empty HEAD" => fs::write(git_dir.join("HEAD"), "").unwrap(),
            "damaged HEAD" => fs::write(git_dir.join("HEAD"), "?\n").unwrap(),
            _ => fs::write(git_dir.join("commondir"), "../nowhere\n").unwrap(),
        }
        // That is what git does, and why this has to be told apart.
        let asked = git(&app, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await;
        assert!(asked.ok && same_place(Path::new(asked.stdout.trim()), &place.ws.join(".git")), "{how}: {asked:?}");
        let bare = |dir: &Path| Item { path: dir.to_path_buf(), repository: Some(app.clone()), registration: None };
        for item in [bare(&gone), entry(&place, &gone).item()] {
            let report = look(&item).await;
            let kept = place.trees.remove(&item, &yes()).await;
            if report.seen.is_some() || !kept.as_ref().is_err_and(|kept| kept.contains("文件夹已经不在了；")) {
                wrong.push(format!("{how}, gone, {:?}: {kept:?} {report:?}", item.registration));
            }
        }
        for item in [bare(&here), listed] {
            // Its own `.git` may say it still.
            if let Ok(found) = registered_as(&item).await
                && found.1.is_empty()
            {
                wrong.push(format!("{how}, there, {:?}: {found:?}", item.registration));
            }
        }
        let rest = place.trees.remove(&bare(&here), &yes()).await.unwrap();
        if !rest.as_ref().is_some_and(|rest| rest.contains("还留着")) {
            wrong.push(format!("{how}, deleted: {rest:?}"));
        }
        // A conversation that is deleted deletes its members the same way.
        place.trees.cleanup_session("s2", &yes()).await;
        assert!(!here.exists() && !deleted.exists(), "{how}");
        for dir in [&here, &deleted] {
            let all = place.trees.list_of_leftovers().entries().unwrap();
            if !all.iter().any(|one| one.path == *dir && one.still_registered) {
                wrong.push(format!("{how}: nothing is said of {} any more: {all:?}", dir.display()));
            }
        }
        match how {
            "no refs" => fs::rename(git_dir.join("refs.kept"), git_dir.join("refs")).unwrap(),
            "commondir that leads nowhere" => fs::remove_file(git_dir.join("commondir")).unwrap(),
            _ => fs::write(git_dir.join("HEAD"), &head).unwrap(),
        }
        for thread in ["t1", "t2", "t3"] {
            assert!(git(&app, &["worktree", "list"]).await.stdout.contains(&format!("/{thread} ")), "{how}: {thread}");
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same repository by another path is no other one: a project behind a link, and one that is itself a linked work
/// tree, whose `.git` names the repository by `..`.
#[tokio::test]
async fn a_project_that_reaches_its_repository_another_way_is_answered_for() {
    for how in ["link", "link to a folder in it", "linked work tree"] {
        let place = Place::new("wr-ways").await;
        let ways = test_dir("wr-ways-to");
        let project = ways.join("project");
        fs::create_dir(place.ws.join("sub")).unwrap();
        commit(&place.ws, "sub/b.txt").await;
        match how {
            "link" => dir_link(&project, &place.ws),
            "linked work tree" => run(&place.ws, &["worktree", "add", "-q", "--detach", project.to_str().unwrap()]).await,
            _ => dir_link(&project, &place.ws.join("sub")),
        }
        let member =
            async |thread: &str| place.trees.prepare(&place.db.0, &project, "s1", thread, Some("HEAD")).await.unwrap().execution_path;
        let (gone, here) = (member("t1").await, member("t2").await);
        fs::remove_dir_all(&gone).unwrap();
        for dir in [&gone, &here] {
            let item = Item { path: dir.clone(), repository: Some(project.clone()), registration: None };
            assert_eq!(by_the_project(&item).await.unwrap().1.len(), 1, "{how}");
            assert_eq!(super::super::leftovers::has_registration(dir, Some(&project), None, &place.data), Ok(true), "{how}");
            assert_eq!(place.trees.remove(&item, &yes()).await, Ok(None), "{how}");
        }
        for thread in ["t1", "t2"] {
            assert!(!place.registered(thread).await, "{how}");
        }
    }
}

/// A project that is a folder in a repository has none of its own.
#[tokio::test]
async fn a_project_inside_a_repository_is_answered_for_by_that() {
    let place = Place::new("wr-inside").await;
    let sub = place.ws.join("sub");
    fs::create_dir(&sub).unwrap();
    commit(&place.ws, "sub/b.txt").await;
    let dir = place.trees.prepare(&place.db.0, &sub, "s1", "t1", Some("HEAD")).await.unwrap().execution_path;
    after_a_start(&place.trees, &[]).await;
    fs::remove_dir_all(&dir).unwrap();
    after_a_start(&place.trees, &[]).await;
    assert!(entry(&place, &dir).still_registered);
    let bare = Item { path: dir.clone(), repository: Some(sub), registration: None };
    assert!(look(&bare).await.seen.is_some());
    run(&place.ws, &["worktree", "prune", "--expire", "now"]).await;
    after_a_start(&place.trees, &[]).await;
    assert!(!entry(&place, &dir).still_registered);
}

/// A folder that somebody took away, and its registration did not go with it: that is something left over.
#[tokio::test]
async fn a_registration_without_its_folder_is_left_over() {
    let place = Place::new("wr-gonereg").await;
    let dir = place.dir("t1").await;
    run(&dir, &["checkout", "-q", "--detach"]).await;
    commit(&dir, "only-here.txt").await;
    after_a_start(&place.trees, &[]).await;
    fs::remove_dir_all(&dir).unwrap();
    let list = place.trees.list_of_leftovers();
    let nothing = || {
        list.checked(Some(Ok(1)));
        list.read().nothing()
    };
    let twice = |all: Vec<Leftover>| all.into_iter().next().unwrap();
    for _ in 0..2 {
        let one = twice(after_a_start(&place.trees, &[]).await);
        assert_eq!((one.state, one.still_registered), (State::Gone, true));
        assert_eq!(one.note.unwrap(), "文件夹已经不在了，不是程序删完的；它在项目仓库里的登记还留着");
        assert!(!nothing());
    }
    // It cannot be told while the project is away.
    let elsewhere = test_dir("wr-gonereg-away");
    let away = elsewhere.join("ws");
    fs::rename(&*place.ws, &away).unwrap();
    let one = twice(after_a_start(&place.trees, &[]).await);
    assert!(one.still_registered && one.note.as_ref().unwrap().contains("登记可能还留着（"), "{one:?}");
    assert!(!nothing());
    fs::rename(&away, &*place.ws).unwrap();
    let rest = place.trees.strike_out(&dir, &yes_strike()).await.unwrap().unwrap();
    assert!(rest.contains("登记还留着") && rest.contains("不再提醒"), "{rest}");
    assert!(place.registered("t1").await);
    // The user took it away: nothing is left, and nothing has to be told.
    let dir = place.dir("t2").await;
    after_a_start(&place.trees, &[]).await;
    fs::remove_dir_all(&dir).unwrap();
    assert!(twice(after_a_start(&place.trees, &[]).await).still_registered);
    run(&place.ws, &["worktree", "prune", "--expire", "now"]).await;
    let one = twice(after_a_start(&place.trees, &[]).await);
    assert_eq!((one.state, one.still_registered), (State::Gone, false), "{one:?}");
    assert!(one.note.unwrap().ends_with("不是程序删完的") && nothing());
    assert_eq!(place.trees.strike_out(&dir, &yes_strike()).await, Ok(None));
    // It went since the last start, and then its registration did.
    for pruned in [false, true] {
        let dir = place.dir("t4").await;
        after_a_start(&place.trees, &[]).await;
        fs::remove_dir_all(&dir).unwrap();
        if pruned {
            run(&place.ws, &["worktree", "prune", "--expire", "now"]).await;
        }
        let rest = place.trees.strike_out(&dir, &yes_strike()).await.unwrap();
        assert_eq!(rest.is_some_and(|rest| rest.contains("登记还留着")), !pruned);
        run(&place.ws, &["worktree", "prune", "--expire", "now"]).await;
        run(&place.ws, &["branch", "-D", "agentoffice/t4"]).await;
    }
    // The same when it was the program that deleted the folder.
    let dir = place.dir("t3").await;
    let own = place.ws.join(".git/worktrees/t3");
    fs::write(own.join("gitdir"), "/somewhere/else/.git\n").unwrap();
    let rest = place.trees.remove(&place.item(&dir), &yes()).await.unwrap().unwrap();
    let one = twice(after_a_start(&place.trees, &[]).await);
    assert!(one.still_registered && one.note == Some(format!("文件夹删掉了；{rest}")) && !nothing(), "{one:?}");
    fs::remove_dir_all(&own).unwrap();
    let one = twice(after_a_start(&place.trees, &[]).await);
    assert_eq!((one.state, one.still_registered), (State::Removed, false));
    assert!(one.note.unwrap().ends_with("登记后来也没了") && nothing());
}

/// Of a deletion that fails it is told whether something is gone.
#[tokio::test]
async fn a_deletion_that_fails_says_how_far_it_came() {
    /// Lets nobody delete what is in the folder, or everybody again. `false`: this user can all the same (root).
    fn fixed(dir: &Path, yes: bool) -> bool {
        #[cfg(unix)]
        fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(if yes { 0o500 } else { 0o700 })).unwrap();
        #[cfg(windows)]
        for (at, right) in [(dir.join("stuck.txt"), "DE"), (dir.to_path_buf(), "DC")] {
            let deny = format!("*S-1-1-0:({right})");
            let how: &[&str] = if yes { &["/deny", &deny] } else { &["/remove:d", "*S-1-1-0"] };
            assert!(std::process::Command::new("icacls").arg(at).args(how).output().unwrap().status.success());
        }
        !yes || cfg!(windows) || fs::write(dir.join("probe"), "x").is_err()
    }
    let place = Place::new("wr-half").await;
    let dir = place.dir("t1").await;
    let going = dir.with_file_name("t1.deleting");
    fs::create_dir(dir.join("z")).unwrap();
    fs::write(dir.join("z/stuck.txt"), "work\n").unwrap();
    // Something of it went first.
    meanwhile::set_last(|_, going| fs::remove_file(going.join("a.txt")).unwrap());
    if !fixed(&dir.join("z"), true) {
        return;
    }
    let kept = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    assert!(kept.contains("没有删干净，剩下的在 t1.deleting"), "{kept}");
    assert!(going.join("z/stuck.txt").exists() && place.registered("t1").await);
    for again in [false, true] {
        let one = entry(&place, &dir);
        assert_eq!((one.state, one.now_at.as_ref(), one.touched), (State::Half, Some(&going), true));
        if !again {
            // It fails once more, and is what it was.
            let held = Outsider::start(&going);
            let kept = place.trees.remove(&one.item(), &yes()).await.unwrap_err();
            assert!(kept.contains("没有删：有程序正在用它"), "{kept}");
            drop(held);
        }
    }
    fixed(&going.join("z"), false);
    assert_eq!(place.trees.remove(&entry(&place, &dir).item(), &yes()).await, Ok(None));
    assert!(!going.exists() && !place.registered("t1").await);

    // Nothing of it went: that is no half of it.
    let dir = place.dir("t2").await;
    for file in fs::read_dir(&dir).unwrap().flatten().filter(|file| file.file_name() != ".git") {
        let path = file.path();
        if path.is_dir() { fs::remove_dir_all(path).unwrap() } else { fs::remove_file(path).unwrap() }
    }
    fs::write(dir.join("stuck.txt"), "work\n").unwrap();
    fs::remove_file(dir.join(".git")).unwrap();
    fixed(&dir, true);
    let before = contents(&dir);
    let kept = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    let at = if dir.exists() { dir.clone() } else { dir.with_file_name("t2.deleting") };
    assert!(contents(&at).len() == before.len() && place.registered("t2").await, "{kept}");
    fixed(&at, false);
    assert!(!kept.contains("没有删干净"), "{kept}");
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.touched, one.place()), (State::Left, false, at.as_path()));
}

/// One at a time: each is put down, deleted and told by itself.
#[tokio::test]
async fn a_whole_conversation_is_not_one_thing_to_delete() {
    let place = Place::new("wr-whole").await;
    let dir = place.dir("t1").await;
    let session = dir.parent().unwrap().to_path_buf();
    let kept = place.trees.remove(&place.item(&session), &yes()).await.unwrap_err();
    assert!(kept.contains("要一个一个删") && dir.join("a.txt").exists(), "{kept}");
    assert_eq!(place.trees.list_of_leftovers().entries().unwrap(), vec![], "nothing was begun");
    // A file or a link there instead is one thing.
    let stray = place.trees.base().join("notes.md");
    fs::write(&stray, "work\n").unwrap();
    let report = place.look(&stray).await;
    assert!(!report.nothing() && report.seen.is_some(), "{report:?}");
    // But not when it is a folder by the time it goes.
    fs::remove_file(&stray).unwrap();
    fs::create_dir(&stray).unwrap();
    let list = place.trees.list_of_leftovers();
    let failed = delete_one(&place.item(&stray), Word::User(&yes(), &list), true).await.unwrap_err();
    assert!(matches!(&failed, Failed::Untouched(why, None) if why.contains("变成了整个对话的目录")) && stray.is_dir(), "{failed:?}");
    fs::remove_dir(&stray).unwrap();
    fs::write(&stray, "work\n").unwrap();
    assert_eq!(place.trees.remove(&place.item(&stray), &to(&place.look(&stray).await)).await, Ok(None));
    assert!(!stray.exists());
}

/// What the user looked at is not there any more, though something of the same name is.
#[tokio::test]
async fn another_thing_of_the_same_name_stays() {
    let place = Place::new("wr-swap").await;
    let outside = test_dir("wr-swap-outside");
    fs::write(outside.join("precious.txt"), "work\n").unwrap();
    let dir = place.dir("t1").await;
    let report = place.look(&dir).await;
    let kept_aside = place.data.join("aside");
    fs::rename(&dir, &kept_aside).unwrap();
    for link in [true, false] {
        if link {
            dir_link(&dir, &outside)
        } else {
            fs::write(&dir, "work\n").unwrap()
        }
        let kept = place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap_err();
        assert!(kept.contains("变成了别的东西") && dir.symlink_metadata().is_ok(), "{kept}");
        // Itself, when that is what the user looked at. The registration is not a part of it.
        let now = place.look(&dir).await;
        assert!(now.stays.iter().any(|said| said.contains("登记会留着")), "{now:?}");
        let rest = place.trees.remove(&place.item(&dir), &to(&now)).await.unwrap().unwrap();
        assert!(rest.contains("登记还留着") && place.registered("t1").await, "{rest}");
        assert!(dir.symlink_metadata().is_err() && outside.join("precious.txt").exists());
    }

    // The same size, and the time of the last write set back.
    let dir = place.dir("t2").await;
    let file = dir.join("a.txt");
    let old = fs::metadata(&file).unwrap();
    let report = place.look(&dir).await;
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(&file, "z".repeat(old.len() as usize)).unwrap();
    fs::File::options().write(true).open(&file).unwrap().set_modified(old.modified().unwrap()).unwrap();
    let kept = place.trees.remove(&place.item(&dir), &to(&report)).await.unwrap_err();
    assert!(kept.contains("又变了") && file.exists(), "{kept}");
}

#[tokio::test]
async fn an_entry_is_struck_out_only_when_nothing_is_there() {
    let place = Place::new("wr-strike").await;
    let (dir, other) = (place.dir("t1").await, place.dir("t2").await);
    let one = |place: &Place| place.trees.list_of_leftovers().entries().unwrap().len();
    // One that is there: a deletion that did not succeed put it on the list.
    let held = Outsider::start(&dir);
    place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    drop(held);
    assert!(place.trees.strike_out(&dir, &yes_strike()).await.unwrap_err().contains("文件夹还在"));
    let aside = dir.with_file_name("t1.af-probe-1-0");
    fs::rename(&dir, &aside).unwrap();
    assert!(place.trees.strike_out(&dir, &yes_strike()).await.unwrap_err().contains("现在叫 t1.af-probe-1-0"));
    fs::rename(&aside, &dir).unwrap();
    place.trees.remove(&place.item(&other), &yes()).await.unwrap();
    assert_eq!(one(&place), 2);
    // One that goes just now.
    let list = place.trees.list_of_leftovers();
    let (run, at_it) = list.begin_run().unwrap();
    let of = other.clone();
    let busy = move |all: &mut Vec<Leftover>| {
        let one = all.iter_mut().find(|one| one.path == of).unwrap();
        (one.state, one.run) = (State::Removing, Some(run));
    };
    list.change(busy).unwrap();
    assert!(place.trees.strike_out(&other, &yes_strike()).await.unwrap_err().contains("正在删它"));
    drop(at_it);
    let before = contents(place.trees.base());
    crate::logging::taken_for_test();
    assert_eq!(place.trees.strike_out(&other, &yes_strike()).await, Ok(None));
    assert!(crate::logging::taken_for_test().iter().any(|line| line["message"].as_str().unwrap().contains("划掉了一条")));
    assert!(one(&place) == 1 && contents(place.trees.base()) == before);
    assert!(place.trees.strike_out(&other, &yes_strike()).await.unwrap_err().contains("没有这一条"));
    // One whose conversation is there again is no leftover, though its folder is there.
    list.change(|all| all[0].state = State::Used).unwrap();
    place.trees.strike_out(&dir, &yes_strike()).await.unwrap();
    assert!(one(&place) == 0 && dir.exists());
}

/// What the user has to know when an entry goes: what is there still, and nobody tells of any more.
#[tokio::test]
async fn striking_out_says_what_stays() {
    let place = Place::new("wr-strike-rest").await;
    let (one, two) = (place.member("s1", "t1").await, place.dir("t2").await);
    place.quarantine(&one).await;
    let quarantined = one.execution_path;
    fs::remove_dir_all(&quarantined).unwrap();
    fs::remove_file(two.join(".git")).unwrap();
    assert!(place.trees.remove(&Item { path: two.clone(), repository: None, registration: None }, &yes()).await.unwrap().is_some());
    assert_eq!(after_a_start(&place.trees, &[]).await.len(), 2);
    let rest = place.trees.strike_out(&two, &yes_strike()).await.unwrap().unwrap();
    assert!(rest.contains("登记还留着") && rest.contains("不再提醒") && place.registered("t2").await, "{rest}");
    // The quarantine list brings it back as long as the project knows it.
    let rest = place.trees.strike_out(&quarantined, &yes_strike()).await.unwrap().unwrap();
    assert!(rest.contains("登记还留着") && rest.contains("还在隔离清单里") && !rest.contains("不再提醒"), "{rest}");
    assert!(place.trees.is_quarantined(&quarantined).await && place.registered("t1").await);
    run(&place.ws, &["worktree", "prune", "--expire", "now"]).await;
    assert_eq!(after_a_start(&place.trees, &[]).await.len(), 1);
    assert_eq!(place.trees.strike_out(&quarantined, &yes_strike()).await, Ok(None));
    assert!(!place.trees.is_quarantined(&quarantined).await);
    assert_eq!(after_a_start(&place.trees, &[]).await, vec![]);
}

/// A folder is on the list once, also when it came under another name since; and a link is not what it leads to.
#[tokio::test]
async fn an_entry_is_for_one_thing() {
    let place = Place::new("wr-once").await;
    let (dir, other) = (place.dir("t1").await, place.dir("t2").await);
    let link = place.trees.base().join("s1").join("z-link");
    dir_link(&link, &other);
    assert_eq!(after_a_start(&place.trees, &[]).await.len(), 3);
    let going = dir.with_file_name("t1.deleting");
    fs::rename(&dir, &going).unwrap();
    assert_eq!(place.trees.remove(&place.item(&going), &yes()).await, Ok(None));
    assert_eq!(place.trees.remove(&place.item(&link), &yes()).await, Ok(None));
    assert!(other.join("a.txt").exists() && place.registered("t2").await);
    for _ in 0..2 {
        let all = place.trees.list_of_leftovers().entries().unwrap();
        let mut states: Vec<(String, State)> = all.iter().map(|one| (name_of(&one.path), one.state)).collect();
        states.sort_by_key(|(name, _)| name.clone());
        let then = [("t1", State::Removed), ("t2", State::Left), ("z-link", State::Removed)];
        assert_eq!(states, then.map(|(name, state)| (name.to_string(), state)), "{all:?}");
        after_a_start(&place.trees, &[]).await;
    }
    // Nor is one put down by the halfway name when it was not on the list at all.
    let new = place.dir("t3").await;
    let going = new.with_file_name("t3.deleting");
    fs::rename(&new, &going).unwrap();
    assert_eq!(place.trees.remove(&place.item(&going), &yes()).await, Ok(None));
    assert_eq!(entry(&place, &new).state, State::Removed);
}

/// The user who deleted the conversation is told what is there still.
#[tokio::test]
async fn what_a_deleted_conversation_leaves_is_told() {
    let place = Place::new("wr-silent").await;
    let dir = place.dir("t1").await;
    let list = place.trees.list_of_leftovers();
    let lock = list.path().with_extension("lock");
    fs::create_dir(&lock).unwrap();
    crate::logging::taken_for_test();
    let cleaned = place.trees.cleanup_session("s1", &yes()).await;
    assert!(dir.join("a.txt").exists() && cleaned.stay.len() == 1 && cleaned.stay[0].path == dir, "{cleaned:?}");
    assert!(cleaned.stay[0].why.contains("锁不上"), "{cleaned:?}");
    let lines = crate::logging::taken_for_test();
    let told: Vec<_> = lines.iter().filter(|line| line["message"] == "成员的工作目录没有删掉").collect();
    assert!(told.len() == 1 && told[0]["level"] == "WARN" && told[0]["fields"]["why"] == *cleaned.stay[0].why, "{lines:?}");
    fs::remove_dir(&lock).unwrap();
    // The folder goes, and the registration cannot be found.
    fs::write(place.ws.join(".git/worktrees/t1/gitdir"), "/somewhere/else/.git\n").unwrap();
    let cleaned = place.trees.cleanup_session("s1", &yes()).await;
    assert!(cleaned.stay.is_empty() && cleaned.still_registered.len() == 1 && !dir.exists(), "{cleaned:?}");
    assert_eq!(place.trees.cleanup_session("s1", &yes()).await, super::super::Cleaned::default());
}

/// When the user deletes a conversation: one after the other, and nothing behind a link.
#[tokio::test]
async fn a_conversation_goes_folder_by_folder() {
    let place = Place::new("wr-session").await;
    let outside = test_dir("wr-session-outside");
    let theirs = place.member("s2", "t0").await.execution_path;
    fs::rename(theirs.parent().unwrap(), outside.join("s2")).unwrap();
    dir_link(&place.trees.base().join("s2"), &outside.join("s2"));
    place.trees.cleanup_session("s2", &yes()).await;
    assert!(outside.join("s2/t0/a.txt").exists(), "a conversation that is a link is not looked behind");

    let (one, two) = (place.dir("t1").await, place.dir("t2").await);
    let quarantined = place.member("s1", "t3").await;
    place.quarantine(&quarantined).await;
    let aside = quarantined.execution_path.with_file_name("t3.af-probe-1-0");
    fs::rename(&quarantined.execution_path, &aside).unwrap();
    place.trees.cleanup_session("s1", &yes()).await;
    assert!(!one.exists() && !two.exists());
    assert!(aside.join("a.txt").exists() && place.registered("t3").await, "quarantined under whichever name");
    let all = place.trees.list_of_leftovers().entries().unwrap();
    assert_eq!(all.iter().map(|one| one.state).collect::<Vec<_>>(), [State::Left, State::Removed, State::Removed, State::Left], "{all:?}");
    assert!(all[0].path.ends_with("s2") && all[3].path == aside, "what stays is on the list, too: {all:?}");
}

/// A local copy under `<data>/local/<id>/mirror` with one commit.
async fn local_mirror(data: &Path, id: &str) -> (PathBuf, PathBuf) {
    let copy = data.join("local").join(id);
    let mirror = copy.join("mirror");
    fs::create_dir_all(&mirror).unwrap();
    run(&mirror, &["init", "-q", "-b", "main"]).await;
    run(&mirror, &["config", "user.email", "test@example.invalid"]).await;
    run(&mirror, &["config", "user.name", "Test"]).await;
    commit(&mirror, "a.txt").await;
    (copy, mirror)
}

/// When removing a conversation races with setting a local copy aside (`<id>` -> `<id>.deleting`) and putting it back,
/// the missing common git dir must not be taken for "no registration".
#[tokio::test]
async fn a_renamed_local_copy_is_not_taken_for_unregistered() {
    let place = Place::new("wr-local-race").await;
    let (copy, mirror) = local_mirror(&place.data, "copy1").await;
    let going = copy.with_file_name("copy1.deleting");
    let dir = place.trees.prepare(&place.db.0, &mirror, "s1", "t1", Some("HEAD")).await.unwrap().execution_path;
    let reg = mirror.join(".git/worktrees/t1");
    assert!(reg.is_dir());

    let left = place.trees.left_by("s1").await.unwrap();
    assert_eq!(left.len(), 1);
    let super::super::deleting::Fate::Seen(seen) = &left[0].fate else { panic!("{left:?}") };
    let agreed = vec![(left[0].clone(), Some(Confirmed::in_a_test(Some(seen.clone()))))];

    let (from, to_going) = (copy.clone(), going.clone());
    meanwhile::set_last(move |_, _| fs::rename(&from, &to_going).unwrap());
    let given = place.trees.give_up("s1", &agreed).await;
    // B puts the local copy back: the registration is still there.
    fs::rename(&going, &copy).unwrap();

    assert!(given.refusal().is_none(), "{given:?}");
    assert!(!dir.exists());
    assert!(reg.is_dir(), "registration survived put_back");
    assert_eq!(given.cleaned.still_registered.len(), 1, "must not record as cleanly unregistered: {given:?}");
    let stays = given.stays(place.trees.list_of_leftovers().path());
    assert!(stays.iter().any(|line| line.contains("没能确认")), "user-facing message must be truthful: {stays:?}");

    let one = entry(&place, &dir);
    assert_eq!((one.state, one.still_registered), (State::Removed, true), "{one:?}");

    // A later start/re-check keeps it marked as still registered, and follow-up removal unregisters it cleanly.
    after_a_start(&place.trees, &[]).await;
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.still_registered), (State::Removed, true), "{one:?}");
    assert_eq!(place.trees.remove(&one.item(), &yes()).await, Ok(None));
    assert!(!reg.exists());
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.still_registered), (State::Removed, false), "{one:?}");
}

/// When B finishes deleting the local copy (`<id>` renamed to `<id>.deleting` and then removed completely),
/// A records it as pending verification while `.deleting` exists, and a later re-check settles it once both are gone.
#[tokio::test]
async fn a_deleted_local_copy_settles_on_recheck() {
    let place = Place::new("wr-local-gone").await;
    let (copy, mirror) = local_mirror(&place.data, "copy2").await;
    let going = copy.with_file_name("copy2.deleting");
    let dir = place.trees.prepare(&place.db.0, &mirror, "s1", "t1", Some("HEAD")).await.unwrap().execution_path;

    let left = place.trees.left_by("s1").await.unwrap();
    let super::super::deleting::Fate::Seen(seen) = &left[0].fate else { panic!("{left:?}") };
    let agreed = vec![(left[0].clone(), Some(Confirmed::in_a_test(Some(seen.clone()))))];

    let (from, to_going) = (copy.clone(), going.clone());
    meanwhile::set_last(move |_, _| fs::rename(&from, &to_going).unwrap());
    let given = place.trees.give_up("s1", &agreed).await;

    assert!(given.refusal().is_none(), "{given:?}");
    assert_eq!(given.cleaned.still_registered.len(), 1, "{given:?}");
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.still_registered), (State::Removed, true), "{one:?}");

    // While `<id>.deleting` is still present, re-check must NOT settle it.
    after_a_start(&place.trees, &[]).await;
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.still_registered), (State::Removed, true), "{one:?}");

    // Once B finishes deleting `<id>.deleting` (neither `<id>` nor `<id>.deleting` exists), re-check settles it.
    fs::remove_dir_all(&going).unwrap();
    after_a_start(&place.trees, &[]).await;
    let one = entry(&place, &dir);
    assert_eq!((one.state, one.still_registered, one.registration.as_ref()), (State::Removed, false, None), "{one:?}");
    assert!(one.note.as_deref().is_some_and(|n| n.contains("后来也没了")), "{one:?}");
}

/// A candidate folder (`<temp>/agentoffice-run-*/checkout`) whose previous removal stopped halfway at
/// `checkout.deleting` must still be removable after a fresh look.
#[tokio::test]
async fn a_half_deleted_candidate_can_be_looked_at_and_removed() {
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let place = Place::new("wr-cand-half").await;
    let scratch = std::env::temp_dir().join(format!("agentoffice-run-wp1ui2a-half-{}", crate::util::uuid_prefix(12)));
    let _cleanup = Cleanup(scratch.clone());
    fs::create_dir_all(&scratch).unwrap();
    let checkout = scratch.join("checkout");
    let going = scratch.join(format!("checkout{GOING}"));
    run(&place.ws, &["worktree", "add", "--detach", &checkout.to_string_lossy(), "HEAD"]).await;
    fs::write(checkout.join("left.txt"), "halfway\n").unwrap();
    fs::rename(&checkout, &going).unwrap();

    // Put the half-deleted candidate on the leftover list, just as an interrupted removal leaves it.
    let list = place.trees.list_of_leftovers();
    list.change_aside({
        let checkout = checkout.clone();
        let going = going.clone();
        let ws = place.ws.to_path_buf();
        move |all| {
            all.push(Leftover {
                path: checkout,
                now_at: Some(going),
                session: None,
                thread: None,
                repository: Some(ws),
                why: "候选目录上次删到一半停下了".into(),
                found_at: 1,
                state: State::Half,
                note: Some("没有删干净".into()),
                confirmed_at: Some(1),
                run: None,
                touched: true,
                still_registered: false,
                registration: None,
            });
        }
    })
    .await
    .unwrap();

    let one = entry(&place, &checkout);
    let item = one.item();
    assert_eq!(item.path, going);
    let report = look(&item).await;
    assert!(report.seen.is_some(), "{report:?}");
    assert!(report.files.is_some_and(|n| n >= 2), "{report:?}");
    assert!(report.bytes.is_some_and(|b| b >= 8), "{report:?}");

    let rest = place.trees.remove(&item, &to(&report)).await.unwrap();
    assert!(rest.is_none(), "{rest:?}");
    assert!(!going.exists(), "checkout.deleting should be removed");
    assert!(!scratch.exists(), "empty scratch parent should be removed");
    let after = entry(&place, &checkout);
    assert_eq!((after.state, after.now_at, after.touched, after.still_registered), (State::Removed, None, false, false));
}
