//! What goes with a conversation: real repositories, real folders.

use super::super::leftovers::meanwhile;
use super::super::leftovers::tests::{Place, commit, contents, leave, run};
use super::super::{WorktreeError, git, tests::repo};
use super::*;
use crate::util::test_dir;
use crate::worktree_quarantine::{Kind, Quarantine};

fn of<'a>(left: &'a [Left], name: &str) -> &'a Left {
    left.iter().find(|l| l.name() == name).unwrap_or_else(|| panic!("{name}: {left:?}"))
}

#[tokio::test]
async fn everything_only_a_member_has_is_named_and_goes_only_with_a_yes() {
    let place = Place::new("wd-any").await;
    fs::write(place.ws.join(".git/info/exclude"), "*.log\n").unwrap();
    // What is gone with the folder, and what is still there without it.
    let cases = [
        ("changed", "a.txt", ""),
        ("untracked", "deep/new.txt", ""),
        ("ignored", "out.log", ""),
        ("committed", "", "还没有合入的提交 1 个"),
        ("own branch", "", "还没有合入的提交 1 个"),
        ("reset away", "1 个没有合入的提交不在分支", ""),
        ("detached", "1 个没有合入的提交不在分支", ""),
        ("stashed", "", "git stash 列表"),
        ("half done", "做到一半的合并", ""),
        ("locked", "git worktree lock", ""),
        ("skipped", "让 git 不要检查的文件", ""),
        ("broken index", "看不出里面有没有没保存的成果：git 答不出", ""),
        ("no repository", "看不出里面有没有没保存的成果：git 答不出", ""),
        ("no git", "不是 git 工作树，但里面有文件：a.txt", ""),
    ];
    for (i, (case, _, _)) in cases.iter().enumerate() {
        let dir = place.member("s1", &format!("t{i}")).await.execution_path;
        leave(case, &place.ws, &dir).await;
    }
    let untouched = place.member("s1", "untouched").await.execution_path;
    let before = contents(place.trees.base());

    let left = place.trees.left_by("s1").await;
    assert_eq!(left.len(), cases.len() + 1);
    assert!(!of(&left, "untouched").asks());
    for (i, (case, goes, stays)) in cases.iter().enumerate() {
        let one = of(&left, &format!("t{i}"));
        assert!(one.asks(), "{case}: {one:?}");
        for (said, expected) in [(&one.goes, goes), (&one.stays, stays)] {
            assert_eq!(said.is_empty(), expected.is_empty(), "{case}: {one:?}");
            assert!(said.join("").contains(expected), "{case}: {one:?}");
        }
    }
    assert_eq!(contents(place.trees.base()), before, "looking changes nothing");
    assert_eq!(seen(&left), seen(&place.trees.left_by("s1").await), "and says the same twice");

    // Nobody was told of any of it: only the one with nothing in it goes, and the log says why it could.
    crate::logging::taken_for_test();
    let kept = place.trees.give_up("s1", &[]).await;
    let lines = crate::logging::taken_for_test();
    let line = lines.iter().find(|line| line["fields"]["path"] == *untouched.to_string_lossy()).expect("it is in the log");
    assert!(line["fields"]["why"].as_str().unwrap().contains("都和提交"), "{line}");
    assert_eq!(kept.len(), cases.len(), "{kept:?}");
    assert!(!untouched.exists());

    let left = place.trees.left_by("s1").await;
    assert_eq!(place.trees.give_up("s1", &left).await, vec![]);
    assert!(!place.trees.base().join("s1").exists());
    for (i, (case, _, _)) in cases.iter().enumerate() {
        assert!(place.branch(&format!("agentoffice/t{i}")).await, "{case}: the branch stays");
    }
    assert!(!git(&place.ws, &["stash", "list"]).await.stdout.is_empty(), "so does what was stashed");
    let registered = git(&place.ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(!registered.contains("/t0") && !registered.contains("/t9"), "the locked one neither: {registered}");
}

/// The list is made by the same look a start goes by, and goes on where that one stops.
#[tokio::test]
async fn what_git_does_not_see_is_on_the_list_whatever_else_is() {
    const FIRST: &str = "可能不止这些";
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
    let start = leftovers::take_away(&dirs[0]).await.unwrap_err();
    commit(&dirs[1], "done.txt").await;
    fs::write(dirs[2].join("a.txt"), "work\n").unwrap();
    fs::write(place.ws.join(".git/info/exclude"), "*.log\nout/\n").unwrap();
    fs::create_dir(dirs[3].join("out")).unwrap();
    fs::write(dirs[3].join("out/x"), "work\n").unwrap();

    let left = place.trees.left_by("s1").await;
    let alone = of(&left, "alone");
    assert!(alone.goes.len() == 1 && alone.goes[0].starts_with(&start) && alone.goes[0].contains("unseen.c"), "{start}: {alone:?}");
    let committed = of(&left, "committed");
    assert!(committed.stays.len() == 1 && committed.goes.len() == 1 && committed.goes[0].contains("unseen.c"), "{committed:?}");
    for (thread, named) in [("changed", "a.txt"), ("ignored", "out/")] {
        let one = of(&left, thread);
        assert!(one.goes.len() == 2 && one.goes[0].contains(named) && one.goes[1].contains("unseen.c"), "{one:?}");
        assert!(one.goes[1].contains(FIRST), "{one:?}");
    }

    // That the disk could not be gone through is told as well: a name no text comes back the same from.
    let odd = place.member("s1", "odd").await.execution_path;
    commit(&odd, "odd\u{fffd}.txt").await;
    let left = place.trees.left_by("s1").await;
    let odd = of(&left, "odd");
    assert!(odd.goes.len() == 1 && odd.goes[0].starts_with("看不出里面有没有没保存的成果"), "{odd:?}");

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
    let kept = place.trees.give_up("s1", &told).await;
    assert!(kept.len() == 1 && kept[0].why.contains("里面的内容又变了"), "{kept:?}");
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
    assert!(one.stays.len() == 1 && one.stays[0].contains("分支 agentoffice/t1 上"), "{one:?}");
    assert_eq!(place.trees.give_up("s1", &[]).await.len(), 1);
    assert!(half.join("new.txt").exists());
    assert_eq!(place.trees.give_up("s1", &left).await, vec![]);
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

    let kept = place.trees.give_up("s1", &told).await;
    assert_eq!(kept.len(), 1, "the folder stays, and it is told");
    assert!(kept[0].why.contains("确认删除以后，里面的内容又变了"), "{kept:?}");
    assert_eq!(fs::read_to_string(dir.join("new.txt")).unwrap(), "work, and more\n", "under its own name");

    // In the last moment, by somebody who had a file open there.
    let told = place.trees.left_by("s1").await;
    meanwhile::set(|_, going| fs::write(going.join("late.txt"), "work\n").unwrap());
    let kept = place.trees.give_up("s1", &told).await;
    assert_eq!(kept.len(), 1, "the folder stays, and it is told");
    assert!(kept[0].why.contains("里面的内容又变了"), "{kept:?}");
    assert!(dir.join("late.txt").exists());

    // A member that began after the user was asked.
    let another = place.member("s1", "t2").await.execution_path;
    fs::write(another.join("new.txt"), "work\n").unwrap();
    let told = vec![of(&place.trees.left_by("s1").await, "t1").clone()];
    let kept = place.trees.give_up("s1", &told).await;
    assert_eq!(kept.iter().map(|k| &k.path).collect::<Vec<_>>(), [&another]);
    assert!(!dir.exists() && another.join("new.txt").exists());
}

#[tokio::test]
async fn a_folder_there_was_no_time_for_counts_as_one_with_something_in_it() {
    let place = Place::new("wd-slow").await;
    let dir = place.member("s1", "t1").await.execution_path;
    let left = place.trees.left_by_within("s1", Duration::ZERO).await;
    assert!(left[0].asks() && left[0].goes[0].contains("没能及时看完"), "{left:?}");
    assert!(dir.join("a.txt").exists());
    // The user can say yes to that too.
    assert_eq!(place.trees.give_up("s1", &left).await, vec![]);
    assert!(!dir.exists());
}

#[tokio::test]
async fn a_quarantined_folder_and_what_the_kernel_did_not_put_there_are_told_apart() {
    let place = Place::new("wd-quarantine").await;
    let member = place.member("s1", "t1").await;
    fs::write(member.execution_path.join("new.txt"), "work\n").unwrap();
    let target = Target {
        path: member.execution_path.clone(),
        workspace_path: place.ws.to_path_buf(),
        branch_name: member.branch_name,
        thread_id: None,
    };
    assert!(place.trees.quarantine(&target, Kind::Unconfirmed, "退出未确认", &[]).await);
    let note = place.trees.base().join("s1/note.txt");
    fs::write(&note, "mine\n").unwrap();

    let left = place.trees.left_by("s1").await;
    assert!(!of(&left, "t1").asks() && of(&left, "t1").stays[0].contains("会留着不删"), "{left:?}");
    assert_eq!(of(&left, "note.txt").goes, [STRANGE]);
    assert_eq!(place.trees.give_up("s1", &[]).await.len(), 2);
    assert!(note.exists());
    fs::write(&note, "mine, and more\n").unwrap();
    assert_eq!(place.trees.give_up("s1", &left).await.len(), 2);
    assert!(note.exists());

    let kept = place.trees.give_up("s1", &place.trees.left_by("s1").await).await;
    assert!(kept.len() == 1 && kept[0].why.contains("隔离清单"), "{kept:?}");
    assert!(!note.exists() && member.execution_path.join("new.txt").exists());
}

#[tokio::test]
async fn nothing_is_made_anew_over_a_result() {
    let place = Place::new("wd-anew").await;
    let anew = |thread: &'static str| place.trees.prepare(&place.db.0, &place.ws, "s1", thread, None);
    let dir = anew("t1").await.unwrap().execution_path;
    fs::write(dir.join("new.txt"), "work\n").unwrap();
    let refused = anew("t1").await;
    assert!(matches!(&refused, Err(WorktreeError::Leftover(why)) if why.contains("new.txt")), "{refused:?}");
    assert_eq!(fs::read_to_string(dir.join("new.txt")).unwrap(), "work\n");
    // Only the branch is left of it.
    commit(&dir, "new.txt").await;
    fs::remove_dir_all(&dir).unwrap();
    run(&place.ws, &["worktree", "prune"]).await;
    let refused = anew("t1").await;
    assert!(matches!(&refused, Err(WorktreeError::Leftover(why)) if why.contains("分支 agentoffice/t1")), "{refused:?}");
    assert!(place.branch("agentoffice/t1").await);
    run(&place.ws, &["merge", "-q", "agentoffice/t1"]).await;
    assert!(anew("t1").await.unwrap().is_git_worktree, "taken over: it makes room");
}

#[tokio::test]
async fn what_git_notes_of_a_missing_folder_is_looked_at_too() {
    let place = Place::new("wd-missing").await;
    let member = place.member("s1", "t1").await;
    let dir = member.execution_path;
    // Its branch has nothing: the commit is on none.
    run(&dir, &["checkout", "-q", "--detach"]).await;
    commit(&dir, "new.txt").await;
    let target = Target { path: dir.clone(), workspace_path: place.ws.to_path_buf(), branch_name: member.branch_name, thread_id: None };
    assert!(place.trees.quarantine(&target, Kind::Shutdown, "关机时退出仍未确认", &[]).await);
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(place.trees.reclaim_quarantined().await.kept.len(), 1);
    let registered = git(&place.ws, &["worktree", "list", "--porcelain"]).await.stdout;
    assert!(registered.contains("/t1") && registered.contains("detached"), "{registered}");
    let commit = registered.lines().filter_map(|l| l.strip_prefix("HEAD ")).next_back().unwrap().to_string();
    run(&place.ws, &["merge", "-q", &commit]).await;
    assert_eq!(place.trees.reclaim_quarantined().await.reclaimed.len(), 1);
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
    use crate::orchestrator::managed::{RunCtl, tests::sample_run};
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
    let (status, gone) = delete(Some(again["seen"].as_str().unwrap().into())).await;
    assert_eq!((status, gone), (200, json!({ "ok": true, "stays": [] })));
    state.db.close();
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
    assert!(trees.quarantine(&target, Kind::Unconfirmed, "退出未确认", &[]).await);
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

#[tokio::test]
async fn a_file_beside_the_folders_of_the_conversations_is_none_of_the_kernels() {
    let data = test_dir("wd-stray");
    let trees = Worktrees::with_quarantine(&data, Quarantine::memory());
    fs::create_dir_all(trees.base().join("empty")).unwrap();
    let stray = trees.base().join("notes.txt");
    fs::write(&stray, "mine\n").unwrap();
    let done = trees.prune(trees.entries(), Some(&[])).await;
    assert_eq!((done.removed, done.kept), (1, vec![Kept { path: stray.clone(), why: STRANGE.into() }]));
    assert_eq!(fs::read_to_string(&stray).unwrap(), "mine\n");
}
