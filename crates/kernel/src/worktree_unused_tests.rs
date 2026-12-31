//! What a start does with the folders of members: real repositories, real folders, a real database.

use std::time::{Duration, Instant};

use super::super::leftovers::look;
use super::super::leftovers::tests::{commit, contents, run, shut};
use super::super::list::Listed;
use super::super::tests::repo;
use super::*;
use crate::repo as store;
use crate::routes::confirmed::Confirmed;
use crate::util::{TestDir, dir_link, test_dir};
use crate::worktree_quarantine::{Kind, Quarantine, Target, path_key, tests::test_state};

/// What `main` does with the work trees at a start, on the database as it is in `data`; the lines it logged about them.
async fn start(data: &Path, ws: &Path) -> Vec<Value> {
    let state: Shared = test_state(data);
    let workspace = ws.to_string_lossy().into_owned();
    state.db.call(move |conn| store::ensure_default_session(conn, &workspace, "claude")).await.unwrap();
    listed_by(&state, data, vec![]).await
}

async fn listed_by(state: &Shared, data: &Path, elsewhere: Vec<Kept>) -> Vec<Value> {
    let trees = Worktrees::new(data);
    crate::logging::taken_for_test();
    list_on_start(state, trees, tokio::spawn(async move { Ok(elsewhere) })).await.unwrap();
    state.db.close();
    crate::logging::taken_for_test().into_iter().filter(|line| line["component"] == "WORKTREE").collect()
}

fn list(data: &Path) -> Vec<Leftover> {
    List::of(data).entries().unwrap()
}

fn entry(data: &Path, dir: &Path) -> Leftover {
    let all = list(data);
    let same: Vec<&Leftover> = all.iter().filter(|one| path_key(&one.path) == path_key(dir)).collect();
    assert_eq!(same.len(), 1, "{}: {all:?}", dir.display());
    same[0].clone()
}

fn summary(lines: &[Value]) -> String {
    let said: Vec<&str> = lines.iter().filter_map(|line| line["message"].as_str()).filter(|said| said.contains("没有动它们")).collect();
    assert_eq!(said.len(), 1, "{lines:?}");
    said[0].to_string()
}

/// All of the data folder but the list and the log, and what git has.
fn everything(data: &Path, ws: &Path) -> Vec<std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>> {
    let trees = data.join("worktrees");
    let refs = ["refs", "worktrees"].map(|name| contents(&ws.join(".git").join(name)));
    [contents(&trees)].into_iter().chain(refs).collect()
}

fn lose_the_database(data: &Path) {
    for file in fs::read_dir(data).unwrap().flatten() {
        if file.file_name().to_string_lossy().starts_with("history.db") {
            fs::remove_file(file.path()).unwrap();
        }
    }
}

struct Started {
    ws: TestDir,
    data: TestDir,
    trees: Worktrees,
    known: String,
}

/// A data folder with one conversation, which has the member `t0`.
async fn started(label: &str) -> Started {
    let (ws, data) = (repo(label).await, test_dir(&format!("{label}-data")));
    let state = test_state(&data);
    let workspace = ws.to_string_lossy().into_owned();
    let session = state.db.call(move |conn| store::ensure_default_session(conn, &workspace, "claude")).await.unwrap();
    let known = session["id"].as_str().unwrap().to_string();
    let trees = Worktrees::new(&data);
    trees.prepare(&state.db, &ws, &known, "t0", Some("HEAD")).await.unwrap();
    state.db.close();
    Started { ws, data, trees, known }
}

impl Started {
    async fn member(&self, session: &str, thread: &str) -> PathBuf {
        let (db, _dir) = super::super::tests::db("wu-member");
        let made = self.trees.prepare(&db, &self.ws, session, thread, Some("HEAD")).await.unwrap().execution_path;
        db.close();
        made
    }

    async fn again(&self) -> Vec<Value> {
        start(&self.data, &self.ws).await
    }
}

/// This file may not have anything in it that deletes, renames, or runs git: see the head of `worktree_unused.rs`. What
/// deletes takes a `Confirmed` besides, which cannot be made here.
#[test]
fn a_start_has_no_way_to_delete() {
    let sources = [
        ("worktree_unused.rs", include_str!("worktree_unused.rs")),
        ("orphans.rs", include_str!("orchestrator/orphans.rs").split("#[cfg(test)]\nmod tests").next().unwrap()),
    ];
    // Nor the quarantine list, which a start asks: it may drop an entry of its own, no folder, registration or branch.
    let quarantine = include_str!("worktree_quarantine.rs");
    for (at, line) in quarantine.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//")) {
        for word in ["remove_dir", "remove_file", "remove_reclaimed", "reclaim_", "rename(", "git(", "delete_branch", "Command::"] {
            assert!(!line.contains(word), "worktree_quarantine.rs:{}: {word}: {line}", at + 1);
        }
    }
    for (name, source) in sources {
        for (at, line) in source.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//")) {
            for word in ["remove", "delete", "rename", "git(", "guard", "occupancy", "probe_", "Confirmed", "cleanup", "write(", "Command"]
            {
                // The word for how a deletion is told of.
                assert!(!line.replace("State::Remove", "").contains(word), "{name}:{}: {word}: {line}", at + 1);
            }
        }
    }
    // And `main` has nothing to do with work trees but this.
    let main = include_str!("main.rs");
    let code = main.lines().map(str::trim).filter(|line| !line.starts_with("//"));
    let calls: Vec<&str> = code.filter(|line| line.contains("worktree") && line.contains("::")).collect();
    assert_eq!(calls, ["worktree::unused::list_on_start(&state, worktree::Worktrees::new(&data_dir), candidates);"]);
    assert!(!main.contains("Confirmed"));
}

