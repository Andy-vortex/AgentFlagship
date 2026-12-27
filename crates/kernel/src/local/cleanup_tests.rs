use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::json;

use super::*;
use crate::local::journal::{Journal, JournalState};
use crate::local::registry::Consent;
use crate::orchestrator::local_run_tests::{Fixture, git as g};
use crate::util::{TestDir, dir_link, test_dir};

const DAY: i64 = 24 * 60 * 60 * 1000;
const ID: &str = "0123456789ab";
const GONE_NAME: &str = "0123456789ab.deleting";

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

/// The `.git` of a small copy as an import leaves it, made once by git itself.
async fn repository() -> &'static [(PathBuf, Vec<u8>)] {
    static MADE: tokio::sync::OnceCell<Vec<(PathBuf, Vec<u8>)>> = tokio::sync::OnceCell::const_new();
    MADE.get_or_init(|| async {
        let dir = test_dir("cleanup-repository");
        put(&dir, "a.txt", "a");
        g(&dir, &["init", "--quiet", "--template=", "--initial-branch=main", "."]).await;
        for (key, value) in [("user.name", "x"), ("user.email", "x@localhost.invalid"), ("core.autocrlf", "false"), ("gc.auto", "0")] {
            g(&dir, &["config", key, value]).await;
        }
        put(&dir, ".git/info/exclude", "node_modules/\n");
        g(&dir, &["add", "."]).await;
        g(&dir, &["commit", "--quiet", "-m", "导入本地文件夹"]).await;
        let files = tree(&dir.join(".git")).into_iter().filter(|(path, _)| path.is_file());
        files.map(|(path, text)| (path.strip_prefix(&*dir).unwrap().to_path_buf(), text)).collect()
    })
    .await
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

    /// A copy as an import leaves it, also under its other name.
    async fn copy(&self, name: &str) -> PathBuf {
        let dir = self.local().join(name);
        put(&dir, "mirror/a.txt", "a");
        for (rel, bytes) in repository().await {
            let path = dir.join("mirror").join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        put(&dir, "report.json", "{}");
        dir
    }

    /// As if a deletion of the copy had been begun and stopped.
    fn begun(&self, given_up: bool) {
        let one = Cleared {
            id: ID.into(),
            path: self.local().join(ID).to_string_lossy().into_owned(),
            bytes: Some(1),
            why: "x".into(),
            at: 1,
            by_user: given_up,
            given_up,
            done: false,
        };
        notes::change(&self.data, |notes| notes.begin(one)).unwrap();
    }

    fn notes(&self) -> Notes {
        notes::read(&self.data).unwrap()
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
        Fate::Kept(why) | Fate::Held(why) => why,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_copy_without_a_project_goes_after_thirty_days_and_nothing_else_does() {
    let place = Place::new("goes");
    // Its folder is gone for good: the copy of a project is never touched, whatever became of the folder.
    let user = test_dir("cleanup-goes-user");
    let project = place.register(&user).await;
    let registered = place.copy(&project).await;
    fs::remove_dir(&*user).unwrap();
    let copy = place.copy(ID).await;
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

    // Links inside a copy, at every depth: removed with it, not followed.
    let place = Place::new("inside");
    let copy = place.copy(ID).await;
    dir_link(&copy.join("mirror/.git/deep"), &trap);
    dir_link(&copy.join("mirror/.git/objects/deep"), &elsewhere);
    assert_eq!(place.fate().await, Fate::Deleted);
    assert!(!copy.exists());
    assert_eq!(tree(&trap), before, "a link inside the copy was followed");
    // Also when the deletion was begun before.
    let place = Place::new("inside-half");
    let half = place.copy(GONE_NAME).await;
    for at in ["deep", "mirror/deep", "mirror/.git/worktrees"] {
        dir_link(&half.join(at), &trap);
    }
    place.begun(false);
    assert_eq!(place.sweep(later()).await.unwrap()[GONE_NAME], Fate::Deleted);
    assert!(!half.exists());
    assert_eq!(tree(&trap), before, "a link inside the half deleted copy was followed");
    // The repository of the copy is somewhere else: not ours to ask, nor to judge.
    let place = Place::new("inside-git");
    let copy = place.copy(ID).await;
    fs::rename(copy.join("mirror/.git"), place.data.join("aside")).unwrap();
    dir_link(&copy.join("mirror/.git"), &place.data.join("aside"));
    assert!(kept(&place.fate().await).contains("没法确认"));
    assert!(copy.join("mirror/a.txt").exists());

    // The copy itself, and what an earlier start left of it.
    for name in [ID.to_string(), format!("{ID}.deleting")] {
        let place = Place::new("itself");
        fs::create_dir(place.local()).unwrap();
        let link = place.local().join(&name);
        dir_link(&link, &elsewhere);
        let now = later();
        place.seen_long_ago(now).await;
        kept(&place.sweep(now).await.unwrap()[&name]);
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
        let copy = place.copy(ID).await;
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
    let copy = place.copy(ID).await;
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
    let copy = place.copy(ID).await;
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
    let copy = place.copy(&id).await;
    place.sql("CREATE TABLE saved AS SELECT * FROM local_projects; DELETE FROM local_projects").await;
    let now = later();
    place.seen_long_ago(now).await;
    // The last look at the row, under the lock.
    place.sql("INSERT INTO local_projects SELECT * FROM saved").await;
    let name = Name::parse(&id).unwrap();
    assert_eq!(let_go(&place.data, &place.db, &name, now, By::Cleanup, delete).await, Fate::Held("它有项目".into()));
    assert_eq!(let_go(&place.data, &place.db, &name, now, By::User { given_up: true }, delete).await, Fate::Held("它有项目".into()));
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
        let copy = place.copy(ID).await;
        make(&copy);
        let before = tree(&copy);
        kept(&place.fate().await);
        assert_eq!(tree(&copy), before, "{label}");
    }
    // Only what is over, and past the time in which it can be undone.
    let place = Place::new("finished");
    let copy = place.copy(ID).await;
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
        let copy = place.copy(ID).await;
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
        place.copy(ID).await;
        place.setting(key, value.clone()).await;
        assert_eq!(place.fate().await, Fate::Deleted, "{value}");
    }

    for (status, stays) in [("PENDING", true), ("REVISION_REQUESTED", true), ("", true), ("APPROVED", false), ("CANCELLED", false)] {
        let place = Place::new("card");
        place.copy(ID).await;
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

    // A member's work tree that is still there; one that is gone, and left nothing behind, does not count.
    let work = test_dir("cleanup-work-tree");
    for stays in [true, false] {
        let place = Place::new("work-tree");
        let copy = place.copy(ID).await;
        let at = work.join(if stays { "there" } else { "gone" });
        g(&copy.join("mirror"), &["worktree", "add", "--quiet", "-b", "agentoffice/run-x", &at.to_string_lossy()]).await;
        if !stays {
            fs::remove_dir_all(&at).unwrap();
        }
        let fate = place.fate().await;
        assert_eq!(matches!(&fate, Fate::Kept(why) if why.contains("成员的工作目录")), stays, "{fate:?}");
        assert_eq!(copy.exists(), stays);
    }
}

// Hard line 4: someone is at it this very moment.
#[tokio::test]
async fn a_copy_somebody_has_locked_is_left_alone() {
    let place = Place::new("locked");
    let copy = place.copy(ID).await;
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
    let copy = place.copy(ID).await;
    let now = later();
    let at = async |now: i64| place.sweep(now).await.unwrap().remove(ID).unwrap();
    assert_eq!(at(now).await, Fate::Waits(0));
    assert_eq!(at(now + 3 * DAY).await, Fate::Waits(3 * DAY));
    // Ten years ahead, and back again: one look, ten days at most.
    assert_eq!(at(now + 3650 * DAY).await, Fate::Waits(13 * DAY));
    assert_eq!(at(now + 4 * DAY).await, Fate::Waits(13 * DAY), "back again adds nothing");
    assert_eq!(at(now + 5 * DAY).await, Fate::Waits(13 * DAY), "nor does it while the clock is behind what it said before");
    assert_eq!(at(now + 3651 * DAY).await, Fate::Waits(14 * DAY));
    // Away for one start, and back: counted anew.
    let aside = place.data.join("aside");
    fs::rename(&copy, &aside).unwrap();
    assert_eq!(place.sweep(now + 5 * DAY).await.unwrap(), BTreeMap::new());
    fs::rename(&aside, &copy).unwrap();
    assert_eq!(at(now + 6 * DAY).await, Fate::Waits(0));
    // Notes nobody can read start anew.
    for broken in ["", "{", "[]", "{\"copies\":{\"0123456789ab\":{\"waited\":\"x\",\"last\":1}},\"cleared\":[]}"] {
        put(&place.local(), "leftovers.json", broken);
        assert_eq!(at(now + 6 * DAY).await, Fate::Waits(0), "{broken}");
    }
    assert!(copy.join("mirror/a.txt").exists());

    // Counted to the end, yet something in it is new: changed within thirty days, or "in the future".
    let real = util::now_ms();
    for now in [real, real + 29 * DAY, real - 400 * DAY] {
        let old = Copy { waited: 90 * DAY, last: now, ..Copy::default() };
        notes::change(&place.data, |notes| notes.copies.insert(ID.into(), old)).unwrap();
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
    let copy = place.copy(ID).await;
    let going = place.local().join(format!("{ID}.deleting"));
    let now = later();
    place.seen_long_ago(now).await;
    let fates = sweep(&place.data, &place.db, now, one_file_only).await.unwrap();
    assert!(matches!(&fates[ID], Fate::Half(why) if !why.is_empty()), "{fates:?}");
    // Half a copy never has the name of a project.
    assert!(!copy.exists());
    assert!(going.join("report.json").exists() && !going.join("mirror/a.txt").exists());
    assert_eq!(place.notes().copies[GONE_NAME].state, State::Half);
    // "Done" is not believed while the folder is there.
    let fates = sweep(&place.data, &place.db, now, only_says_so).await.unwrap();
    assert!(matches!(fates[GONE_NAME], Fate::Half(_)), "{fates:?}");
    assert!(!place.notes().cleared[0].done);
    // The next start goes on, without another thirty days, whatever became of the database.
    place.sql("DELETE FROM app_settings").await;
    assert_eq!(place.sweep(now).await.unwrap()[GONE_NAME], Fate::Deleted);
    assert!(!going.exists());
    assert_eq!(place.sweep(now).await.unwrap(), BTreeMap::new());
}

// Hard line 5: Windows refuses to rename a folder with an open file in it; the copy stays whole.
#[cfg(windows)]
#[tokio::test]
async fn a_copy_with_an_open_file_stays_whole() {
    let place = Place::new("open");
    let copy = place.copy(ID).await;
    let before = tree(&copy);
    let open = fs::File::open(copy.join("mirror/a.txt")).unwrap();
    kept(&place.fate().await);
    assert_eq!(tree(&copy), before);
    drop(open);
    assert_eq!(place.next_fate().await, Fate::Deleted);
}

/// Something in the copy at `dir` that is nowhere else. Each takes another way to be there.
async fn only_here(dir: &Path, how: &str) {
    let mirror = dir.join("mirror");
    let git = async |args: &[&str]| g(&mirror, args).await;
    let commit = async || {
        put(&mirror, "a.txt", "成员写的，还没写回");
        git(&["commit", "--quiet", "-am", "member"]).await;
    };
    let head = mirror.join(".git/refs/heads/main");
    match how {
        "a branch" => {
            git(&["checkout", "--quiet", "-b", "agentoffice/run-x"]).await;
            commit().await;
            git(&["checkout", "--quiet", "main"]).await;
        }
        "a branch in packed-refs" => {
            git(&["checkout", "--quiet", "-b", "agentoffice/run-x"]).await;
            commit().await;
            git(&["checkout", "--quiet", "main"]).await;
            git(&["pack-refs", "--all"]).await;
        }
        "a tag" => {
            git(&["checkout", "--quiet", "--detach"]).await;
            commit().await;
            git(&["tag", "kept"]).await;
            git(&["checkout", "--quiet", "main"]).await;
        }
        "the repository is on the member's branch" => {
            git(&["checkout", "--quiet", "-b", "agentoffice/run-x"]).await;
            commit().await;
        }
        "a stash" => {
            put(&mirror, "a.txt", "changed");
            git(&["stash", "--quiet"]).await;
        }
        "a commit only the log of main knows" => {
            commit().await;
            git(&["reset", "--quiet", "--hard", "HEAD~1"]).await;
        }
        "a commit nothing leads to" => {
            git(&["checkout", "--quiet", "--detach"]).await;
            commit().await;
            git(&["checkout", "--quiet", "main"]).await;
            git(&["reflog", "expire", "--expire=now", "--all"]).await;
        }
        "the head of a work tree whose folder is gone" => {
            let at = dir.with_file_name("work");
            git(&["worktree", "add", "--quiet", "--detach", &at.to_string_lossy()]).await;
            put(&at, "a.txt", "changed");
            g(&at, &["commit", "--quiet", "-am", "member"]).await;
            fs::remove_dir_all(&at).unwrap();
        }
        "an edited file" => put(&mirror, "a.txt", "b"),
        "a new file" => put(&mirror, "新的/说明.txt", "x"),
        "a new file that is ignored" => put(&mirror, "node_modules/说明.txt", "x"),
        "a staged file" => {
            put(&mirror, "b.txt", "x");
            git(&["add", "."]).await;
            fs::remove_file(mirror.join("b.txt")).unwrap();
        }
        "a branch cut off by a power failure" => put(&mirror, ".git/refs/heads/agentoffice/run-x", ""),
        "a branch whose commit is missing" => put(&mirror, ".git/refs/heads/x", &format!("{}\n", "12".repeat(20))),
        "no HEAD" => fs::remove_file(mirror.join(".git/HEAD")).unwrap(),
        "no main" => fs::remove_file(head).unwrap(),
        "no index" => fs::remove_file(mirror.join(".git/index")).unwrap(),
        "no repository" => fs::remove_dir_all(mirror.join(".git")).unwrap(),
        "an import that did not end" => fs::rename(&mirror, dir.join("mirror.partial-12345678")).unwrap(),
        other => panic!("{other}"),
    }
}

const WAYS: [&str; 19] = [
    "a branch",
    "a branch in packed-refs",
    "a tag",
    "the repository is on the member's branch",
    "a stash",
    "a commit only the log of main knows",
    "a commit nothing leads to",
    "the head of a work tree whose folder is gone",
    "an edited file",
    "a new file",
    "a new file that is ignored",
    "a staged file",
    "a branch cut off by a power failure",
    "a branch whose commit is missing",
    "no HEAD",
    "no main",
    "no index",
    "no repository",
    "an import that did not end",
];

// The disk decides, not the database: it knows of nothing here, and the copy has waited for long enough.
#[tokio::test]
async fn a_copy_with_anything_only_it_has_stays_for_good() {
    for how in WAYS {
        let place = Place::new("only-here");
        let copy = place.copy(ID).await;
        only_here(&copy, how).await;
        let before = tree(&copy);
        let why = place.fate().await;
        assert!(matches!(&why, Fate::Kept(why) if !why.is_empty()), "{how}: {why:?}");
        assert!(matches!(place.sweep(later() + 400 * DAY).await.unwrap()[ID], Fate::Kept(_)), "{how}");
        assert_eq!(tree(&copy), before, "{how}: looking changed something");
        let note = place.notes().copies[ID].clone();
        assert_eq!((note.state, &note.why), (State::Kept, &kept(&why).to_string()), "{how}");
        assert!(note.bytes.is_some_and(|bytes| bytes > 0), "{how}");
        assert!(place.notes().cleared.is_empty(), "{how}");
    }
    // The same branch once it is in `main`, and a branch that never went further: nothing is lost with them.
    let place = Place::new("delivered");
    let copy = place.copy(ID).await;
    only_here(&copy, "a branch").await;
    g(&copy.join("mirror"), &["merge", "--quiet", "--ff-only", "agentoffice/run-x"]).await;
    g(&copy.join("mirror"), &["branch", "agentoffice/t-y"]).await;
    assert_eq!(place.fate().await, Fate::Deleted);
    let cleared = &place.notes().cleared;
    assert_eq!((cleared.len(), cleared[0].done, cleared[0].by_user), (1, true, false));
    assert_eq!(cleared[0].path, copy.to_string_lossy());
    assert!(cleared[0].bytes.is_some_and(|bytes| bytes > 0) && cleared[0].why.contains("30 天"));
    assert!(place.notes().copies.is_empty());
}

// Git ends well here and only warns that it left a branch out: that is no answer.
#[tokio::test]
async fn a_warning_of_git_is_no_answer() {
    let place = Place::new("warning");
    let mirror = place.copy(ID).await.join("mirror");
    let ask = async || unmerged::git(&mirror, &["for-each-ref", "--format=%(refname)"]).await;
    assert_eq!(ask().await.unwrap().trim(), "refs/heads/main");
    put(&mirror, ".git/refs/heads/agentoffice/run-x", "");
    let why = ask().await.unwrap_err();
    assert!(why.contains("for-each-ref") && why.contains("agentoffice/run-x"), "{why}");
}

// The case this was sent back for: a real import, a member's commit that was never written back, and a new, empty database.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_was_never_written_back_outlives_the_database() {
    use crate::orchestrator::git_run::RunIntegration;
    for delivered in [false, true] {
        let f = Fixture::new("cleanup-lost-db").await;
        let run = RunIntegration::open(&f.mirror, "run_x").await.unwrap();
        let at = run.execution_path.clone();
        fs::write(at.join("说明.txt"), "成员写的，还没写回\n").unwrap();
        g(&at, &["commit", "--quiet", "-am", "member"]).await;
        // As a run that did not pass is wrapped up: its folder goes, its branch stays.
        g(&f.mirror, &["worktree", "remove", "--force", &at.to_string_lossy()]).await;
        if delivered {
            g(&f.mirror, &["merge", "--quiet", "--ff-only", &run.candidate_branch]).await;
        }
        let copy = f.mirror.parent().unwrap().to_path_buf();
        let id = copy.file_name().unwrap().to_string_lossy().into_owned();
        let before = tree(&copy);

        let elsewhere = test_dir("cleanup-new-db");
        let db = Db::start(crate::db::open_database(&elsewhere).unwrap().conn);
        let now = later();
        for day in [30, 20, 10] {
            assert!(matches!(sweep(&f.data, &db, now - day * DAY, delete).await.unwrap()[&id], Fate::Waits(_)));
        }
        let fate = sweep(&f.data, &db, now, delete).await.unwrap().remove(&id).unwrap();
        if delivered {
            assert_eq!(fate, Fate::Deleted, "with everything in the user's folder it goes");
            assert!(!copy.exists());
        } else {
            assert!(matches!(&fate, Fate::Kept(why) if why.contains(&run.candidate_branch)), "{fate:?}");
            assert_eq!(tree(&copy), before);
        }
        db.close();
        f.state.db.close();
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Is {
    Absent,
    /// Whole, with nothing in it that is not elsewhere.
    Whole,
    /// Whole, with a commit that is nowhere else.
    Needed,
    /// Files are missing in it, and git cannot tell anything.
    Broken,
    Link,
}

/// Every way `<id>` and `<id>.deleting` can stand next to each other. Neither says anything about the other.
#[tokio::test]
async fn half_a_copy_and_a_whole_one_are_told_apart() {
    use Is::*;
    // (what it is, whether it goes when its time is over)
    let copies = [(Absent, false), (Whole, true), (Needed, false), (Broken, false), (Link, false)];
    // (what it is, whether it was written down that it is being deleted, whether it goes)
    let halves = [
        (Absent, false, false),
        (Whole, false, true),
        (Needed, false, false),
        (Broken, false, false),
        (Link, false, false),
        (Whole, true, true),
        (Needed, true, false),
        (Broken, true, true),
        (Link, true, false),
    ];
    let trap = test_dir("cleanup-pair-trap");
    put(&trap, "theirs.txt", "theirs");
    let theirs = tree(&trap);
    for (copy_is, copy_goes) in copies {
        for (half_is, begun, half_goes) in halves {
            let label = format!("{copy_is:?} next to {half_is:?}, begun: {begun}");
            let place = Place::new("pair");
            fs::create_dir_all(place.local()).unwrap();
            for (name, is) in [(ID, copy_is), (GONE_NAME, half_is)] {
                let dir = place.local().join(name);
                match is {
                    Absent => {}
                    Link => dir_link(&dir, &trap),
                    _ => drop(place.copy(name).await),
                }
                match is {
                    Needed => only_here(&dir, "a branch").await,
                    Broken => {
                        fs::remove_file(dir.join("mirror/a.txt")).unwrap();
                        fs::remove_file(dir.join("mirror/.git/HEAD")).unwrap();
                    }
                    _ => {}
                }
            }
            if begun {
                place.begun(false);
            }
            let there = |name: &str| fs::symlink_metadata(place.local().join(name)).is_ok();
            let whole = |name: &str, is: Is| if matches!(is, Absent | Link) { vec![] } else { tree(&place.local().join(name)) };
            let (copy, half) = (whole(ID, copy_is), whole(GONE_NAME, half_is));

            // The first look ever: only a deletion that was begun goes on. A copy waits, whatever is next to it.
            let now = later();
            let first = place.sweep(now - 30 * DAY).await.unwrap();
            assert_eq!(there(GONE_NAME), half_is != Absent && !(begun && half_goes), "first look, {label}: {first:?}");
            assert_eq!(first.get(ID), (copy_is != Absent).then_some(&Fate::Waits(0)), "{label}");
            assert_eq!(whole(ID, copy_is), copy, "first look, {label}");
            if half_is != Absent && !begun {
                assert_eq!(first[GONE_NAME], Fate::Waits(0), "{label}");
            }

            // Its time is over. A copy that could go has to wait while its other name is taken.
            for day in [20, 10] {
                place.sweep(now - day * DAY).await.unwrap();
            }
            let last = place.sweep(now).await.unwrap();
            let half_stays = half_is != Absent && !half_goes;
            assert_eq!(there(GONE_NAME), half_stays, "{label}: {last:?}");
            assert_eq!(there(ID), copy_is != Absent && (!copy_goes || half_stays), "{label}: {last:?}");
            if there(ID) {
                assert_eq!(whole(ID, copy_is), copy, "{label}");
                assert!(matches!(last[ID], Fate::Kept(_) | Fate::Held(_)), "{label}: {last:?}");
            }
            if there(GONE_NAME) {
                assert_eq!(whole(GONE_NAME, half_is), half, "{label}");
                assert!(!kept(&last[GONE_NAME]).is_empty(), "{label}");
            }
            assert_eq!(tree(&trap), theirs, "{label}");
        }
    }
}

// Wherever a deletion stops, the next start finishes it; and never takes what is left for a result.
#[tokio::test]
async fn a_deletion_goes_on_from_every_file_it_can_stop_at() {
    let place = Place::new("every-file");
    // A branch that is in `main`, so that half a set of refs is among what can be left.
    let branch = |copy: &Path| {
        let refs = copy.join("mirror/.git/refs/heads");
        put(&refs, "agentoffice/run-x", &fs::read_to_string(refs.join("main")).unwrap());
    };
    let files: Vec<PathBuf> = {
        let copy = place.copy(ID).await;
        branch(&copy);
        let all = tree(&copy).into_iter().filter(|(path, _)| path.is_file());
        let all = all.map(|(path, _)| path.strip_prefix(&copy).unwrap().to_path_buf()).collect();
        fs::remove_dir_all(&copy).unwrap();
        all
    };
    assert!(files.len() > 8);
    for backwards in [false, true] {
        for gone in 0..=files.len() {
            let half = place.copy(GONE_NAME).await;
            branch(&half);
            place.begun(false);
            let mut order: Vec<&PathBuf> = files.iter().collect();
            if backwards {
                order.reverse();
            }
            order.iter().take(gone).for_each(|rel| fs::remove_file(half.join(rel)).unwrap());
            let fates = place.sweep(later()).await.unwrap();
            assert_eq!(fates[GONE_NAME], Fate::Deleted, "{gone} files gone, backwards: {backwards}");
            assert!(!half.exists());
        }
    }
    // Stopped between the last file and the note about it: written down at the next start.
    place.begun(false);
    assert!(place.notes().begun(ID).is_some());
    place.sweep(later()).await.unwrap();
    assert!(place.notes().begun(ID).is_none() && place.notes().cleared.iter().all(|one| one.done));
    assert!(place.notes().cleared.len() <= 50);

    // Without the note nobody knows that it was looked through: what git cannot read stays, for good.
    let half = place.copy(GONE_NAME).await;
    fs::remove_file(half.join("mirror/.git/HEAD")).unwrap();
    place.begun(false);
    put(&place.local(), "leftovers.json", "cut o");
    let now = later();
    place.seen_long_ago(now).await;
    assert!(kept(&place.sweep(now).await.unwrap()[GONE_NAME]).contains("git"));
    assert!(half.join("mirror/a.txt").exists());
}

// What the user gave up goes on being deleted as well, whatever speaks for it.
#[tokio::test]
async fn what_the_user_gave_up_is_finished_at_the_next_start() {
    let place = Place::new("given-up");
    let copy = place.copy(ID).await;
    only_here(&copy, "a branch").await;
    let name = Name::parse(ID).unwrap();
    let ask = async |given_up, remove| let_go(&place.data, &place.db, &name, util::now_ms(), By::User { given_up }, remove).await;
    let before = tree(&copy);
    assert!(kept(&ask(false, delete).await).contains("agentoffice/run-x"));
    assert_eq!(tree(&copy), before);
    assert!(matches!(ask(true, one_file_only).await, Fate::Half(_)));
    place.setting("something_else", json!(ID).to_string()).await;
    assert_eq!(place.sweep(util::now_ms()).await.unwrap()[GONE_NAME], Fate::Deleted);
    assert!(place.notes().cleared[0].by_user);
}

// A half deleted copy whose id has a project again: told, and not touched.
#[tokio::test]
async fn half_a_copy_with_a_project_is_told_and_stays() {
    let place = Place::new("half-owned");
    let user = test_dir("cleanup-half-owned-user");
    let id = place.register(&user).await;
    let half = place.copy(&format!("{id}.deleting")).await;
    let before = tree(&half);
    let now = later();
    place.seen_long_ago(now).await;
    let fates = place.sweep(now).await.unwrap();
    assert!(matches!(&fates[&format!("{id}.deleting")], Fate::Held(why) if why.contains("有项目")), "{fates:?}");
    assert_eq!(tree(&half), before);
}

// The registry can be read, but its index does not agree with it.
#[tokio::test]
async fn a_damaged_registry_deletes_nothing_and_says_what_is_wrong() {
    let mut place = Place::new("index");
    let copy = place.copy(ID).await;
    let user = test_dir("cleanup-index-user");
    let now = later();
    place.seen_long_ago(now).await;
    place.register(&user).await;
    place
        .sql(
            "CREATE INDEX odd ON local_projects (consent_at);
             PRAGMA writable_schema = ON;
             UPDATE sqlite_schema SET sql = 'CREATE INDEX odd ON local_projects (updated_at)' WHERE name = 'odd';
             PRAGMA writable_schema = OFF;",
        )
        .await;
    place.db.close();
    place.db = Db::start(Connection::open(place.data.join("history.db")).unwrap());
    let why = place.sweep(now).await.unwrap_err();
    assert!(why.contains("odd"), "{why}");
    let name = Name::parse(ID).unwrap();
    for by in [By::Cleanup, By::User { given_up: true }] {
        assert!(matches!(let_go(&place.data, &place.db, &name, now, by, delete).await, Fate::Held(_)), "{by:?}");
    }
    assert!(copy.join("mirror/a.txt").exists());
}

// A clock that is wrong at every other start, and a database from an older backup.
#[tokio::test]
async fn neither_a_clock_that_jumps_nor_an_old_database_ends_the_wait() {
    for ahead in [-4000 * DAY, 365 * DAY] {
        let place = Place::new("jumps");
        let copy = place.copy(ID).await;
        let real = later();
        for start in 0..12 {
            let now = real + start * 60_000 + if start % 2 == 0 { ahead } else { 0 };
            let fate = place.sweep(now).await.unwrap().remove(ID).unwrap();
            assert!(matches!(fate, Fate::Waits(waited) if waited <= 10 * DAY + 12 * 60_000), "{ahead} {start}: {fate:?}");
        }
        assert!(copy.join("mirror/a.txt").exists());
    }
    let place = Place::new("old-count");
    place.copy(ID).await;
    let now = later();
    let count = json!({ (ID): { "waited": 25 * DAY, "last": now - 300 * DAY } });
    place.setting("local_copies_without_project:v1", count.to_string()).await;
    assert_eq!(place.sweep(now).await.unwrap()[ID], Fate::Waits(0), "the count is not taken from the database");
}

// What cannot be written down is not begun.
#[tokio::test]
async fn without_notes_nothing_is_deleted() {
    let place = Place::new("no-notes");
    let copy = place.copy(ID).await;
    let now = later();
    place.seen_long_ago(now).await;
    fs::create_dir(place.local().join("leftovers.json.tmp")).unwrap();
    let before = tree(&copy);
    place.sweep(now).await.unwrap_err();
    let name = Name::parse(ID).unwrap();
    let fate = let_go(&place.data, &place.db, &name, now, By::Cleanup, delete).await;
    assert!(kept(&fate).contains("一个文件都没删"), "{fate:?}");
    let strip = |root: &Path, all: Vec<(PathBuf, Vec<u8>)>| -> Vec<(PathBuf, Vec<u8>)> {
        all.into_iter().map(|(path, text)| (path.strip_prefix(root).unwrap().to_path_buf(), text)).collect()
    };
    let going = place.local().join(GONE_NAME);
    assert_eq!(strip(&going, tree(&going)), strip(&copy, before));
}
