use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};

use super::*;
use crate::local::check::Check;
use crate::local::journal::{self, Journal, JournalState};
use crate::local::notes::{Cleared, Notes};
use crate::local::registry::Consent;
use crate::local::removal::{self, Job, Outcome};
use crate::local::unmerged;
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

    /// As if the user had agreed to the deletion of the copy, and it had been stopped.
    fn begun(&self, id: &str, project: bool) {
        let one = Cleared { id: id.into(), path: "x".into(), bytes: Some(1), why: "x".into(), at: 1, project, done: false };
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
        sweep(&self.data, &self.db, now).await
    }

    async fn look(&self, name: &str) -> Check {
        let name = Name::parse(name).unwrap();
        check::look(&self.db, check::Place::of(&self.data, &name), None, &Watch::alone()).await.unwrap()
    }

    /// The user agreed to what is in the copy now.
    async fn agree(&self, name: &str, remove: fn(&Path) -> io::Result<()>) -> Outcome {
        let seen = self.look(name).await.digest().to_string();
        let name = Name::parse(name).unwrap();
        let job = Job { data_dir: &self.data, db: &self.db, name: &name, project: None, now: 1, watch: &Watch::alone(), remove };
        job.carry_out(&seen, async || Ok(())).await
    }
}

fn kinds(check: &Check) -> Vec<&str> {
    check.found.iter().map(|one| one.kind.as_str()).collect()
}