#[tokio::test]
async fn a_result_outlives_the_database() {
    let at = started("wu-lost").await;
    let files = at.member(&at.known, "t1").await;
    let commits = at.member(&at.known, "t2").await;
    fs::write(files.join("a.txt"), "hours of work\n").unwrap();
    fs::write(files.join("new.txt"), "more of it\n").unwrap();
    commit(&commits, "committed.txt").await;
    let before = everything(&at.data, &at.ws);

    assert_eq!(at.again().await, Vec::<Value>::new(), "a known session is left alone");
    assert!(everything(&at.data, &at.ws) == before && list(&at.data).is_empty());

    lose_the_database(&at.data);
    let lines = at.again().await;
    assert!(everything(&at.data, &at.ws) == before, "nothing is lost with the database");
    let said = summary(&lines);
    assert!(said.contains("发现 3 个不再使用的成员工作目录") && said.contains(super::super::list::FILE), "{said}");
    for dir in [&files, &commits] {
        let one = entry(&at.data, dir);
        assert_eq!((one.state, one.session.as_deref()), (State::Left, Some(at.known.as_str())));
        assert!(one.why.contains("数据库可能丢了或换过"), "{one:?}");
        assert_eq!(one.repository.map(|place| path_key(&place)), Some(path_key(&at.ws)));
    }

    // By the next start the new database knows a session with a work tree of its own: the others are on the list still.
    let state = test_state(&at.data);
    let new = state.db.call(|conn| store::list_sessions(conn)).await.unwrap()[0]["id"].as_str().unwrap().to_string();
    at.trees.prepare(&state.db, &at.ws, &new, "t3", Some("HEAD")).await.unwrap();
    let (before, was) = (everything(&at.data, &at.ws), entry(&at.data, &files));
    listed_by(&state, &at.data, vec![]).await;
    assert!(everything(&at.data, &at.ws) == before, "nor later");
    let now = entry(&at.data, &files);
    assert_eq!(now.why, "数据库里没有它的对话");
    assert_eq!((now.found_at, list(&at.data).len()), (was.found_at, 3), "once, and since when");
}

/// Untouched folders too: a start does not look, and nobody said that they may go.
#[tokio::test]
async fn a_start_puts_down_what_nobody_uses_and_touches_nothing() {
    let at = started("wu-start").await;
    let (gone, listed) = (at.member("gone", "t1").await, at.member("gone", "t2").await);
    let state = test_state(&at.data);
    bind_database(&state);
    let target = Target { path: listed.clone(), workspace_path: at.ws.to_path_buf(), branch_name: None, thread_id: None };
    assert!(at.trees.quarantine(&target, Kind::Shutdown, "关机时退出仍未确认", &[]).await);
    fs::create_dir(at.trees.base().join("empty")).unwrap();
    let stray = at.trees.base().join("notes.md");
    fs::write(&stray, "work\n").unwrap();
    let before = everything(&at.data, &at.ws);
    let candidate = Kept { path: std::env::temp_dir().join("agentoffice-run-none/checkout"), why: "它的项目现在够不着".into() };
    let lines = listed_by(&state, &at.data, vec![candidate.clone()]).await;
    assert!(everything(&at.data, &at.ws) == before, "no folder, no registration, no branch");
    assert!(summary(&lines).contains("发现 3 个"), "{lines:?}");
    assert_eq!(entry(&at.data, &gone).why, "数据库里没有它的对话");
    assert_eq!(entry(&at.data, &listed).why, "在隔离清单里：关机时退出仍未确认");
    assert!(entry(&at.data, &stray).why.contains("不是程序放在这里的文件"));
    assert_eq!(entry(&at.data, &candidate.path).state, State::Gone);
    assert_eq!(list(&at.data).len(), 4, "a session folder with nothing in it is none");

    // The next one finds the same, and does not even write it down again.
    let file = at.trees.list_of_leftovers().path().to_path_buf();
    let written = fs::metadata(&file).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(30));
    assert!(summary(&at.again().await).contains("发现 3 个"));
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), written);

    // One that went meanwhile is said to be gone, not left out; one whose conversation is back is no leftover.
    run(&at.ws, &["worktree", "remove", "--force", &gone.to_string_lossy()]).await;
    let state = test_state(&at.data);
    state.db.call(|conn| Ok(conn.execute_batch("UPDATE sessions SET id = 'gone'")?)).await.unwrap();
    listed_by(&state, &at.data, vec![]).await;
    let one = entry(&at.data, &gone);
    assert_eq!(one.state, State::Gone);
    assert!(one.note.unwrap().contains("已经不在了"));
    assert_eq!(entry(&at.data, &listed).state, State::Left, "quarantined is quarantined");
    assert_eq!(entry(&at.data, &at.trees.base().join(&at.known).join("t0")).state, State::Left);
    let state = test_state(&at.data);
    let known = at.known.clone();
    state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET id = ?1", [known])?)).await.unwrap();
    listed_by(&state, &at.data, vec![]).await;
    assert_eq!(entry(&at.data, &at.trees.base().join(&at.known).join("t0")).state, State::Used);
}

