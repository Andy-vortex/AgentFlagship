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
        let listed = worktree::git_limited(&mirror, &["ls-files"], GIT_CHECK_LIMIT).await.stdout;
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
        let (asked, begun) = (body.find("need_git(&state).await?"), body.find("jobs::start("));
        assert!(asked.is_some() && asked < begun, "{name}");
    }
}
