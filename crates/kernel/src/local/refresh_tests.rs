//! What a refresh must survive: links put into the internal copy, names that change only their
//! case, two changes of the settings at once, and a result that cannot be stored.

use super::*;

/// Sends `POST <project><tail>` and returns the project once nothing runs any more.
async fn done(w: &mut World, project: &Value, tail: &str, body: Value) -> Value {
    while w.events.try_recv().is_ok() {}
    let answer = w.send("POST", &url(project, tail), body).await;
    assert_eq!(answer.0, 202, "{answer:?}");
    w.settled(project["id"].as_str().unwrap()).await
}

fn mirror_of(w: &World, project: &Value) -> PathBuf {
    w.project_dir(project).join("mirror")
}

fn linked(project: &Value) {
    assert_eq!(project["problem"]["code"], "LOCAL_PROJECT_COPY_FAILED", "{project}");
    assert!(project["problem"]["message"].as_str().unwrap().contains("链接"), "{project}");
}

#[tokio::test]
async fn a_link_inside_the_copy_never_leads_a_refresh_into_the_users_folder() {
    let mut w = world("refresh-link-inside").await;
    let (user, other) = (util::test_dir("refresh-link-inside-user"), util::test_dir("refresh-link-inside-other"));
    for (rel, text) in [("sub/x.txt", "x"), ("sub/same.txt", "s"), ("gone/y.txt", "y"), ("a.txt", "a")] {
        put(&user, rel, text.as_bytes());
    }
    put(&other, "y.txt", b"somebody else's y");
    let project = w.import(&user, json!({})).await;
    let mirror = mirror_of(&w, &project);
    for (name, target) in [("sub", user.join("sub")), ("gone", other.to_path_buf())] {
        fs::remove_dir_all(mirror.join(name)).unwrap();
        link_dir(&mirror.join(name), &target);
    }
    put(&user, "sub/x.txt", b"three hours of the user's work");
    put(&user, "sub/new.txt", b"new");
    fs::remove_dir_all(user.join("gone")).unwrap();
    let before = (snapshot(&user), snapshot(&other));
    let project = done(&mut w, &project, "/refresh", Value::Null).await;
    assert_eq!((snapshot(&user), snapshot(&other)), before, "the refresh wrote through a link");
    assert_eq!(project["status"], "READY", "{project}");
    assert!(project["problem"].is_null(), "{project}");
    assert!(!fs::symlink_metadata(mirror.join("sub")).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(mirror.join("sub/x.txt")).unwrap(), b"three hours of the user's work");
    assert!(mirror.join("sub/new.txt").is_file() && !mirror.join("gone").exists());
}

#[tokio::test]
async fn a_copy_that_is_a_link_itself_is_left_alone() {
    for place in ["mirror", "mirror/.git", "mirror/.git/info"] {
        let mut w = world("refresh-link-whole").await;
        let (user, other) = (util::test_dir("refresh-link-whole-user"), util::test_dir("refresh-link-whole-other"));
        put(&user, "a.txt", b"a");
        let project = w.import(&user, json!({})).await;
        // The other place looks exactly like the folder it stands in for, and has a file more.
        let own = w.project_dir(&project).join(place);
        let target = other.join("moved");
        fs::rename(&own, &target).unwrap();
        put(&target, "work.txt", b"not ours");
        link_dir(&own, &target);
        put(&user, "a.txt", b"changed");
        let before = (snapshot(&user), snapshot(&other));
        let project = done(&mut w, &project, "/refresh", Value::Null).await;
        assert_eq!((snapshot(&user), snapshot(&other)), before, "{place}: the refresh wrote through the link");
        linked(&project);
        // The way out the message names: delete the copy. The link goes, what it led to stays.
        assert_eq!(w.send("DELETE", &url(&project, ""), Value::Null).await.0, 200, "{place}");
        assert_eq!((snapshot(&user), snapshot(&other)), before, "{place}: the deletion followed the link");
    }
}

