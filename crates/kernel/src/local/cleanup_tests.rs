use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::json;

use super::*;
use crate::local::journal::{Journal, JournalState};
use crate::local::registry::Consent;
use crate::util::{TestDir, dir_link, test_dir};

const DAY: i64 = 24 * 60 * 60 * 1000;
const ID: &str = "0123456789ab";

struct Place {
    data: TestDir,
    db: Db,
}

impl Drop for Place {
    fn drop(&mut self) {
        self.db.close();
    }
}

fn put(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Every name below `dir`, links not followed, with what the files say.
fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut out, mut stack) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            out.push((entry.path(), if kind.is_file() { fs::read(entry.path()).unwrap() } else { vec![] }));
            if kind.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    out.sort();
    out
}

/// So far ahead that all that a test makes is old enough.
fn later() -> i64 {
    util::now_ms() + 40 * DAY
}

impl Place {
    fn new(label: &str) -> Place {
        let data = test_dir(&format!("cleanup-{label}"));
        let db = Db::start(crate::db::open_database(&data).unwrap().conn);
        Place { data, db }
    }

    fn local(&self) -> PathBuf {
        self.data.join("local")
    }

    /// A copy as an import leaves it.
    fn copy(&self, id: &str) -> PathBuf {
        let dir = self.local().join(id);
        put(&dir, "mirror/a.txt", "a");
        put(&dir, "mirror/.git/HEAD", "ref: refs/heads/main\n");
        put(&dir, "report.json", "{}");
        dir
    }

    async fn sql(&self, sql: impl Into<String>) {
        let sql = sql.into();
        self.db.call(move |conn| Ok(conn.execute_batch(&sql)?)).await.map_err(|e| e.message).unwrap();
    }

    async fn setting(&self, key: &str, value: impl Into<String>) {
        let (key, value) = (key.to_string(), value.into());
        self.db
            .call(move |conn| {
                Ok(conn.execute("INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, 1)", [key, value])?)
            })
            .await
            .map_err(|e| e.message)
            .unwrap();
    }

    async fn register(&self, root: &Path) -> String {
        let (data, root) = (self.data.to_path_buf(), root.to_path_buf());
        let row = self.db.call(move |conn| Ok(registry::register(conn, &data, &root, Consent { at: 1, text_hash: "h" }).unwrap()));
        row.await.map_err(|e| e.message).unwrap().id
    }

    async fn sweep(&self, now: i64) -> Result<BTreeMap<String, Fate>, String> {
        sweep(&self.data, &self.db, now, delete).await
    }

    /// As if every copy without a project had been seen for long enough by the time `now`.
    async fn seen_long_ago(&self, now: i64) {
        for day in [30, 20, 10] {
            self.sweep(now - day * DAY).await.unwrap();
        }
    }

    /// What the one copy comes to once its time is over.
    async fn fate(&self) -> Fate {
        let now = later();
        self.seen_long_ago(now).await;
        self.sweep(now).await.unwrap().remove(ID).unwrap()
    }

    /// At the start after `fate`.
    async fn next_fate(&self) -> Fate {
        self.sweep(later() + DAY).await.unwrap().remove(ID).unwrap()
    }
}