#[tokio::test]
async fn sessions_that_cannot_be_read_make_no_folder_a_leftover() {
    let at = started("wu-unread").await;
    let dir = at.member("gone", "t1").await;
    let half = at.member(&at.known, "t2").await;
    fs::rename(&half, half.with_file_name("t2.deleting")).unwrap();
    let state = test_state(&at.data);
    state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE sessions RENAME TO elsewhere")?)).await.unwrap();
    let lines = listed_by(&state, &at.data, vec![]).await;
    assert!(dir.join("a.txt").exists());
    assert!(lines.iter().any(|line| line["message"].as_str().unwrap().contains("读不到对话列表")), "{lines:?}");
    // Whatever stopped in the middle says so itself.
    assert_eq!(list(&at.data).len(), 1);
    assert_eq!(entry(&at.data, &half).now_at, Some(half.with_file_name("t2.deleting")));
}

#[tokio::test]
async fn one_session_that_cannot_be_read_is_not_left_out() {
    let at = started("wu-one").await;
    let state = test_state(&at.data);
    state.db.call(|conn| Ok(conn.execute("UPDATE sessions SET id = CAST(id AS BLOB)", [])?)).await.unwrap();
    let lines = listed_by(&state, &at.data, vec![]).await;
    assert!(lines.iter().any(|line| line["message"].as_str().unwrap().contains("读不到对话列表")), "{lines:?}");
    assert!(list(&at.data).is_empty());
}

/// A stop in the middle of a deletion or of a look whether a folder is in use, also in a conversation that is there.
#[tokio::test]
async fn a_folder_left_under_another_name_is_found_and_not_said_to_be_gone() {
    let at = started("wu-half").await;
    let mut dirs = Vec::new();
    for (session, thread, ending) in
        [("gone", "t1", ".af-probe-4321-0"), (at.known.as_str(), "t2", ".af-probe-4321-1"), (at.known.as_str(), "t3", ".deleting")]
    {
        let dir = at.member(session, thread).await;
        let target = Target { path: dir.clone(), workspace_path: at.ws.to_path_buf(), branch_name: None, thread_id: None };
        let state = test_state(&at.data);
        bind_database(&state);
        assert!(thread != "t1" || at.trees.quarantine(&target, Kind::Shutdown, "x", &[]).await);
        state.db.close();
        let aside = dir.with_file_name(format!("{thread}{ending}"));
        fs::rename(&dir, &aside).unwrap();
        dirs.push((dir, aside));
    }
    // One that this very program looks at just now.
    let mine = at.member(&at.known, "t4").await;
    fs::rename(&mine, mine.with_file_name(format!("t4.af-probe-{}-0", std::process::id()))).unwrap();
    let before = everything(&at.data, &at.ws);
    let lines = at.again().await;
    assert!(summary(&lines).contains("发现 3 个"), "{lines:?}");
    assert!(everything(&at.data, &at.ws) == before, "neither renamed nor unregistered");
    for (dir, aside) in &dirs {
        let one = entry(&at.data, dir);
        assert_eq!((one.state, one.now_at.as_ref()), (State::Left, Some(aside)), "{one:?}");
        assert!(look(&one.item()).await.nothing());
    }
    // Its own name was taken again: they are two.
    fs::create_dir(&dirs[2].0).unwrap();
    at.again().await;
    assert_eq!(entry(&at.data, &dirs[2].1).state, State::Left);
}