#[tokio::test]
async fn a_project_folder_swapped_for_a_link_before_the_answer_is_not_used() {
    for whole in [false, true] {
        let mut w = world("answer-link").await;
        let (user, other) = (util::test_dir("answer-link-user"), util::test_dir("answer-link-other"));
        put(&user, "a.txt", b"a");
        put(&user, "b.txt", b"b");
        put(&other, "mirror.partial-mine/keep.txt", b"keep");
        limit(&user, 1, 5);
        let project = w.import(&user, json!({})).await;
        let local = w.data.join("local");
        if whole {
            let _ = fs::remove_dir_all(&local);
            link_dir(&local, &other);
        } else {
            fs::create_dir_all(&local).unwrap();
            link_dir(&w.project_dir(&project), &other);
        }
        let before = snapshot(&other);
        let yes = json!({ "askId": project["ask"]["id"], "accepted": true, "textHash": HASH });
        let project = done(&mut w, &project, "/answer", yes).await;
        assert_eq!(snapshot(&other), before, "the import wrote through the link");
        linked(&project);
    }
}

#[tokio::test]
async fn a_name_that_changes_only_its_case_reaches_the_copy() {
    for (from, to) in [("Note.txt", "note.txt"), ("Case", "case")] {
        let mut w = world("refresh-case").await;
        let user = util::test_dir("refresh-case-user");
        for rel in ["Note.txt", "Case/A.txt", "Case/Deep/B.txt", "b.txt"] {
            put(&user, rel, rel.as_bytes());
        }
        let project = w.import(&user, json!({})).await;
        fs::rename(user.join(from), user.join("between")).unwrap();
        fs::rename(user.join("between"), user.join(to)).unwrap();
        put(&user, "b.txt", b"changed too");
        for round in 1..=2 {
            let project = done(&mut w, &project, "/refresh", Value::Null).await;
            assert!(project["problem"].is_null(), "{from}, refresh {round}: {project}");
        }
        let mirror = mirror_of(&w, &project);
        assert_eq!(fs::read(mirror.join("b.txt")).unwrap(), b"changed too");
        let names: Vec<_> = fs::read_dir(&mirror).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert!(names.contains(&to.to_string()) && !names.contains(&from.to_string()), "{names:?}");
        let listed = crate::worktree::git_limited(&mirror, &["ls-files"], GIT_CHECK_LIMIT).await.stdout;
        assert_eq!(listed.lines().filter(|l| l.starts_with(to)).count(), if to == "case" { 2 } else { 1 }, "{listed}");
        assert_eq!(listed.lines().count(), 4, "{listed}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_changes_of_the_settings_at_once_both_count() {
    let mut w = world("patch-twice").await;
    let user = util::test_dir("patch-twice-user");
    put(&user, "a.txt", b"a");
    let project = w.import(&user, json!({})).await;
    let at = url(&project, "");
    for i in 0..40 {
        let (ignore, include) = (json!([format!("i{i}")]), json!([format!("n{i}")]));
        let (one, two) =
            tokio::join!(w.send("PATCH", &at, json!({ "ignore": ignore })), w.send("PATCH", &at, json!({ "include": include })));
        assert_eq!((one.0, two.0), (200, 200));
        let now = w.send("GET", &at, Value::Null).await.1["project"].clone();
        assert_eq!((&now["ignore"], &now["include"]), (&ignore, &include), "round {i}");
    }
}

#[tokio::test]
async fn a_result_that_cannot_be_stored_ends_the_operation_for_every_window() {
    let mut w = world("result-lost").await;
    let user = util::test_dir("result-lost-user");
    put(&user, "a.txt", b"a");
    let broken = "CREATE TRIGGER t BEFORE UPDATE OF last_sync_sha ON local_projects BEGIN SELECT RAISE(ABORT, 'disk I/O'); END;";
    w.state.db.call(move |conn| Ok(conn.execute_batch(broken)?)).await.unwrap();
    let project = w.import(&user, json!({})).await;
    assert!(project["progress"].is_null(), "{project}");
    assert_eq!(project["problem"]["code"], "LOCAL_PROJECT_COPY_FAILED", "{project}");
    assert!(!project["problem"]["message"].as_str().unwrap().contains("disk I/O"), "{project}");
    w.state.db.call(|conn| Ok(conn.execute_batch("DROP TRIGGER t")?)).await.unwrap();
    let project = done(&mut w, &project, "/refresh", Value::Null).await;
    assert_eq!((&project["status"], &project["problem"]), (&json!("READY"), &Value::Null), "{project}");
}

// Nothing is wrong with the copy: the user is not sent off to delete the project.
#[tokio::test]
async fn a_git_that_did_not_answer_is_told_as_that_and_never_as_a_reason_to_delete_the_project() {
    use crate::process::pretend::{End, in_dir, pretend};
    let mut w = world("copy-silent").await;
    let user = util::test_dir("copy-silent-user");
    put(&user, "a.txt", b"a");
    let told = |project: &Value, ended: &str| {
        assert_eq!(project["problem"]["code"], "GIT_NOT_RESPONDING", "{project}");
        let message = project["problem"]["message"].as_str().unwrap();
        assert!(message.starts_with(ended) && message.contains("你的文件夹没有动过") && message.contains("稍后再试"), "{message}");
        assert!(!message.contains("删除") && !message.contains("git commit"), "{message}");
    };
    let silence = pretend(End::TimedOut, in_dir(&w.data, &["commit"]));
    let project = w.import(&user, json!({})).await;
    assert_eq!((silence.hits(), &project["status"], &project["hasCopy"]), (1, &json!("FAILED"), &json!(false)), "{project}");
    told(&project, "git 没有及时回应");
    drop(silence);
    let project = done(&mut w, &project, "/refresh", Value::Null).await;
    assert_eq!((&project["status"], &project["problem"]), (&json!("READY"), &Value::Null), "{project}");

    for (end, ended) in [(End::TimedOut, "git 没有及时回应"), (End::NotStarted, "git 没能正常运行")] {
        put(&user, "a.txt", ended.as_bytes());
        let silence = pretend(end, in_dir(&w.data, &["commit"]));
        let project = done(&mut w, &project, "/refresh", Value::Null).await;
        assert_eq!((silence.hits(), &project["status"], &project["hasCopy"]), (1, &json!("READY"), &json!(true)), "{project}");
        told(&project, ended);
    }
    let project = done(&mut w, &project, "/refresh", Value::Null).await;
    assert_eq!((&project["status"], &project["problem"]), (&json!("READY"), &Value::Null), "{project}");
}

struct Peek {
    id: String,
    opened: std::cell::Cell<u32>,
    totals: std::cell::RefCell<Vec<Option<u64>>>,
}

impl Probe for Peek {
    fn attributes(&self, _: &Path, _: &fs::Metadata) -> u32 {
        0
    }

    fn open(&self, _: &Path) -> io::Result<()> {
        self.opened.set(self.opened.get() + 1);
        if self.opened.get() == 1500 {
            self.totals.borrow_mut().push(jobs::live(&self.id).running.unwrap().total_files);
        }
        Ok(())
    }
}

impl Source for Peek {
    fn copied(&self, _: &str) -> io::Result<()> {
        if self.totals.borrow().len() == 1 {
            self.totals.borrow_mut().push(jobs::live(&self.id).running.unwrap().total_files);
        }
        Ok(())
    }
}

#[tokio::test]
async fn the_total_is_known_only_once_everything_was_looked_at() {
    let w = world("totals").await;
    let user = util::test_dir("totals-user");
    for i in 0..1600 {
        put(&user, &format!("d/{i}.txt"), b"x");
    }
    let (data, root) = (w.data.to_path_buf(), user.to_path_buf());
    let register =
        move |conn: &mut rusqlite::Connection| registry::register(conn, &data, &root, Consent { at: 1, text_hash: HASH }).map_err(refused);
    let row = w.state.db.call(register).await.unwrap();
    let turn = jobs::begin(&row.id, "SCANNING").unwrap();
    let peek = Peek { id: row.id.clone(), opened: 0.into(), totals: Vec::new().into() };
    jobs::run(&w.state, row, turn, None, &peek).await;
    assert_eq!(*peek.totals.borrow(), [None, Some(1600)]);
}

/// Git is looked for before every operation that needs it, so a missing Git is what the user is told.
#[test]
fn every_operation_that_uses_git_asks_for_it_first() {
    let routes = include_str!("routes.rs");
    for name in ["create", "refresh", "answer"] {
        let start = routes.find(&format!("async fn {name}(")).unwrap();
        let body = &routes[start..start + routes[start..].find("\n}\n").unwrap()];
        // `create` hands the start to `register`, which goes on without its caller.
        let begun = body.find(if name == "create" { "to_the_end(register(" } else { "jobs::start(" });
        let asked = body.find("need_git(&state).await?");
        assert!(asked.is_some() && asked < begun, "{name}");
    }
}

// A run of another process (the MCP tool `dispatch_worker` dispatches in its own) or a dispatch going
// on: refresh, delete and a yes are refused in plain words, and nothing is lost by it.
#[tokio::test]
async fn work_on_the_folder_refuses_refresh_delete_and_an_answer() {
    use crate::local::{lock, work};
    let mut w = world("refresh-in-use").await;
    let (user, big) = (util::test_dir("refresh-in-use-user"), util::test_dir("refresh-in-use-big"));
    put(&user, "a.txt", b"a");
    put(&big, "a.txt", b"a");
    put(&big, "b.txt", b"b");
    limit(&big, 1, 5);
    let project = w.import(&user, json!({})).await;
    let asking = w.import(&big, json!({})).await;
    let yes = json!({ "askId": asking["ask"]["id"], "accepted": true, "textHash": HASH });
    let id = |p: &Value| p["id"].as_str().unwrap().to_string();
    put(&user, "a.txt", b"later");
    for by_a_run in [true, false] {
        let mut held = Vec::new();
        for project in [&project, &asking] {
            let lock = if by_a_run { lock::run(&w.data, &id(project), "run_1") } else { lock::project(&w.data, &id(project)) };
            held.push(lock.unwrap().unwrap());
        }
        for (method, project, tail, body) in
            [("POST", &project, "/refresh", Value::Null), ("DELETE", &project, "", Value::Null), ("POST", &asking, "/answer", yes.clone())]
        {
            let answer = w.send(method, &url(project, tail), body).await;
            assert_eq!(code(&answer), (409, "LOCAL_PROJECT_IN_USE"), "{method} {tail}");
            assert!(answer.1["error"].as_str().unwrap().contains("你的文件夹没有动过"), "{answer:?}");
        }
        assert_eq!(fs::read(mirror_of(&w, &project).join("a.txt")).unwrap(), b"a");
        let (_, detail) = w.send("GET", &url(&project, ""), Value::Null).await;
        assert_eq!((detail["project"]["status"].as_str(), &detail["project"]["problem"]), (Some("READY"), &Value::Null));
        let (_, detail) = w.send("GET", &url(&asking, ""), Value::Null).await;
        assert_eq!(detail["project"]["ask"]["id"], yes["askId"], "the question is still open");
    }
    // Everybody is gone: the same three go through, and what they held is free again afterwards.
    let answered = done(&mut w, &asking, "/answer", yes).await;
    assert_eq!(answered["status"], "READY", "{answered}");
    done(&mut w, &project, "/refresh", Value::Null).await;
    assert_eq!(fs::read(mirror_of(&w, &project).join("a.txt")).unwrap(), b"later");
    let row = load(&w.state, &id(&project)).await.unwrap();
    drop(work::claim(&w.state, &row, false).await.unwrap());
    assert_eq!(w.send("DELETE", &url(&project, ""), Value::Null).await.0, 200);
    assert!(!w.data.join("local-locks").join(format!("{}.lock", id(&project))).exists());
}

// A refresh holds the project to its end: nothing is dispatched on a copy that is being written.
#[tokio::test]
async fn a_refresh_keeps_dispatches_out() {
    use crate::local::work;
    let mut w = world("refresh-holds").await;
    let user = util::test_dir("refresh-holds-user");
    put(&user, "a.txt", b"a");
    let project = w.import(&user, json!({})).await;
    let id = project["id"].as_str().unwrap().to_string();
    let row = load(&w.state, &id).await.unwrap();
    let (turn, _) = jobs::begin(&id, "SCANNING").unwrap().claim(&w.state, &row, None).await.unwrap();
    let folder = user.to_string_lossy().into_owned();
    assert!(tokio::time::timeout(Duration::from_millis(500), work::hold(&w.state, &folder)).await.is_err());
    jobs::run(&w.state, row, turn, None, &Native).await;
    assert!(work::hold(&w.state, &folder).await.unwrap().is_some());
}

// Results that never reached the folder go only after the user was told about them.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_says_first_what_was_never_written_back() {
    use crate::orchestrator::local_run_tests::Fixture;
    let f = Fixture::new("l6-discard").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    f.leave("plan_a", json!({"phase": "REVIEWED", "settled": true})).await;
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let asked = delete(f.state.clone(), project.id.clone(), false).await.unwrap_err();
    assert_eq!((asked.status, asked.code), (axum::http::StatusCode::CONFLICT, Some("LOCAL_PROJECT_UNMERGED")));
    assert!(asked.message.contains("1 轮") && asked.message.contains("改说明"), "{}", asked.message);
    assert!(f.mirror.join(".git").is_dir());
    delete(f.state.clone(), project.id, true).await.unwrap();
    assert!(!f.mirror.exists());
    assert_eq!(std::fs::read_to_string(f.user.join("说明.txt")).unwrap(), "第一版\r\n");
    f.end().await;
}

// Deleting the copy deletes the old contents a write-back kept: what is half written goes back first,
// and while it cannot, nothing is deleted, whatever the user agreed to.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_takes_back_first_what_is_half_written() {
    use crate::local::writeback::{CrashPoint, TestHooks};
    use crate::orchestrator::local_publish_tests::{contents, three};
    use crate::orchestrator::local_run_tests::Fixture;
    let f = Fixture::new("l6-delete-half").await;
    let before = contents(&f.user);
    f.delivered(three).await;
    f.cut_off(TestHooks { crash: Some(CrashPoint::AfterOp(1)), ..Default::default() }).await;
    assert_ne!(contents(&f.user), before, "nothing was half written");
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    f.faults(TestHooks { fail_attempt: Some(std::sync::Arc::new(|_, _| Some(std::io::Error::other("held")))), ..Default::default() });
    let refused = delete(f.state.clone(), project.id.clone(), true).await.unwrap_err();
    assert_eq!(refused.code, Some("LOCAL_PROJECT_IN_USE"), "{}", refused.message);
    assert!(f.mirror.join(".git").is_dir());
    f.faults(TestHooks::default());
    delete(f.state.clone(), project.id, true).await.unwrap();
    assert!(!f.mirror.exists());
    assert_eq!(contents(&f.user), before);
    f.finished().await;
}

