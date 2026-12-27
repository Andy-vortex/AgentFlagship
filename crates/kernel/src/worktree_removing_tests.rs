//! What a yes of the user deletes, and what it does not.

use super::super::leftovers::tests::{Place, commit, contents, run};
use super::super::leftovers::{Report, look};
use super::super::list::List;
use super::super::tests::{Outsider, repo};
use super::*;
use crate::util::{dir_link, test_dir};
use crate::worktree::git;

fn yes() -> Confirmed {
    Confirmed::in_a_test(None)
}

fn to(report: &Report) -> Confirmed {
    assert!(report.seen.is_some(), "{report:?}");
    Confirmed::in_a_test(report.seen.clone())
}

fn entry(place: &Place, dir: &Path) -> Leftover {
    let all = place.trees.list_of_leftovers().read().unwrap();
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
        let all = list.read().unwrap();
        let one = all.iter().find(|one| one.path == at).unwrap();
        assert_eq!((one.state, one.confirmed_at), (State::Removing, Some(when)));
        assert!(one.run.is_some() && going.join("a.txt").exists());
    });
    place.trees.remove(&place.item(&dir), &confirmed).await.unwrap();
    assert!(!dir.exists());

    // What came of it cannot be put down: it is still down that it was begun.
    let dir = place.dir("t2").await;
    let blocked = file.clone();
    meanwhile::set(move |_, _| {
        fs::rename(&blocked, blocked.with_extension("kept")).unwrap();
        fs::create_dir(&blocked).unwrap();
    });
    place.trees.remove(&place.item(&dir), &yes()).await.unwrap();
    fs::remove_dir(&file).unwrap();
    fs::rename(file.with_extension("kept"), &file).unwrap();
    assert_eq!(entry(&place, &dir).state, State::Removing);
    let again = place.trees.remove(&place.item(&dir), &yes()).await.unwrap_err();
    assert!(again.contains("已经在删它了"), "{again}");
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
    let lib = repo("wr-dot-lib").await;
    drop(lib);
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