#[tokio::test]
async fn a_list_that_cannot_be_read_holds_up_nothing_and_is_not_thrown_away() {
    let at = started("wu-list").await;
    let dir = at.member("gone", "t1").await;
    let file = at.trees.list_of_leftovers().path().to_path_buf();
    fs::write(&file, "{ no list").unwrap();
    let lines = at.again().await;
    assert!(summary(&lines).contains("发现 1 个"), "{lines:?}");
    assert_eq!(entry(&at.data, &dir).state, State::Left);
    let aside = lines.iter().find(|line| line["message"].as_str().unwrap().contains("残留清单坏了")).unwrap();
    assert_eq!(fs::read_to_string(aside["fields"]["path"].as_str().unwrap()).unwrap(), "{ no list");

    // One of a newer version is left as it is.
    let newer = r#"{"version":2,"entries":{}}"#;
    fs::write(&file, newer).unwrap();
    let lines = at.again().await;
    assert!(summary(&lines).contains("没能更新"), "{lines:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), newer);
    // And one that is a folder.
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    assert!(summary(&at.again().await).contains("没能更新"));
    assert!(dir.join("a.txt").exists() && file.is_dir());
}

#[tokio::test]
async fn folders_that_lead_elsewhere_are_not_looked_behind() {
    let (data, outside) = (test_dir("wu-link"), test_dir("wu-link-outside"));
    fs::create_dir_all(outside.join("t1")).unwrap();
    let trees = Worktrees::with_quarantine(&data, Quarantine::memory());
    fs::create_dir_all(trees.base().join("gone")).unwrap();
    dir_link(&trees.base().join("gone/t2"), &outside);
    dir_link(&trees.base().join("linked"), &outside);
    let scan = trees.unused(Some(&HashSet::new()), vec![]);
    let mut found: Vec<&PathBuf> = scan.found.iter().map(|one| &one.path).collect();
    found.sort();
    assert_eq!(found, [&trees.base().join("gone").join("t2"), &trees.base().join("linked")], "{scan:?}");
}

#[tokio::test]
async fn a_folder_that_cannot_be_looked_into_is_told() {
    let at = started("wu-shut").await;
    let dir = at.member("gone", "t1").await;
    let closed = shut(dir.parent().unwrap(), true);
    let lines = at.again().await;
    shut(dir.parent().unwrap(), false);
    if closed {
        let line = lines.iter().find(|line| line["message"].as_str().unwrap().contains("看不进去")).unwrap();
        assert!(line["fields"]["why"][0].as_str().unwrap().contains("gone"), "{line}");
        assert!(list(&at.data).is_empty());
    }
}

/// Another kernel deletes them while this one starts: each is on the list once, as deleted by the program.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_another_kernel_deletes_meanwhile_is_no_second_entry() {
    let at = started("wu-race").await;
    let mut dirs = Vec::new();
    for i in 0..6 {
        dirs.push(at.member("gone", &format!("m{i}")).await);
    }
    let look_and_list = |trees: &Worktrees| {
        let none = HashSet::new();
        let scan = trees.unused(Some(&none), vec![]);
        trees.list_of_leftovers().change(|all| enter(all, scan.found, Some(&none), trees)).unwrap();
    };
    // Between its name and the question where it is.
    for (thread, back) in [("m0", false), ("m1", true)] {
        let dir = at.trees.base().join("gone").join(thread);
        let going = dir.with_file_name(format!("{thread}.deleting"));
        fs::rename(&dir, &going).unwrap();
        super::super::removing::meanwhile::set(
            move |plain, aside| {
                if back { fs::rename(aside, plain).unwrap() } else { fs::remove_dir_all(aside).unwrap() }
            },
        );
        let found = at.trees.unused(Some(&HashSet::new()), vec![]).found;
        let names: Vec<String> = found.iter().map(|one| name_of(&one.path)).collect();
        assert!(!names.contains(&name_of(&going)), "{thread}: {names:?}");
        assert_eq!(names.contains(&thread.to_string()), back, "{names:?}");
    }
    // And as it comes: two that work on one data folder.
    let ends = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let starts = {
        let (trees, ends) = (at.trees.clone(), ends.clone());
        std::thread::spawn(move || {
            while !ends.load(std::sync::atomic::Ordering::Relaxed) {
                look_and_list(&trees);
            }
        })
    };
    for dir in &dirs[1..] {
        let item = super::super::leftovers::Item { path: dir.clone(), repository: Some(at.ws.to_path_buf()), registration: None };
        // Windows does not rename a folder while the other one reads its `.git`: then it is untouched, and asked for again.
        let mut done = at.trees.remove(&item, &Confirmed::in_a_test(None)).await;
        for _ in 0..200 {
            if done == Ok(None) {
                break;
            }
            assert!(dir.join("a.txt").exists(), "{done:?}");
            done = at.trees.remove(&item, &Confirmed::in_a_test(None)).await;
        }
        assert_eq!(done, Ok(None));
    }
    ends.store(true, std::sync::atomic::Ordering::Relaxed);
    starts.join().unwrap();
    look_and_list(&at.trees);
    let all = list(&at.data);
    let mut names: Vec<String> = all.iter().filter(|one| one.session.as_deref() == Some("gone")).map(|one| name_of(&one.path)).collect();
    names.sort();
    assert_eq!(names, ["m1", "m2", "m3", "m4", "m5"], "{all:?}");
    assert!(all.iter().filter(|one| dirs.contains(&one.path)).all(|one| one.state == State::Removed), "{all:?}");
}