// Trying again alone never helps here: the words name the folder in the way and say what to do with it.
#[tokio::test]
async fn a_refresh_says_what_is_in_the_way_of_a_file_of_the_copy() {
    let mut w = world("refresh-blocked").await;
    let user = util::test_dir("refresh-blocked-user");
    put(&user, "a.txt", b"a");
    let project = w.import(&user, json!({})).await;
    let file = mirror_of(&w, &project).join(".git").join("agentoffice-no-ignores");
    fs::remove_file(&file).unwrap();
    put(&file, "inside", b"x");
    let project = done(&mut w, &project, "/refresh", Value::Null).await;
    assert_eq!(project["problem"]["code"], "LOCAL_PROJECT_COPY_FAILED", "{project}");
    let message = project["problem"]["message"].as_str().unwrap();
    assert!(message.contains(&*file.to_string_lossy()) && message.contains("移走或删掉") && !message.contains("请重试"), "{message}");
    assert!(file.join("inside").is_file(), "the folder was removed");
    fs::remove_dir_all(&file).unwrap();
    let project = done(&mut w, &project, "/refresh", Value::Null).await;
    assert!(project["problem"].is_null(), "{project}");
}

// The link goes, what it leads to stays as it is, and the copy has its own empty file again.
#[tokio::test]
async fn a_link_in_the_place_of_a_file_of_the_copy_is_taken_out() {
    let mut w = world("refresh-own-link").await;
    let (user, other) = (util::test_dir("refresh-own-link-user"), util::test_dir("refresh-own-link-other"));
    put(&user, "a.txt", b"a");
    put(&other, "folder/theirs.txt", b"theirs");
    put(&other, "list", b"*.log\n");
    let project = w.import(&user, json!({})).await;
    let file = mirror_of(&w, &project).join(".git").join("agentoffice-no-ignores");
    // A link to a file needs a right on Windows that this user may not have.
    for target in if cfg!(windows) { &["folder"][..] } else { &["folder", "list"] } {
        fs::remove_file(&file).unwrap();
        link_dir(&file, &other.join(target));
        let before = snapshot(&other);
        let project = done(&mut w, &project, "/refresh", Value::Null).await;
        assert!(project["problem"].is_null(), "{target}: {project}");
        assert_eq!(snapshot(&other), before, "{target}: written through the link");
        assert!(fs::symlink_metadata(&file).unwrap().is_file() && fs::read(&file).unwrap().is_empty(), "{target}");
    }
}