fn there(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

// N1: however long it is there, whatever the clock says, and with nothing at all in it that is not elsewhere.
#[tokio::test]
async fn a_copy_without_a_project_stays_until_the_user_deletes_it() {
    let place = Place::new("stays");
    let user = test_dir("cleanup-stays-user");
    let project = place.register(&user).await;
    let registered = place.copy(&project).await;
    fs::remove_dir(&*user).unwrap();
    let copy = place.copy(ID).await;
    for name in ["ABCDEF012345", "0123456789abc", "notes", ".deleting", "0123456789ab.deleting.bak"] {
        put(&place.local().join(name), "x.txt", "x");
    }
    put(&place.local(), "ba9876543210", "a file");
    assert_eq!(kinds(&place.look(ID).await), Vec::<&str>::new(), "nothing speaks for this one");
    let before = tree(&place.local());

    let first = util::now_ms();
    for now in [first, first + 40 * DAY, first + 41 * DAY, first + 4000 * DAY, first - 400 * DAY, first + 80 * DAY] {
        let fates = place.sweep(now).await.unwrap();
        assert_eq!(fates, BTreeMap::from([(ID.to_string(), Fate::Listed)]), "a project's copy is not even looked at");
        let mut after = tree(&place.local());
        after.retain(|(path, _)| !path.ends_with("leftovers.json"));
        assert!(after == before, "{now}: something was changed or deleted");
        let notes = place.notes();
        assert_eq!((notes.checked_at, notes.copies.len(), notes.cleared.len()), (Some(now), 1, 0));
        let note = &notes.copies[ID];
        assert_eq!((note.since, note.state, note.checked_at), (first, State::Checked, Some(first)));
        assert_eq!((note.files, note.found.len(), note.bytes.is_some_and(|bytes| bytes > 0)), (Some(1), 0, true));
    }
    assert!(copy.join("mirror/a.txt").exists() && registered.join("mirror/a.txt").exists());
    // Taken away by somebody else: not listed any more.
    fs::remove_dir_all(&copy).unwrap();
    assert_eq!(place.sweep(first).await.unwrap(), BTreeMap::new());
    assert!(place.notes().copies.is_empty());
}

#[tokio::test]
async fn no_link_leads_out_of_the_data_folder() {
    let trap = test_dir("cleanup-trap");
    put(&trap, "theirs.txt", "theirs");
    put(&trap, &format!("{ID}/mirror/theirs.txt"), "theirs");
    let before = tree(&trap);
    let elsewhere = trap.join(ID);

    // Links inside a copy, at every depth: told, removed with it, not followed.
    let place = Place::new("inside");
    let copy = place.copy(ID).await;
    dir_link(&copy.join("mirror/.git/objects/deep"), &elsewhere);
    dir_link(&copy.join("mirror/deep"), &trap);
    assert_eq!(kinds(&place.look(ID).await), ["files"]);
    assert!(matches!(place.agree(ID, delete).await, Outcome::Gone));
    assert!(!there(&copy) && !there(&place.local().join(GONE_NAME)));
    assert!(tree(&trap) == before, "a link inside the copy was followed");
    // Also when the deletion was begun before.
    let place = Place::new("inside-half");
    let half = place.copy(GONE_NAME).await;
    for at in ["deep", "mirror/deep", "mirror/.git/worktrees"] {
        dir_link(&half.join(at), &trap);
    }
    place.begun(ID, false);
    assert_eq!(place.sweep(1).await.unwrap()[GONE_NAME], Fate::Stopped);
    assert!(matches!(place.agree(GONE_NAME, delete).await, Outcome::Gone));
    assert!(!there(&half));
    assert!(tree(&trap) == before, "a link inside the half deleted copy was followed");
    // The files or the repository of the copy are somewhere else: nobody can say what is in it.
    for part in ["mirror", "mirror/.git"] {
        let place = Place::new("inside-git");
        let copy = place.copy(ID).await;
        let aside = place.data.join("aside");
        fs::rename(copy.join(part), &aside).unwrap();
        dir_link(&copy.join(part), &aside);
        assert!(kinds(&place.look(ID).await).contains(&"unknown"), "{part}");
        assert!(matches!(place.agree(ID, delete).await, Outcome::Gone));
        assert!(!there(&copy) && aside.is_dir(), "{part}");
    }

    // The copy itself, and what an earlier start left of it: listed, and not deleted for any click.
    for name in [ID, GONE_NAME] {
        for begun in [false, true] {
            let place = Place::new("itself");
            fs::create_dir(place.local()).unwrap();
            let link = place.local().join(name);
            dir_link(&link, &elsewhere);
            if begun {
                place.begun(ID, false);
            }
            assert!(place.sweep(1).await.unwrap().contains_key(name));
            assert!(!matches!(place.agree(name, delete).await, Outcome::Gone), "{name}");
            assert!(there(&link), "{name}: not ours to remove");
            assert!(tree(&trap) == before, "{name}");
        }
    }

    // The folder of all copies: nobody can say what is in there.
    let place = Place::new("above");
    dir_link(&place.local(), &trap);
    place.sweep(1).await.unwrap_err();
    assert!(tree(&trap) == before);
}

#[tokio::test]
async fn nothing_is_said_of_any_copy_unless_the_registry_can_be_read_in_full() {
    let user = test_dir("cleanup-registry-user");
    let place = Place::new("damaged");
    let half = place.copy(GONE_NAME).await;
    place.begun(ID, false);
    place.register(&user).await;
    place.sql("UPDATE local_projects SET status = 'NONSENSE'").await;
    place.sweep(1).await.unwrap_err();
    place.sql("DROP TABLE local_projects").await;
    place.sweep(1).await.unwrap_err();
    assert!(half.join("mirror/a.txt").exists());

    // Somebody else writes to the database, for longer than this waits.
    let place = Place::new("busy");
    let half = place.copy(GONE_NAME).await;
    place.begun(ID, false);
    place.db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.map_err(|e| e.message).unwrap();
    let other = Connection::open(place.data.join("history.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    place.sweep(1).await.unwrap_err();
    assert!(half.join("mirror/a.txt").exists());
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    assert!(!place.notes().copies.contains_key(GONE_NAME));
    assert_eq!(place.sweep(1).await.unwrap()[GONE_NAME], Fate::Stopped, "the same copy, once the database answers");
    assert!(place.notes().copies.contains_key(GONE_NAME));

    // The registry can be read, but its index does not agree with it.
    let mut place = Place::new("index");
    let half = place.copy(GONE_NAME).await;
    place.begun(ID, false);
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
    let why = place.sweep(1).await.unwrap_err();
    assert!(why.contains("odd"), "{why}");
    assert!(half.join("mirror/a.txt").exists());
}

// A project whose row came back, or that names the copy by its place only.
#[tokio::test]
async fn a_copy_with_an_owner_is_not_left_over() {
    let place = Place::new("owner");
    let user = test_dir("cleanup-owner-user");
    let id = place.register(&user).await;
    let copy = place.copy(&id).await;
    place.sql("CREATE TABLE saved AS SELECT * FROM local_projects; DELETE FROM local_projects").await;
    assert_eq!(place.sweep(1).await.unwrap()[&id], Fate::Listed);
    assert_eq!(place.notes().copies[&id].since, 1);
    place.sql("INSERT INTO local_projects SELECT * FROM saved").await;
    assert_eq!(place.sweep(2).await.unwrap(), BTreeMap::new());
    assert!(place.notes().copies.is_empty());
    // Without an owner once more: since then.
    place.sql("DELETE FROM local_projects").await;
    place.sweep(3).await.unwrap();
    assert_eq!(place.notes().copies[&id].since, 3);
    // A row with another id that has its files in this copy.
    place.sql(format!("INSERT INTO local_projects SELECT * FROM saved; UPDATE local_projects SET id = '{ID}'")).await;
    assert_eq!(place.sweep(4).await.unwrap(), BTreeMap::new());
    assert!(copy.join("mirror/a.txt").exists());
}

// Whether it was nobody's when the user gave it up and has a project again now, or went with its project.
#[tokio::test]
async fn half_a_deletion_leaves_the_rest_of_the_copy_and_the_project() {
    for project in [false, true] {
        let place = Place::new("half-owned");
        let user = test_dir("cleanup-half-owned-user");
        let id = place.register(&user).await;
        let going = format!("{id}.deleting");
        let half = place.copy(&going).await;
        place.begun(&id, project);
        if project {
            place.sql(format!("UPDATE local_projects SET status = 'FAILED', status_detail = '{{\"code\":\"{}\"}}'", removal::FAILED)).await;
        }
        let fate = place.sweep(1).await.unwrap().remove(&going).unwrap();
        let rows = place.db.call(|conn| Ok(registry::list(conn)?.len())).await.map_err(|e| e.message).unwrap();
        assert_eq!((fate, half.join("mirror/a.txt").exists(), rows), (Fate::Stopped, true, 1), "{project}");
    }
}

/// Next to the repository, and in the database: what a copy without a project is still good for.
#[tokio::test]
async fn what_is_next_to_the_repository_is_told() {
    let journal = |state| Journal {
        version: journal::JOURNAL_VERSION,
        id: "w1".into(),
        root: "/nowhere".into(),
        root_identity: None,
        algo: "sha1".into(),
        state,
        created_at_ms: 1,
        planned_dirs: vec![],
        created_dirs: vec![],
        probes: vec![],
        ops: vec![],
        outcome: None,
    };
    type Make = Box<dyn Fn(&Path)>;
    let file = |at: &'static str| -> Make { Box::new(move |c: &Path| put(c, at, "x")) };
    let written =
        |at: &'static str| -> Make { Box::new(move |c: &Path| journal::write(&c.join(at), &journal(JournalState::Applied)).unwrap()) };
    let cases: Vec<(Make, &[&str], &str)> = vec![
        (written("journal/w1"), &["halfway"], "停在了半路"),
        (file("journal/w1/pre-1"), &["halfway"], "停在了半路"),
        (written("history/w1"), &["undo"], "1 次写回"),
        (file("history/w1/rescued/1-说明.txt"), &["undo", "kept"], "说明.txt"),
        (file("replaced/w1/说明.txt"), &["kept"], "1 个文件，是你自己的版本：说明.txt"),
        (file("mirror.partial-12345678/a.txt"), &["partial"], "没做完的导入"),
        (file("mine/说明.txt"), &["foreign"], "mine"),
        (file("说明.txt"), &["foreign"], "说明.txt"),
        (Box::new(|c: &Path| fs::create_dir(c.join("journal")).unwrap()), &[], ""),
    ];
    for (make, expected, word) in cases {
        let place = Place::new("beside");
        let copy = place.copy(ID).await;
        make(&copy);
        let check = place.look(ID).await;
        assert_eq!(kinds(&check), expected);
        assert!(expected.is_empty() || check.found.last().unwrap().text.contains(word), "{check:?}");
    }
}

#[tokio::test]
async fn a_run_a_recovery_or_an_approval_that_names_a_copy_is_told() {
    let run = |more: Value| {
        let mut run = json!({ "id": "run_1", "settled": true, "candidatePath": format!("/data/local/{ID}/mirror") });
        run.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        run.to_string()
    };
    let key = "orchestration_run:run_1";
    let place = Place::new("needed");
    place.copy(ID).await;
    for (key, value) in [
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
    ] {
        place.setting(key, value.clone()).await;
        let check = place.look(ID).await;
        assert_eq!(kinds(&check), ["wanted"], "{value}");
        assert!(check.found[0].detail.as_deref().unwrap().contains(key), "{value}");
        place.sql("DELETE FROM app_settings").await;
    }
    for (key, value) in [
        (key, run(json!({ "phase": "PUBLISHED", "writeBack": { "state": "written" } }))),
        (key, run(json!({ "phase": "REVIEWED", "cancelled": true }))),
        ("code_index_head:/data", json!(format!("/data/local/{ID}/mirror")).to_string()),
    ] {
        place.setting(key, value.clone()).await;
        assert_eq!(kinds(&place.look(ID).await), Vec::<&str>::new(), "{value}");
        place.sql("DELETE FROM app_settings").await;
    }
    for (status, told) in [("PENDING", true), ("REVISION_REQUESTED", true), ("", true), ("APPROVED", false), ("CANCELLED", false)] {
        let card = json!({ "status": status, "workspace": format!("/data/local/{ID}/mirror") });
        place
            .sql(format!(
                "PRAGMA foreign_keys = OFF;
                 DELETE FROM messages;
                 INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                 VALUES ('m1', 's1', 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', '{card}', 1)"
            ))
            .await;
        assert_eq!(!kinds(&place.look(ID).await).is_empty(), told, "{status:?}");
    }
}

#[tokio::test]
async fn a_copy_somebody_works_on_is_listed_and_not_looked_into() {
    let place = Place::new("locked");
    place.copy(ID).await;
    let held = lock::project(&place.data, ID).unwrap().unwrap();
    assert_eq!(place.sweep(1).await.unwrap()[ID], Fate::Held("有程序正在用它".into()));
    let note = place.notes().copies[ID].clone();
    assert_eq!((note.since, note.state, note.why.as_deref()), (1, State::Unchecked, Some("有程序正在用它")));
    drop(held);
    let run = lock::run(&place.data, ID, "run_1").unwrap().unwrap();
    assert_eq!(place.sweep(2).await.unwrap()[ID], Fate::Held("有一轮任务正在用它".into()));
    drop(run);
    assert_eq!(place.sweep(3).await.unwrap()[ID], Fate::Listed);
    let note = place.notes().copies[ID].clone();
    assert_eq!((note.since, note.state, note.why), (1, State::Checked, None));
}

fn one_file_only(dir: &Path) -> io::Result<()> {
    fs::remove_file(dir.join("mirror/a.txt"))?;
    Err(io::ErrorKind::PermissionDenied.into())
}

fn only_says_so(_dir: &Path) -> io::Result<()> {
    Ok(())
}

// The yes was for that one time: no start goes on with it, and the rest is asked about like any other copy.
#[tokio::test]
async fn a_deletion_that_stops_half_way_is_told_and_waits_for_another_yes() {
    let place = Place::new("half");
    let copy = place.copy(ID).await;
    only_here(&copy, "a branch").await;
    let going = place.local().join(GONE_NAME);
    assert!(matches!(place.agree(ID, one_file_only).await, Outcome::Half(why) if !why.is_empty()));
    // Half a copy never has the name of a project.
    assert!(!copy.exists());
    assert!(going.join("report.json").exists() && !going.join("mirror/a.txt").exists());
    let rest = tree(&going);
    for start in 1..4 {
        assert_eq!(place.sweep(start).await.unwrap()[GONE_NAME], Fate::Stopped);
        assert!(tree(&going) == rest, "start {start}");
        let notes = place.notes();
        let note = &notes.copies[GONE_NAME];
        assert!(note.state == State::Half && note.why.is_some() && note.since == 1);
        assert!(!notes.cleared[0].done && notes.moved.is_empty());
    }
    let check = place.look(GONE_NAME).await;
    assert!(check.is_rest && check.about()[0].contains("没删完就停下了"), "{check:?}");
    // "Done" is not believed while the folder is there.
    assert!(matches!(place.agree(GONE_NAME, only_says_so).await, Outcome::Half(_)));
    assert!(tree(&going) == rest);
    assert!(matches!(place.agree(GONE_NAME, delete).await, Outcome::Gone));
    assert!(!going.exists());
    assert_eq!(place.sweep(3).await.unwrap(), BTreeMap::new());
    let notes = place.notes();
    assert!(
        notes.copies.is_empty() && notes.cleared.len() == 1 && notes.cleared[0].done && notes.cleared[0].why.contains("你在设置里删除的")
    );
}

// Renamed for the last look, and stopped there: not one file is gone. Its name is not given back unasked either.
#[tokio::test]
async fn a_copy_that_was_only_renamed_is_left_as_it_is() {
    let place = Place::new("renamed");
    let copy = place.copy(ID).await;
    place.sweep(1).await.unwrap();
    let going = place.local().join(GONE_NAME);
    fs::rename(&copy, &going).unwrap();
    notes::change(&place.data, |notes| notes.moved.insert(ID.into())).unwrap();
    let before = tree(&going);
    for start in 2..4 {
        assert_eq!(place.sweep(start).await.unwrap(), BTreeMap::from([(GONE_NAME.to_string(), Fate::Renamed)]));
        assert!(tree(&going) == before && !there(&copy), "start {start}");
        let notes = place.notes();
        assert!(notes.moved.contains(ID) && notes.cleared.is_empty());
        // What was found in it is not forgotten.
        assert_eq!((notes.copies[ID].since, notes.copies[ID].state), (1, State::Checked));
    }
    // By the user's click it is; and not over another copy.
    let name = Name::parse(ID).unwrap();
    removal::take_back(&place.data, &name).unwrap();
    assert!(there(&copy) && !there(&going) && place.notes().moved.is_empty());
    fs::rename(&copy, &going).unwrap();
    notes::change(&place.data, |notes| notes.moved.insert(ID.into())).unwrap();
    let other = place.copy(ID).await;
    let whole = tree(&other);
    removal::take_back(&place.data, &name).unwrap();
    let fates = place.sweep(4).await.unwrap();
    assert_eq!((&fates[ID], &fates[GONE_NAME]), (&Fate::Listed, &Fate::Listed));
    assert!(tree(&other) == whole && tree(&going) == before);
}

// Windows refuses to rename a folder with an open file in it; the copy stays whole.
#[cfg(windows)]
#[tokio::test]
async fn a_copy_with_an_open_file_stays_whole() {
    let place = Place::new("open");
    let copy = place.copy(ID).await;
    let before = tree(&copy);
    let open = fs::File::open(copy.join("mirror/a.txt")).unwrap();
    assert!(matches!(place.agree(ID, delete).await, Outcome::Held(_)));
    assert!(tree(&copy) == before);
    drop(open);
    assert!(place.notes().moved.is_empty());
    assert!(matches!(place.agree(ID, delete).await, Outcome::Gone));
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

const WAYS: [(&str, &str); 19] = [
    ("a branch", "branches"),
    ("a branch in packed-refs", "branches"),
    ("a tag", "refs"),
    ("the repository is on the member's branch", "branches"),
    ("a stash", "stash"),
    ("a commit only the log of main knows", "commits"),
    ("a commit nothing leads to", "looseCommits"),
    ("the head of a work tree whose folder is gone", "commits"),
    ("an edited file", "files"),
    ("a new file", "files"),
    ("a new file that is ignored", "files"),
    ("a staged file", "staged"),
    ("a branch cut off by a power failure", "unknown"),
    ("a branch whose commit is missing", "unknown"),
    ("no HEAD", "unknown"),
    ("no main", "unknown"),
    ("no index", "unknown"),
    ("no repository", "unknown"),
    ("an import that did not end", "partial"),
];

#[tokio::test]
async fn anything_only_a_copy_has_is_told() {
    for (how, kind) in WAYS {
        let place = Place::new("only-here");
        let copy = place.copy(ID).await;
        only_here(&copy, how).await;
        let before = tree(&copy);
        let check = place.look(ID).await;
        assert!(kinds(&check).contains(&kind), "{how}: {check:?}");
        assert!(check.about().iter().all(|said| !said.contains("没有查到")), "{how}");
        assert_eq!(place.sweep(1).await.unwrap()[ID], Fate::Listed, "{how}");
        assert!(tree(&copy) == before, "{how}: looking changed something");
        assert_eq!(place.notes().copies[ID].found.len(), check.found.len(), "{how}");
        assert_eq!(place.look(ID).await.digest(), check.digest(), "{how}: the same copy, another digest");
    }
    // The same branch once it is in `main`, and a branch that never went further: nothing is lost with them.
    let place = Place::new("delivered");
    let mirror = place.copy(ID).await.join("mirror");
    only_here(&place.local().join(ID), "a branch").await;
    let tip = g(&mirror, &["rev-parse", "agentoffice/run-x"]).await;
    g(&mirror, &["merge", "--quiet", "--ff-only", tip.trim()]).await;
    g(&mirror, &["branch", "agentoffice/t-y"]).await;
    let check = place.look(ID).await;
    assert_eq!(kinds(&check), Vec::<&str>::new(), "{check:?}");
    assert!(check.about()[0].starts_with("没有查到"));
    // A commit somebody else made on `main` itself.
    put(&mirror, "a.txt", "谁写的");
    g(&mirror, &["commit", "--quiet", "-am", "同步本地文件夹 by hand"]).await;
    let check = place.look(ID).await;
    assert_eq!(kinds(&check), ["othersCommits"], "{check:?}");
    assert!(check.found[0].text.contains("by hand"));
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

// A real import, a sync, a write-back and an undo leave nothing that looks like somebody's work.
#[tokio::test(flavor = "multi_thread")]
async fn what_this_program_does_itself_is_not_taken_for_a_result() {
    use crate::orchestrator::local_publish_tests::three;
    let f = Fixture::new("cleanup-own-work").await;
    let project = f.state.db.call(|conn| Ok(registry::list(conn)?.remove(0))).await.map_err(|e| e.message).unwrap();
    let name = Name::of(&project.id).unwrap();
    let look = async || {
        let place = check::Place::of(&f.state.data_dir, &name);
        let check = check::look(&f.state.db, place, Some(&project), &Watch::alone()).await.unwrap();
        kinds(&check).into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(look().await, Vec::<String>::new(), "an import");
    f.delivered(three).await;
    assert!(look().await.contains(&"undecided".to_string()));
    f.click("publish").await.unwrap();
    assert_eq!(look().await, ["undo"], "a write-back");
    f.undo().await.unwrap();
    assert_eq!(look().await, ["undo"], "an undo");
    f.finished().await;
}

// The case the first version was sent back for: a member's commit that was never written back, and a new, empty database.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_was_never_written_back_is_told_after_the_database_is_lost() {
    use crate::orchestrator::git_run::RunIntegration;
    let f = Fixture::new("cleanup-lost-db").await;
    let run = RunIntegration::open(&f.mirror, "run_x").await.unwrap();
    let at = run.execution_path.clone();
    fs::write(at.join("说明.txt"), "成员写的，还没写回\n").unwrap();
    g(&at, &["commit", "--quiet", "-am", "member"]).await;
    // As a run that did not pass is wrapped up: its folder goes, its branch stays.
    g(&f.mirror, &["worktree", "remove", "--force", &at.to_string_lossy()]).await;
    let copy = f.mirror.parent().unwrap().to_path_buf();
    let id = copy.file_name().unwrap().to_string_lossy().into_owned();
    let before = tree(&copy);
    let elsewhere = test_dir("cleanup-new-db");
    let db = Db::start(crate::db::open_database(&elsewhere).unwrap().conn);
    assert_eq!(sweep(&f.data, &db, 1).await.unwrap()[&id], Fate::Listed);
    let note = notes::read(&f.data).unwrap().copies[&id].clone();
    assert!(note.found.iter().any(|one| one.kind == "branches" && one.text.contains(&run.candidate_branch)), "{note:?}");
    assert!(tree(&copy) == before);
    db.close();
    f.state.db.close();
}

/// Neither of the two names says anything about the other.
#[tokio::test]
async fn half_a_copy_and_a_whole_one_are_told_apart() {
    for begun in [false, true] {
        for broken in [false, true] {
            let place = Place::new("pair");
            let (copy, half) = (place.copy(ID).await, place.copy(GONE_NAME).await);
            only_here(&copy, "a branch").await;
            if broken {
                fs::remove_file(half.join("mirror/a.txt")).unwrap();
                fs::remove_file(half.join("mirror/.git/HEAD")).unwrap();
            }
            if begun {
                place.begun(ID, false);
            }
            let (whole, other) = (tree(&copy), tree(&half));
            // The whole one cannot go while its other name is taken.
            assert!(matches!(place.agree(ID, delete).await, Outcome::Held(why) if why.said.contains(GONE_NAME)));
            assert!(tree(&copy) == whole && tree(&half) == other);
            let fates = place.sweep(1).await.unwrap();
            assert_eq!(fates[ID], Fate::Listed);
            assert_eq!(fates[GONE_NAME], if begun { Fate::Stopped } else { Fate::Listed }, "broken: {broken}");
            assert!(tree(&half) == other);
            assert!(tree(&copy) == whole);
            // By a click of its own.
            assert!(matches!(place.agree(GONE_NAME, delete).await, Outcome::Gone));
            assert!(!there(&half) && tree(&copy) == whole);
        }
    }
}

// Wherever a deletion stops, a start leaves what is left; and the user can have it deleted.
#[tokio::test]
async fn what_is_left_stays_from_every_file_a_deletion_can_stop_at() {
    let place = Place::new("every-file");
    let files: Vec<PathBuf> = {
        let copy = place.copy(ID).await;
        let all = tree(&copy).into_iter().filter(|(path, _)| path.is_file());
        let all = all.map(|(path, _)| path.strip_prefix(&copy).unwrap().to_path_buf()).collect();
        fs::remove_dir_all(&copy).unwrap();
        all
    };
    assert!(files.len() > 8);
    for backwards in [false, true] {
        for gone in 0..=files.len() {
            let half = place.copy(GONE_NAME).await;
            place.begun(ID, false);
            let mut order: Vec<&PathBuf> = files.iter().collect();
            if backwards {
                order.reverse();
            }
            order.iter().take(gone).for_each(|rel| fs::remove_file(half.join(rel)).unwrap());
            let rest = tree(&half);
            let fates = place.sweep(1).await.unwrap();
            assert_eq!(fates[GONE_NAME], Fate::Stopped, "{gone} files gone, backwards: {backwards}");
            assert!(tree(&half) == rest, "{gone} files gone, backwards: {backwards}");
            if gone % 6 == 0 || gone == files.len() {
                assert!(matches!(place.agree(GONE_NAME, delete).await, Outcome::Gone), "{gone} files gone, backwards: {backwards}");
            } else {
                fs::remove_dir_all(&half).unwrap();
            }
            assert!(!half.exists());
        }
    }
    // Stopped between the last file and the note about it: written down at the next start.
    place.begun(ID, false);
    assert!(place.notes().begun(ID).is_some());
    place.sweep(1).await.unwrap();
    assert!(place.notes().begun(ID).is_none() && place.notes().cleared.iter().all(|one| one.done));

    // Without the note nobody knows that the user agreed: it stays, for good.
    let half = place.copy(GONE_NAME).await;
    fs::remove_file(half.join("mirror/.git/HEAD")).unwrap();
    place.begun(ID, false);
    put(&place.local(), "leftovers.json", "cut o");
    assert_eq!(place.sweep(400 * DAY).await.unwrap()[GONE_NAME], Fate::Listed);
    assert!(half.join("mirror/a.txt").exists());
}

// The latest fifty; one that has not come to its end is never dropped.
#[test]
fn only_the_last_deletions_are_kept() {
    let mut notes = Notes::default();
    let one =
        |n: i64| Cleared { id: format!("{n:012}"), path: "x".into(), bytes: None, why: "x".into(), at: n, project: false, done: false };
    notes.begin(one(0));
    for n in 1..=60 {
        notes.begin(one(n));
        notes.finish(&format!("{n:012}"));
    }
    assert!(notes.begun("000000000000").is_some());
    // Another yes to the rest of it: one deletion still, and told as that of the last yes.
    notes.begin(one(0));
    notes.begin(Cleared { at: 7, why: "y".into(), ..one(0) });
    let begun: Vec<_> = notes.cleared.iter().filter(|one| !one.done).map(|one| (one.at, one.why.as_str())).collect();
    assert_eq!(begun, [(7, "y")]);
    let done: Vec<i64> = notes.cleared.iter().filter(|one| one.done).map(|one| one.at).collect();
    assert_eq!(done, (11..=60).collect::<Vec<i64>>());
}

// What cannot be written down is not begun.
#[tokio::test]
async fn without_notes_nothing_is_deleted() {
    let place = Place::new("no-notes");
    let copy = place.copy(ID).await;
    let before = tree(&copy);
    let before_notes = notes::read(&place.data).unwrap();
    let refuse = notes::write_refusal::refuse(&place.data);
    place.sweep(1).await.unwrap_err();
    assert!(matches!(place.agree(ID, delete).await, Outcome::Held(why) if why.said.contains("没法记下")));
    assert!(tree(&copy) == before);
    assert_eq!(notes::read(&place.data).unwrap(), before_notes);
    assert!(!notes::has_temp_files(&place.data));
    // Only at the second word, with the copy under its other name.
    drop(refuse);
    let name = Name::parse(ID).unwrap();
    let seen = place.look(ID).await.digest().to_string();
    let watch = Watch::alone();
    let job = Job { data_dir: &place.data, db: &place.db, name: &name, project: None, now: 1, watch: &watch, remove: delete };
    let outcome = job.carry_out(&seen, async || Err(Why::new("记不下", ""))).await;
    assert!(matches!(outcome, Outcome::Held(why) if why.said == "记不下"));
    assert!(tree(&copy) == before && place.notes().moved.is_empty() && place.notes().cleared.is_empty());
}

// When leftovers.json itself cannot even be read (e.g. replaced by a directory), nothing is deleted either.
#[tokio::test]
async fn unreadable_notes_dir_also_blocks_deletion() {
    let place = Place::new("unreadable-notes");
    let copy = place.copy(ID).await;
    let before = tree(&copy);
    fs::create_dir(place.local().join("leftovers.json")).unwrap();
    place.sweep(1).await.unwrap_err();
    assert!(matches!(place.agree(ID, delete).await, Outcome::Held(why) if why.said.contains("没法记下")));
    assert!(tree(&copy) == before);
    assert!(!notes::has_temp_files(&place.data));
}

// When Git gives no answer at all (timed out, stopped, could not start), the pre-deletion check says so and blocks
// deletion instead of treating the copy as empty or broken.
#[tokio::test]
async fn a_silent_git_blocks_deletion_and_never_calls_a_copy_empty() {
    use crate::local::mirror::MirrorError;
    use crate::process::pretend::{End, in_dir, pretend};

    let place = Place::new("git-silent");
    let copy = place.copy(ID).await;
    let before = tree(&copy);

    for (end, expected_word, expected_tail, forbidden) in [
        (End::TimedOut, "git 没有及时回应", "请稍后再试", &["没有找到", "装好", "安装", "下载"][..]),
        (End::Stopped, "程序正在退出，没有等到 git 的结果", "请稍后再试", &["没有找到", "装好", "安装", "下载"][..]),
        (End::NotFound, "电脑上没有找到 git", "请先在这台电脑上装好 git 后再试", &["请稍后再试"][..]),
        (End::NotStarted, "git 没能正常运行", "请先检查 git 能不能正常运行后再试", &["请稍后再试", "没有找到", "装好", "安装", "下载"][..]),
        (End::Killed, "git 没能正常运行", "请先检查 git 能不能正常运行后再试", &["请稍后再试", "没有找到", "装好", "安装", "下载"][..]),
        (
            End::Unreadable,
            "没能确认 git 在不在",
            "请先检查 git 能不能正常运行后再试",
            &["请稍后再试", "没有找到", "装好", "安装", "下载"][..],
        ),
    ] {
        let silence = pretend(end, in_dir(&place.local(), &[]));
        let check = place.look(ID).await;
        assert!(kinds(&check).contains(&"unknown"), "{end:?}: {check:?}");
        assert!(check.about().iter().all(|said| !said.contains("没有查到")), "{end:?}: {:?}", check.about());
        let why = check.blocked().expect("silent git must block deletion");
        assert!(
            why.said.contains("核对不了就不删") && why.said.contains(expected_word) && why.said.contains(expected_tail),
            "{end:?}: {why:?}"
        );
        for bad in forbidden {
            assert!(!why.said.contains(bad), "{end:?}: must not say {bad:?} in {:?}", why.said);
        }

        let outcome = place.agree(ID, delete).await;
        assert!(
            matches!(
                outcome,
                Outcome::Held(ref held)
                    if held.said.contains("核对不了就不删")
                        && held.said.contains(expected_word)
                        && held.said.contains(expected_tail)
            ),
            "{end:?}"
        );
        assert!(tree(&copy) == before, "{end:?}: nothing may be deleted or moved");
        assert!(silence.hits() > 0, "{end:?}");
    }

    // Also on the `aside` path: `unmerged::tree` keeps Git's silence as `MirrorError::GitSilent`, never `MirrorError::Git`.
    let silence = pretend(End::TimedOut, in_dir(&place.local(), &["ls-tree"]));
    let err = unmerged::tree(&copy.join("mirror/.git"), unmerged::BASE).await.unwrap_err().into_mirror_error();
    assert!(matches!(err, MirrorError::GitSilent { .. }), "expected GitSilent, got {err:?}");
    assert_eq!(silence.hits(), 1);
}

// Only one subcommand in `unmerged::look` goes silent while every other git command (including `ls-tree`) answers:
// deletion is still blocked. By contrast, a non-zero exit from the same subcommand leaves the user free to confirm.
#[tokio::test]
async fn a_single_silent_subcommand_blocks_deletion_while_exit_error_does_not() {
    use crate::process::pretend::{End, in_dir, pretend};

    let commands = ["rev-parse", "for-each-ref", "fsck", "diff-index"];
    let place = Place::new("git-silent-one");
    let copy = place.copy(ID).await;
    let before = tree(&copy);

    for cmd in commands {
        for (end, expected_word) in [(End::TimedOut, "git 没有及时回应"), (End::NotStarted, "git 没能正常运行")] {
            let silence = pretend(end, in_dir(&place.local(), &[cmd]));
            let check = place.look(ID).await;
            assert!(kinds(&check).contains(&"unknown"), "{cmd} {end:?}: {check:?}");
            assert!(check.about().iter().all(|said| !said.contains("没有查到")), "{cmd} {end:?}: {:?}", check.about());
            let why = check.blocked().expect("single silent git subcommand must block deletion");
            assert!(why.said.contains("核对不了就不删") && why.said.contains(expected_word), "{cmd} {end:?}: {why:?}");

            let outcome = place.agree(ID, delete).await;
            assert!(
                matches!(outcome, Outcome::Held(ref held) if held.said.contains("核对不了就不删") && held.said.contains(expected_word)),
                "{cmd} {end:?}: expected Held"
            );
            assert!(tree(&copy) == before, "{cmd} {end:?}: copy must remain untouched");
            assert!(silence.hits() > 0, "{cmd} {end:?}: rule was never hit");
        }
    }

    // Control: the same subcommand exiting non-zero is a damaged repository, not a silent git — deletion is not blocked.
    for cmd in commands {
        let place = Place::new(&format!("git-exit-{cmd}"));
        let copy = place.copy(ID).await;
        let failed = pretend(End::Exited(1), in_dir(&place.local(), &[cmd]));
        let check = place.look(ID).await;
        assert!(kinds(&check).contains(&"unknown"), "{cmd}: {check:?}");
        assert!(check.blocked().is_none(), "{cmd}: exit 1 must not block deletion: {:?}", check.blocked());
        assert!(matches!(place.agree(ID, delete).await, Outcome::Gone), "{cmd}: confirmed deletion must proceed");
        assert!(!there(&copy), "{cmd}: copy should be gone");
        assert!(failed.hits() > 0, "{cmd}: control rule was never hit");
    }
}