/// The same, one step at a time. Another kernel gives a folder its name back when somebody uses it, and begins again: it
/// does that before a start asks where the folder is that it found under the other name, and between that and its next
/// question. However often it is seen, and under whichever name, it is one folder.
#[tokio::test]
async fn one_folder_seen_under_both_of_its_names_is_one_entry() {
    use super::super::removing::meanwhile::{set, set_last};
    let mut wrong = Vec::new();
    for known in [false, true] {
        for (first, then) in [(false, false), (true, false), (false, true), (true, true)] {
            let at = started("wu-names").await;
            let session = if known { at.known.clone() } else { "gone".to_string() };
            let dir = at.member(&session, "m1").await;
            let going = dir.with_file_name("m1.deleting");
            fs::rename(&dir, &going).unwrap();
            let turn = |plain: &Path, aside: &Path| {
                let (from, to) = if plain.exists() { (plain, aside) } else { (aside, plain) };
                fs::rename(from, to).unwrap();
            };
            if first {
                set(turn);
            }
            if then {
                set_last(turn);
            }
            let sessions = HashSet::from([at.known.clone()]);
            let scan = at.trees.unused(Some(&sessions), vec![]);
            at.trees.list_of_leftovers().change(|all| enter(all, scan.found, Some(&sessions), &at.trees)).unwrap();
            let (all, back) = (list(&at.data), first != then);
            let names: Vec<String> = all.iter().map(|one| name_of(&one.path)).collect();
            // One that is in use again is no leftover.
            let right = if known && back { names.is_empty() || names == ["m1"] } else { names == ["m1"] };
            let place = if back { dir } else { going };
            if !right || !scan.unread.is_empty() || all.iter().any(|one| one.state != State::Left || one.place() != place) {
                wrong.push(format!("known {known}, moved {first} {then}: {all:?} {:?}", scan.unread));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What really was left in the middle stays on the list: alone, and beside a folder that has its name by now.
#[tokio::test]
async fn what_was_left_in_the_middle_is_listed_beside_a_new_folder_of_its_name() {
    for new in ["none", "folder", "file"] {
        let at = started("wu-two").await;
        let dir = at.member("gone", "m1").await;
        let going = dir.with_file_name("m1.deleting");
        fs::rename(&dir, &going).unwrap();
        match new {
            "folder" => fs::create_dir(&dir).unwrap(),
            "file" => fs::write(&dir, "x").unwrap(),
            _ => {}
        }
        for _ in 0..2 {
            at.again().await;
            let all = list(&at.data);
            assert!(all.iter().all(|one| one.state == State::Left), "{new}: {all:?}");
            assert_eq!(all.len(), if new == "none" { 1 } else { 2 }, "{new}: {all:?}");
            let half = all.iter().find(|one| one.place() == going).unwrap();
            assert_eq!(half.path, if new == "none" { dir.clone() } else { going.clone() }, "{new}");
            assert!(half.why.contains("停在半路，它本来叫 m1"), "{half:?}");
        }
        assert!(going.join("a.txt").exists());
    }
}

/// That it cannot be told is no "it is not there".
#[tokio::test]
async fn a_folder_that_cannot_be_asked_for_any_more_is_told_of() {
    use super::super::removing::meanwhile::{set, set_last};
    for last in [false, true] {
        let at = started("wu-away").await;
        let drive = test_dir("wu-away-drive");
        let (here, away) = (drive.join("d"), drive.join("unplugged"));
        let dir = at.member("gone", "m1").await;
        fs::rename(&dir, dir.with_file_name("m1.deleting")).unwrap();
        fs::rename(at.trees.base(), &here).unwrap();
        dir_link(at.trees.base(), &here);
        // The drive goes in that moment.
        let (from, to) = (here.clone(), away.clone());
        let event = move |_: &Path, _: &Path| fs::rename(&from, &to).unwrap();
        if last {
            set_last(event)
        } else {
            set(event)
        }
        let sessions = HashSet::from([at.known.clone()]);
        let scan = at.trees.unused(Some(&sessions), vec![]);
        assert!(scan.unread.iter().any(|why| why.contains("m1.deleting：") && why.contains("够不着")), "{last}: {scan:?}");
        at.trees.list_of_leftovers().change(|all| enter(all, scan.found, Some(&sessions), &at.trees)).unwrap();
        let said = |all: Vec<Leftover>| {
            assert!(all.iter().all(|one| one.state == State::Left && one.path == dir), "{last}: {all:?}");
            all.len()
        };
        assert_eq!(said(list(&at.data)), 1, "{last}");
        fs::rename(&away, &here).unwrap();
        at.again().await;
        assert_eq!(said(list(&at.data)), 1);
    }
}

/// Which entry a folder has does not go by the name the system resolves it to in the moment another kernel renames it.
#[tokio::test]
async fn a_folder_that_is_renamed_in_that_moment_has_the_same_entry() {
    use crate::worktree_quarantine::tests::by_then::{over, renamed};
    let at = started("wu-moment").await;
    let dir = at.member("gone", "m1").await;
    let none = HashSet::new();
    let list_of = at.trees.list_of_leftovers();
    let look = |moment: Option<&Path>| {
        let scan = at.trees.unused(Some(&none), vec![]);
        if let Some(now) = moment {
            renamed(&dir, now);
        }
        list_of.change(|all| enter(all, scan.found, Some(&none), &at.trees)).unwrap();
    };
    look(None);
    let before = list(&at.data);
    let going = dir.with_file_name("m1.deleting");
    fs::rename(&dir, &going).unwrap();
    renamed(&dir, &going);
    assert_eq!(path_key(&dir).last().unwrap(), "m1.deleting", "this is how the system tells it");
    // The entry is asked for in that moment, and what was found is not.
    look(Some(&going));
    over();
    let after = list(&at.data);
    assert_eq!(after.len(), before.len(), "{after:?}");
    assert_eq!(entry(&at.data, &dir).now_at.as_deref(), Some(&*going));
}

/// Nobody may take "not looked yet" or "could not be put down" for "nothing left over".
#[tokio::test]
async fn that_nothing_is_left_over_is_only_said_after_a_whole_look() {
    let at = started("wu-listed").await;
    let list = at.trees.list_of_leftovers();
    assert!(matches!(list.read(), Listed::NotYet { entries } if entries.is_empty()));
    assert!(!list.read().nothing());
    let began = now_ms();
    at.again().await;
    assert!(matches!(list.read(), Listed::Done { at, entries } if at >= began && entries.is_empty()));
    assert!(list.read().nothing());
    // The list is gone since.
    fs::remove_file(list.path()).unwrap();
    assert!(matches!(list.read(), Listed::NotUpdated { why, .. } if why.contains("不见了")));

    let dir = at.member("gone", "t1").await;
    at.again().await;
    assert!(matches!(list.read(), Listed::Done { entries, .. } if entries.len() == 1) && !list.read().nothing());
    // A start that is ending has not looked, and those of before are there still.
    let state = test_state(&at.data);
    state.orchestrator.shut_down();
    listed_by(&state, &at.data, vec![]).await;
    assert!(matches!(list.read(), Listed::NotYet { entries } if entries.len() == 1));
    // Not all could be asked: the conversations, the candidates.
    let state = test_state(&at.data);
    state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE sessions RENAME TO elsewhere")?)).await.unwrap();
    listed_by(&state, &at.data, vec![]).await;
    assert!(matches!(list.read(), Listed::NotUpdated { why, entries } if why.contains("读不到对话列表") && entries.len() == 1));
    let state = test_state(&at.data);
    state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE elsewhere RENAME TO sessions")?)).await.unwrap();
    list_on_start(&state, at.trees.clone(), tokio::spawn(async { Err("no temp folder".into()) })).await.unwrap();
    state.db.close();
    assert!(matches!(list.read(), Listed::NotUpdated { why, .. } if why.contains("no temp folder")));
    // It cannot be locked, or not read.
    let lock = list.path().with_extension("lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    at.again().await;
    assert!(matches!(list.read(), Listed::NotUpdated { why, entries } if why.contains("锁不上") && entries.len() == 1));
    fs::remove_dir(&lock).unwrap();
    fs::write(list.path(), "{").unwrap();
    assert!(matches!(list.read(), Listed::NotUpdated { why, .. } if why.contains("读不了")));
    // What was on it is not known any more, a registration that is there still for one, until somebody saw to it.
    for _ in 0..2 {
        at.again().await;
        assert!(matches!(list.read(), Listed::NotUpdated { why, entries } if why.contains("坏了") && entries.len() == 1));
    }
    let broken = |entry: &fs::DirEntry| entry.file_name().to_string_lossy().contains(".broken-");
    let aside: Vec<_> = fs::read_dir(&*at.data).unwrap().map(Result::unwrap).filter(broken).collect();
    assert_eq!(aside.len(), 1);
    fs::remove_file(aside[0].path()).unwrap();
    // As the window gets it.
    at.again().await;
    let told = serde_json::to_value(list.read()).unwrap();
    assert!(told["checked"] == "done" && told["at"].is_i64() && told["entries"][0]["state"] == "left", "{told}");
    assert!(dir.exists());
}

/// Then only the log can say which folders there are, and why: each, a candidate as well as a member's.
#[tokio::test]
async fn what_is_not_on_a_whole_list_is_in_the_log_one_by_one() {
    const EACH: &str = "残留清单这次不全，这个文件夹留着没动";
    let at = started("wu-each").await;
    let dir = at.member("gone", "t1").await;
    let candidates: Vec<Kept> =
        (0..60).map(|i| Kept { path: at.data.join(format!("agentoffice-run-{i}/checkout")), why: format!("reason {i}") }).collect();
    let each = |lines: &[Value]| -> Vec<(String, String)> {
        let of = |line: &Value, name: &str| line["fields"][name].as_str().unwrap().to_string();
        let all = lines.iter().filter(|line| line["message"] == EACH);
        all.map(|line| (of(line, "path"), of(line, "why"))).collect()
    };
    let whole = |lines: &[Value]| {
        let told = each(lines);
        assert_eq!(told.len(), 61, "{lines:?}");
        assert!(told.iter().any(|(path, why)| path_key(Path::new(path)) == path_key(&dir) && why.contains("没有它的对话")), "{told:?}");
        for one in &candidates {
            assert!(told.contains(&(one.path.to_string_lossy().into_owned(), one.why.clone())), "{one:?}");
        }
    };
    // All of it is on the list: the log has the number only.
    assert!(each(&listed_by(&test_state(&at.data), &at.data, candidates.clone()).await).is_empty());
    // Not everything could be asked.
    let state = test_state(&at.data);
    state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE sessions RENAME TO elsewhere")?)).await.unwrap();
    let told = each(&listed_by(&state, &at.data, candidates.clone()).await);
    assert_eq!(told.len(), 60, "whose the member's is cannot be told, the candidates are named: {told:?}");
    let state = test_state(&at.data);
    state.db.call(|conn| Ok(conn.execute_batch("ALTER TABLE elsewhere RENAME TO sessions")?)).await.unwrap();
    state.db.close();
    // A start that is ending looks for nothing and names none. The next one looks, and says so.
    let list = at.trees.list_of_leftovers();
    fs::remove_file(list.path()).unwrap();
    let state = test_state(&at.data);
    state.orchestrator.shut_down();
    let lines = listed_by(&state, &at.data, candidates.clone()).await;
    assert!(each(&lines).is_empty() && matches!(list.read(), Listed::NotYet { entries } if entries.is_empty()), "{lines:?}");
    let lines = listed_by(&test_state(&at.data), &at.data, vec![]).await;
    assert!(summary(&lines).contains("发现 1 个"), "{lines:?}");
    assert!(matches!(list.read(), Listed::Done { entries, .. } if entries.len() == 1 && path_key(&entries[0].path) == path_key(&dir)));
    let state = test_state(&at.data);
    state.orchestrator.shut_down();
    listed_by(&state, &at.data, candidates.clone()).await;
    // It cannot be locked: the start after the one that was ending names each.
    let lock = list.path().with_extension("lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    whole(&listed_by(&test_state(&at.data), &at.data, candidates.clone()).await);
    fs::remove_dir(&lock).unwrap();
    // It cannot be written.
    fs::remove_file(list.path()).unwrap();
    fs::create_dir(list.path()).unwrap();
    whole(&listed_by(&test_state(&at.data), &at.data, candidates.clone()).await);
}

/// A deletion that a stop came into is told as what it is, and nothing goes on with it.
#[tokio::test]
async fn a_deletion_that_stopped_in_the_middle_is_told_and_left() {
    let at = started("wu-stop").await;
    let mut dirs = Vec::new();
    for thread in ["begun", "renamed", "partly", "gone"] {
        dirs.push(at.member("gone", thread).await);
    }
    at.again().await;
    // As the list and the folders are when the program is killed there.
    let list_of = at.trees.list_of_leftovers();
    let put_down = |all: &mut Vec<Leftover>| {
        for one in all.iter_mut() {
            (one.state, one.run, one.confirmed_at) = (State::Removing, Some("another-run".into()), Some(7));
            one.touched = [&dirs[2], &dirs[3]].contains(&&one.path);
        }
    };
    list_of.change(put_down).unwrap();
    let going = |dir: &Path| dir.with_file_name(format!("{}.deleting", name_of(dir)));
    for dir in &dirs[1..3] {
        fs::rename(dir, going(dir)).unwrap();
    }
    fs::remove_file(going(&dirs[2]).join(".git")).unwrap();
    fs::remove_dir_all(&dirs[3]).unwrap();
    let before = everything(&at.data, &at.ws);
    for _ in 0..2 {
        let lines = at.again().await;
        assert!(summary(&lines).contains("发现 3 个不再使用的成员工作目录（其中 1 个上次删到一半）"), "{lines:?}");
        assert!(everything(&at.data, &at.ws) == before, "nothing goes on by itself");
        for (dir, state, said) in [
            (&dirs[0], State::Left, "还没动它程序就停了；东西都在 begun，"),
            (&dirs[1], State::Left, "还没动它程序就停了；东西都在 renamed.deleting，"),
            (&dirs[2], State::Half, "上次删到一半停了，剩下的在 partly.deleting；"),
        ] {
            let one = entry(&at.data, dir);
            assert_eq!((one.state, one.confirmed_at), (state, Some(7)), "{one:?}");
            assert!(one.note.as_ref().unwrap().contains(said), "{one:?}");
        }
        assert_eq!(entry(&at.data, &dirs[1]).now_at, Some(going(&dirs[1])));
        let last = entry(&at.data, &dirs[3]);
        assert_eq!((last.state, last.still_registered), (State::Gone, true));
        assert!(last.note.unwrap().contains("删的时候程序停了"));
    }
    // One that is being deleted right now, here or by another program with this data folder, is not touched by it.
    let (run, held) = list_of.begin_run().unwrap();
    let theirs = |all: &mut Vec<Leftover>| {
        let one = all.iter_mut().find(|one| one.path == dirs[0]).unwrap();
        (one.state, one.run, one.touched) = (State::Removing, Some(run), true);
    };
    list_of.change(theirs).unwrap();
    let was = entry(&at.data, &dirs[0]);
    at.again().await;
    assert_eq!(entry(&at.data, &dirs[0]), was);
    let kept = at.trees.remove(&was.item(), &Confirmed::in_a_test(None)).await.unwrap_err();
    assert!(kept.contains("已经在删它了") && dirs[0].exists(), "{kept}");
    drop(held);
    at.again().await;
    assert_eq!(entry(&at.data, &dirs[0]).state, State::Half);
    // The user may go on with it.
    let one = entry(&at.data, &dirs[2]);
    at.trees.remove(&one.item(), &Confirmed::in_a_test(None)).await.unwrap();
    assert!(!going(&dirs[2]).exists());
    assert_eq!(entry(&at.data, &dirs[2]).state, State::Removed);
}

/// How an entry goes on when the folder is seen again, or cannot be seen.
#[test]
fn an_entry_says_what_the_disk_says() {
    let dir = test_dir("wu-settle");
    let was = |path: &Path, state, touched| {
        let one = json!({ "path": path, "why": "x", "foundAt": 1, "state": "left", "note": "old", "run": "r", "stillRegistered": true });
        Leftover { state, touched, ..serde_json::from_value(one).unwrap() }
    };
    let now = |path: &Path, state, touched| {
        let mut one = was(path, state, touched);
        settle(&mut one, &dir);
        assert_eq!(one.run, None);
        one
    };
    let (here, gone, hidden) = (dir.join("t1"), dir.join("t2"), dir.join("a\0b"));
    fs::create_dir(&here).unwrap();
    // There again after it was gone, or after it was deleted.
    for (state, touched, then) in
        [(State::Gone, false, State::Left), (State::Removed, false, State::Left), (State::Gone, true, State::Half)]
    {
        let one = now(&here, state, touched);
        assert_eq!((one.state, one.note, one.still_registered), (then, None, false));
    }
    // Not to be seen: not said to be gone, and what a stop came into is what it was by then.
    for (state, touched, then) in [
        (State::Removing, true, State::Half),
        (State::Removing, false, State::Left),
        (State::Left, false, State::Left),
        (State::Half, true, State::Half),
    ] {
        let one = now(&hidden, state, touched);
        assert_eq!(one.state, then);
        assert!(one.note.unwrap().contains("现在看不到它"));
    }
    for (touched, said) in [(true, "删的时候程序停了"), (false, "还没动它程序就停了；现在文件夹已经不在了，不是程序删的")]
    {
        let one = now(&gone, State::Removing, touched);
        assert!(one.state == State::Gone && one.note.as_ref().unwrap().contains(said), "{one:?}");
    }
    assert_eq!(now(&gone, State::Removed, false), Leftover { run: None, ..was(&gone, State::Removed, false) });
}

/// Whose folder came while the database was asked has just begun.
#[test]
fn a_conversation_that_begins_at_the_start_is_no_leftover() {
    let names = |all: &[&str]| all.iter().map(|name| name.to_string()).collect::<HashSet<_>>();
    assert_eq!(in_use(vec!["known".into()], &names(&["known", "old"]), names(&["known", "old", "new"])), names(&["known", "new"]));
}

#[tokio::test]
async fn nothing_is_done_once_the_program_is_ending() {
    let at = started("wu-end").await;
    at.member("gone", "t1").await;
    let state = test_state(&at.data);
    state.orchestrator.shut_down();
    let lines = listed_by(&state, &at.data, vec![]).await;
    assert_eq!(lines, Vec::<Value>::new());
    assert!(list(&at.data).is_empty());
    assert_eq!(state.db.closed_call_count(), 0);
}

#[tokio::test]
async fn a_start_broadcasts_updated_on_success_and_failure_after_disk() {
    let at = started("wu-signal").await;
    let dir = at.member("gone", "t1").await;
    let list_of = at.trees.list_of_leftovers();

    // Success case: receive signal live and immediately read the list from disk.
    let state = test_state(&at.data);
    let mut rx = state.hub.tap_for_test();
    let list_check = list_of.clone();
    let dir_check = dir.clone();
    let watcher = tokio::spawn(async move {
        let mut saw_done = false;
        let mut count = 0usize;
        while let Some(ev) = rx.recv().await {
            if ev["type"] == "WORKTREE_LEFTOVERS_UPDATED" {
                assert_eq!(ev, json!({ "type": "WORKTREE_LEFTOVERS_UPDATED" }));
                count += 1;
                let snap = list_check.read();
                let entries = match &snap {
                    Listed::Done { entries, .. } => {
                        saw_done = true;
                        entries
                    }
                    Listed::NotYet { entries } | Listed::NotUpdated { entries, .. } => entries,
                };
                assert!(
                    entries.iter().any(|one| path_key(&one.path) == path_key(&dir_check)),
                    "signal arrived before entry was persisted: {snap:?}"
                );
            }
        }
        (count, saw_done)
    });
    list_on_start(&state, at.trees.clone(), tokio::spawn(async { Ok(vec![]) })).await.unwrap();
    state.db.close();
    drop(state);
    let (count, saw_done) = watcher.await.unwrap();
    assert!(count >= 1 && saw_done, "expected WORKTREE_LEFTOVERS_UPDATED after Done, got count={count} saw_done={saw_done}");

    // Failure case: elsewhere fails -> NotUpdated still broadcasts WORKTREE_LEFTOVERS_UPDATED.
    let state_fail = test_state(&at.data);
    let mut rx_fail = state_fail.hub.tap_for_test();
    let list_check_fail = list_of.clone();
    let watcher_fail = tokio::spawn(async move {
        let mut saw_not_updated = false;
        while let Some(ev) = rx_fail.recv().await {
            if ev["type"] == "WORKTREE_LEFTOVERS_UPDATED" {
                assert_eq!(ev, json!({ "type": "WORKTREE_LEFTOVERS_UPDATED" }));
                if matches!(list_check_fail.read(), Listed::NotUpdated { .. }) {
                    saw_not_updated = true;
                }
            }
        }
        saw_not_updated
    });
    list_on_start(&state_fail, at.trees.clone(), tokio::spawn(async { Err("temp unavailable".into()) })).await.unwrap();
    state_fail.db.close();
    drop(state_fail);
    assert!(watcher_fail.await.unwrap(), "expected WORKTREE_LEFTOVERS_UPDATED after failed start scan (NotUpdated)");
}

/// How long a start takes with many of them: `cargo test … -- --ignored a_start_with_many --nocapture`.
#[tokio::test]
#[ignore]
async fn a_start_with_many() {
    let at = started("wu-many").await;
    for i in 0..500 {
        fs::write(at.ws.join(format!("f{i}.txt")), format!("line {i}\n").repeat(200)).unwrap();
    }
    commit(&at.ws, "many.txt").await;
    for i in 0..40 {
        let dir = at.member("gone", &format!("m{i}")).await;
        fs::write(dir.join("new.txt"), "work\n").unwrap();
    }
    for _ in 0..3 {
        let began = Instant::now();
        let lines = at.again().await;
        println!("MANY 40 folders of 500 files: {:?}, {} lines", began.elapsed(), lines.len());
    }
}