fn kept(fate: &Fate) -> &str {
    match fate {
        Fate::Kept(why) => why,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_copy_without_a_project_goes_after_thirty_days_and_nothing_else_does() {
    let place = Place::new("goes");
    // Its folder is gone for good: the copy of a project is never touched, whatever became of the folder.
    let user = test_dir("cleanup-goes-user");
    let project = place.register(&user).await;
    let registered = place.copy(&project);
    fs::remove_dir(&*user).unwrap();
    let copy = place.copy(ID);
    let others = ["ABCDEF012345", "0123456789abc", "notes", ".deleting", "0123456789ab.deleting.bak"];
    for name in others {
        put(&place.local().join(name), "x.txt", "x");
    }
    put(&place.local(), "ba9876543210", "a file");
    put(&place.data, "history-of-mine/x.txt", "x");

    let now = later();
    for (day, waited) in [(0, 0), (10, 10), (20, 20), (29, 29)] {
        let fates = place.sweep(now + day * DAY).await.unwrap();
        assert_eq!(fates.get(ID), Some(&Fate::Waits(waited * DAY)), "day {day}");
        assert!(!fates.contains_key(&project), "a project's copy is not even looked at");
        assert!(copy.join("mirror/a.txt").exists(), "day {day}");
    }
    let fates = place.sweep(now + 30 * DAY).await.unwrap();
    assert_eq!(fates.get(ID), Some(&Fate::Deleted));
    assert!(!copy.exists());
    assert!(!place.local().join(format!("{ID}.deleting")).exists());
    assert!(registered.join("mirror/a.txt").exists(), "the copy of a project whose folder is missing");
    for name in others {
        assert!(place.local().join(name).join("x.txt").exists(), "{name}");
    }
    assert!(place.local().join("ba9876543210").is_file());
    assert!(place.data.join("history-of-mine/x.txt").exists());
}

// Hard line 1.
#[tokio::test]
async fn no_link_leads_the_cleanup_out_of_the_data_folder() {
    let trap = test_dir("cleanup-trap");
    put(&trap, "theirs.txt", "theirs");
    put(&trap, &format!("{ID}/mirror/theirs.txt"), "theirs");
    let before = tree(&trap);
    let elsewhere = trap.join(ID);

    // Links inside the copy, at every depth: removed with it, not followed.
    let place = Place::new("inside");
    let copy = place.copy(ID);
    dir_link(&copy.join("mirror/deep"), &trap);
    dir_link(&copy.join("mirror/.git/objects"), &elsewhere);
    assert_eq!(place.fate().await, Fate::Deleted);
    assert!(!copy.exists());
    assert_eq!(tree(&trap), before, "a link inside the copy was followed");

    // The copy itself, and what an earlier start left of it.
    for name in [ID.to_string(), format!("{ID}.deleting")] {
        let place = Place::new("itself");
        fs::create_dir(place.local()).unwrap();
        let link = place.local().join(&name);
        dir_link(&link, &elsewhere);
        kept(&place.fate().await);
        assert!(fs::symlink_metadata(&link).is_ok(), "{name}: not ours to remove");
        assert_eq!(tree(&trap), before, "{name}");
    }

    // The folder of all copies: nobody can say what is in there.
    let place = Place::new("above");
    dir_link(&place.local(), &trap);
    place.sweep(later()).await.unwrap_err();
    assert_eq!(tree(&trap), before);

    // A link where a journal or the history should be is not looked behind, and keeps the copy.
    for part in ["journal", "history", "replaced"] {
        let place = Place::new("part");
        let copy = place.copy(ID);
        let empty = test_dir("cleanup-empty");
        dir_link(&copy.join(part), &empty);
        kept(&place.fate().await);
        assert!(copy.join("mirror/a.txt").exists(), "{part}");
    }
}

// Hard line 2.
#[tokio::test]
async fn nothing_is_deleted_unless_the_registry_says_for_certain_that_it_has_no_owner() {
    let user = test_dir("cleanup-registry-user");
    // A row that cannot be read may be the one of this copy.
    let place = Place::new("damaged");
    let copy = place.copy(ID);
    let now = later();
    place.seen_long_ago(now).await;
    place.register(&user).await;
    place.sql("UPDATE local_projects SET status = 'NONSENSE'").await;
    place.sweep(now).await.unwrap_err();
    assert!(copy.join("mirror/a.txt").exists());
    // No registry at all.
    place.sql("DROP TABLE local_projects").await;
    place.sweep(now).await.unwrap_err();
    assert!(copy.join("mirror/a.txt").exists());

    // Somebody else writes to the database, for longer than this waits.
    let place = Place::new("busy");
    let copy = place.copy(ID);
    place.seen_long_ago(now).await;
    place.db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.map_err(|e| e.message).unwrap();
    let other = Connection::open(place.data.join("history.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    place.sweep(now).await.unwrap_err();
    assert!(copy.join("mirror/a.txt").exists());
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    assert_eq!(place.sweep(now).await.unwrap().get(ID), Some(&Fate::Deleted), "the same copy, once the database answers");
}

// Hard line 2: a project whose row came (back) after the look, or that names the copy by its place only.
#[tokio::test]
async fn an_owner_that_turns_up_keeps_its_copy_and_starts_the_count_anew() {
    let place = Place::new("owner");
    let user = test_dir("cleanup-owner-user");
    let id = place.register(&user).await;
    let copy = place.copy(&id);
    place.sql("CREATE TABLE saved AS SELECT * FROM local_projects; DELETE FROM local_projects").await;
    let now = later();
    place.seen_long_ago(now).await;
    // The last look at the row, under the lock.
    place.sql("INSERT INTO local_projects SELECT * FROM saved").await;
    assert_eq!(kept(&let_go(&place.data, &place.db, &id, now, delete).await), "它有项目");
    assert!(copy.join("mirror/a.txt").exists());
    assert_eq!(place.sweep(now).await.unwrap(), BTreeMap::new());
    // Without an owner once more: thirty days from here.
    place.sql("DELETE FROM local_projects").await;
    assert_eq!(place.sweep(now + DAY).await.unwrap().get(&id), Some(&Fate::Waits(0)));
    // A row with another id that has its files in this copy.
    place.sql(format!("INSERT INTO local_projects SELECT * FROM saved; UPDATE local_projects SET id = '{ID}'")).await;
    assert_eq!(place.sweep(now + 2 * DAY).await.unwrap(), BTreeMap::new());
    assert!(copy.join("mirror/a.txt").exists());
}

fn journal(state: JournalState, created_at_ms: i64) -> Journal {
    Journal {
        version: journal::JOURNAL_VERSION,
        id: "w1".into(),
        root: "/nowhere".into(),
        algo: "sha1".into(),
        state,
        created_at_ms,
        planned_dirs: vec![],
        created_dirs: vec![],
        probes: vec![],
        ops: vec![],
        outcome: None,
    }
}

// Hard line 3.
#[tokio::test]
async fn a_copy_with_something_unfinished_or_that_can_be_undone_stays() {
    let now = util::now_ms();
    type Make = Box<dyn Fn(&Path)>;
    let write = |at: &'static str, state, made: i64| -> Make {
        Box::new(move |c: &Path| journal::write(&c.join(at), &journal(state, made)).unwrap())
    };
    let file = |at: &'static str| -> Make { Box::new(move |c: &Path| put(c, at, "not a journal")) };
    let old = now - 100 * DAY;
    let cases: Vec<(&str, Make)> = vec![
        ("prepared", write("journal/w1", JournalState::Prepared, old)),
        ("rolling back", write("journal/w1", JournalState::RollingBack, old)),
        ("over, but not filed", write("journal/w1", JournalState::Applied, old)),
        ("unreadable journal", file("journal/w1/journal.json")),
        ("a journal that was never written", file("journal/w1/pre-1")),
        ("undone half way", write("history/w1", JournalState::RollingBack, old)),
        ("can still be undone", write("history/w1", JournalState::Applied, later() - 29 * DAY)),
        ("from the future", write("history/w1", JournalState::Applied, later() + 400 * DAY)),
        ("unreadable history", file("history/w1/journal.json")),
        ("history without a journal", file("history/w1/pre-1")),
        ("the user's file, set aside", file("replaced/w1/说明.txt")),
        ("nobody knows what this is", file("mine/说明.txt")),
    ];
    for (label, make) in cases {
        let place = Place::new("unfinished");
        let copy = place.copy(ID);
        make(&copy);
        let before = tree(&place.local());
        kept(&place.fate().await);
        assert_eq!(tree(&place.local()), before, "{label}");
    }
    // Only what is over, and past the time in which it can be undone.
    let place = Place::new("finished");
    let copy = place.copy(ID);
    journal::write(&copy.join("history/w1"), &journal(JournalState::Applied, old)).unwrap();
    put(&copy, "replaced/w1/说明.txt", "x");
    fs::create_dir(copy.join("journal")).unwrap();
    assert_eq!(place.fate().await, Fate::Deleted);
}

// Hard line 4.
#[tokio::test]
async fn a_copy_that_a_run_a_recovery_or_an_approval_still_needs_stays() {
    let run = |more: Value| {
        let mut run = json!({ "id": "run_1", "settled": true, "candidatePath": format!("/data/local/{ID}/mirror") });
        run.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        run.to_string()
    };
    let key = "orchestration_run:run_1";
    let needed = [
        (key, run(json!({ "phase": "RUNNING" }))),
        (key, run(json!({ "phase": "PUBLISHING" }))),
        (key, run(json!({ "phase": "REVIEWED" }))),
        (key, run(json!({ "phase": "INTERRUPTED" }))),
        (key, run(json!({ "phase": "BLOCKED", "review": { "passed": false } }))),
        (key, run(json!({ "phase": "SOMETHING_NEW" }))),
        (key, run(json!({}))),
        (key, run(json!({ "phase": "PUBLISHED", "writeBack": { "state": "writing" } }))),
        (key, run(json!({ "phase": "ENDED", "cancelled": true, "writeBack": { "state": "unfinished" } }))),
        (key, run(json!({ "phase": "PUBLISHED", "writeBack": { "state": "written", "undo": { "state": "writing" } } }))),
        (key, format!("{{ broken /data/local/{ID}/mirror")),
        ("something_else", json!({ "path": format!("/data/local/{ID}") }).to_string()),
    ];
    for (key, value) in needed {
        let place = Place::new("needed");
        let copy = place.copy(ID);
        place.setting(key, value.clone()).await;
        assert!(kept(&place.fate().await).contains(key), "{value}");
        assert!(copy.join("mirror/a.txt").exists(), "{value}");
    }
    for (key, value) in [
        (key, run(json!({ "phase": "PUBLISHED", "writeBack": { "state": "written" } }))),
        (key, run(json!({ "phase": "REVIEWED", "cancelled": true }))),
        ("code_index_head:/data", json!(format!("/data/local/{ID}/mirror")).to_string()),
    ] {
        let place = Place::new("over");
        place.copy(ID);
        place.setting(key, value.clone()).await;
        assert_eq!(place.fate().await, Fate::Deleted, "{value}");
    }

    for (status, stays) in [("PENDING", true), ("REVISION_REQUESTED", true), ("", true), ("APPROVED", false), ("CANCELLED", false)] {
        let place = Place::new("card");
        place.copy(ID);
        let card = json!({ "status": status, "workspace": format!("/data/local/{ID}/mirror") });
        place
            .sql(format!(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m1', 's1', 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', '{card}', 1)"
            ))
            .await;
        assert_eq!(matches!(place.fate().await, Fate::Kept(_)), stays, "{status:?}");
    }

    // A member's work tree that is still there; one that is gone does not count.
    let work = test_dir("cleanup-work-tree");
    for (there, stays) in [(work.join(".git"), true), (work.join("gone/.git"), false)] {
        let place = Place::new("work-tree");
        let copy = place.copy(ID);
        put(&work, ".git", "gitdir: x");
        put(&copy, "mirror/.git/worktrees/one/gitdir", &format!("{}\n", there.display()));
        assert_eq!(matches!(place.fate().await, Fate::Kept(_)), stays, "{}", there.display());
    }
}

// Hard line 4: someone is at it this very moment.
#[tokio::test]
async fn a_copy_somebody_has_locked_is_left_alone() {
    let place = Place::new("locked");
    let copy = place.copy(ID);
    let held = lock::project(&place.data, ID).unwrap().unwrap();
    assert_eq!(kept(&place.fate().await), "有程序正在用它");
    drop(held);
    let run = lock::run(&place.data, ID, "run_1").unwrap().unwrap();
    assert_eq!(kept(&place.next_fate().await), "有一轮任务正在用它");
    assert!(copy.join("mirror/a.txt").exists());
    drop(run);
    assert_eq!(place.next_fate().await, Fate::Deleted);
}

// Hard line 4: how old a copy is, and a clock that is wrong.
#[tokio::test]
async fn a_wrong_clock_and_a_young_copy_never_end_in_a_deletion() {
    let place = Place::new("clock");
    let copy = place.copy(ID);
    let now = later();
    let at = async |now: i64| place.sweep(now).await.unwrap().remove(ID).unwrap();
    assert_eq!(at(now).await, Fate::Waits(0));
    assert_eq!(at(now + 3 * DAY).await, Fate::Waits(3 * DAY));
    // Ten years ahead, and back again: one look, ten days at most.
    assert_eq!(at(now + 3650 * DAY).await, Fate::Waits(13 * DAY));
    assert_eq!(at(now + 4 * DAY).await, Fate::Waits(13 * DAY), "back again adds nothing");
    assert_eq!(at(now + 5 * DAY).await, Fate::Waits(14 * DAY), "and counts from there");
    // Away for one start, and back: counted anew.
    let aside = place.data.join("aside");
    fs::rename(&copy, &aside).unwrap();
    assert_eq!(place.sweep(now + 5 * DAY).await.unwrap(), BTreeMap::new());
    fs::rename(&aside, &copy).unwrap();
    assert_eq!(at(now + 6 * DAY).await, Fate::Waits(0));
    // Notes nobody can read start anew.
    for broken in ["{", "[]", "{\"0123456789ab\":7}", "{\"0123456789ab\":{\"waited\":\"x\",\"last\":1}}"] {
        place.setting(LOOKS, broken).await;
        assert_eq!(at(now + 6 * DAY).await, Fate::Waits(0), "{broken}");
    }
    assert!(copy.join("mirror/a.txt").exists());

    // Counted to the end, yet something in it is new: changed within thirty days, or "in the future".
    let real = util::now_ms();
    for now in [real, real + 29 * DAY, real - 400 * DAY] {
        place.setting(LOOKS, json!({ (ID): { "waited": 90 * DAY, "last": now } }).to_string()).await;
        assert_eq!(kept(&place.sweep(now).await.unwrap()[ID]), "最近还有改动");
        assert!(copy.join("mirror/a.txt").exists());
    }
}

fn one_file_only(dir: &Path) -> io::Result<()> {
    fs::remove_file(dir.join("mirror/a.txt"))?;
    Err(io::ErrorKind::PermissionDenied.into())
}

fn only_says_so(_dir: &Path) -> io::Result<()> {
    Ok(())
}

// Hard lines 5 and 6.
#[tokio::test]
async fn a_deletion_that_stops_half_way_is_told_and_goes_on_at_the_next_start() {
    let place = Place::new("half");
    let copy = place.copy(ID);
    let going = place.local().join(format!("{ID}.deleting"));
    let now = later();
    place.seen_long_ago(now).await;
    let fates = sweep(&place.data, &place.db, now, one_file_only).await.unwrap();
    assert!(matches!(&fates[ID], Fate::Half(why) if !why.is_empty()), "{fates:?}");
    // Half a copy never has the name of a project.
    assert!(!copy.exists());
    assert!(going.join("report.json").exists() && !going.join("mirror/a.txt").exists());
    // "Done" is not believed while the folder is there.
    let fates = sweep(&place.data, &place.db, now, only_says_so).await.unwrap();
    assert!(matches!(fates[ID], Fate::Half(_)), "{fates:?}");
    // The next start goes on, without another thirty days, even when the notes are lost.
    place.sql("DELETE FROM app_settings").await;
    assert_eq!(place.sweep(now).await.unwrap()[ID], Fate::Deleted);
    assert!(!going.exists());
    assert_eq!(place.sweep(now).await.unwrap(), BTreeMap::new());
}

// Hard line 5: Windows refuses to rename a folder with an open file in it; the copy stays whole.
#[cfg(windows)]
#[tokio::test]
async fn a_copy_with_an_open_file_stays_whole() {
    let place = Place::new("open");
    let copy = place.copy(ID);
    let before = tree(&place.local());
    let open = fs::File::open(copy.join("mirror/a.txt")).unwrap();
    kept(&place.fate().await);
    assert_eq!(tree(&place.local()), before);
    drop(open);
    assert_eq!(place.next_fate().await, Fate::Deleted);
}
