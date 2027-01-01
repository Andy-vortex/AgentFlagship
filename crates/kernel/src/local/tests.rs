use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params};
use serde_json::json;

use super::registry::{
    Consent, LocalProject, RegistryError, Status, find, get, git_marker, list, mirror_path, normalize, record_sync, register, remove,
    root_identity, set_status,
};
use super::{ProjectKind, classify, git_workspace};
use crate::{db, util};

fn db() -> util::TestConn {
    util::test_conn("local-registry")
}

fn folder(label: &str) -> util::TestDir {
    util::test_dir(label)
}

fn git_init(dir: &Path) {
    let status = std::process::Command::new("git").args(["init", "-q"]).current_dir(dir).status().unwrap();
    assert!(status.success(), "git init failed in {}", dir.display());
}

fn consent() -> Consent<'static> {
    Consent { at: 1, text_hash: "h" }
}

const LOCAL_OBJECTS: &[(&str, &str)] =
    &[("index", "sqlite_autoindex_local_projects_1"), ("index", "sqlite_autoindex_local_projects_2"), ("table", "local_projects")];

fn full_schema(conn: &Connection) -> Vec<(String, String, String)> {
    let mut stmt = conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_master ORDER BY type, name").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
}

fn migrated_to(k: usize) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    db::run_migrations(&conn, &db::MIGRATIONS[..k]).unwrap();
    conn
}

// L1: T1 - version 8 adds only the local_projects objects and leaves version 7 untouched.
#[test]
fn version_8_adds_exactly_the_local_projects_objects_and_leaves_version_7_untouched() {
    let before = full_schema(&migrated_to(7));
    let conn = Connection::open_in_memory().unwrap();
    // this test is about step 8 only
    db::run_migrations(&conn, &db::MIGRATIONS[..8]).unwrap();
    let after = full_schema(&conn);
    for object in &before {
        assert!(after.contains(object), "a version 7 object changed or vanished: {object:?}");
    }
    let added: Vec<(&str, &str)> = after.iter().filter(|o| !before.contains(o)).map(|(t, n, _)| (t.as_str(), n.as_str())).collect();
    assert_eq!(added, LOCAL_OBJECTS);
}

// L1: T2 - running the version 8 migration step a second time changes neither schema nor rows.
#[test]
fn the_local_projects_step_is_reentrant() {
    let conn = Connection::open_in_memory().unwrap();
    db::run_migrations(&conn, db::MIGRATIONS).unwrap();
    conn.execute(
        "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
         VALUES ('0123456789ab', '/tmp/proj', '/tmp/mirror', 10, 'hash1', 'READY', 10, 10)",
        [],
    )
    .unwrap();
    let schema_before = full_schema(&conn);
    let rows_before: Vec<(String, String, String)> = conn
        .prepare("SELECT id, root_path, status FROM local_projects ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();

    db::v8(&conn).unwrap();

    assert_eq!(full_schema(&conn), schema_before);
    let rows_after: Vec<(String, String, String)> = conn
        .prepare("SELECT id, root_path, status FROM local_projects ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows_after, rows_before);
}

// L1: T3 - a failing version 8 migration rolls back cleanly and leaves version 7.
#[test]
fn a_failing_local_step_leaves_version_7() {
    fn local_then_broken(conn: &Connection) -> rusqlite::Result<()> {
        db::v8(conn)?;
        conn.execute_batch("THIS IS NOT SQL;")
    }
    let conn = migrated_to(7);
    let before = full_schema(&conn);
    let steps = [db::Migration { version: 8, name: "local_folder_projects", up: local_then_broken }];
    let error = db::run_migrations(&conn, &steps).unwrap_err();
    assert!(matches!(error, db::MigrationError::Sql { version: 8, .. }), "{error}");
    assert_eq!(db::user_version(&conn).unwrap(), 7);
    assert_eq!(full_schema(&conn), before, "no local_projects table or index is left");
    let recorded: i64 = conn.query_row("SELECT count(*) FROM schema_migrations WHERE version = 8", [], |r| r.get(0)).unwrap();
    assert_eq!(recorded, 0);
    // this test is about step 8 only
    assert_eq!(db::run_migrations(&conn, &db::MIGRATIONS[..8]).unwrap(), [8], "the real step still applies afterwards");
}

// L1: T4 - opening a version 7 database takes one backup and upgrades to version 8 keeping existing data.
#[test]
fn a_version_7_database_is_backed_up_once_and_upgraded_keeping_its_data() {
    let dir = util::test_dir("local-v7-backup");
    let path = dir.join("history.db");
    {
        let conn = Connection::open(&path).unwrap();
        db::run_migrations(&conn, &db::MIGRATIONS[..7]).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) \
             VALUES ('s7', '七', '/w', 'claude', 1, 1)",
            [],
        )
        .unwrap();
    }

    let opened = db::open_database(&dir).unwrap();
    assert_eq!(opened.previous_version, Some(7));
    assert_eq!(opened.applied, (8..=db::LATEST_SCHEMA_VERSION).collect::<Vec<_>>());
    let expected_backup = db::backup_path(&path, 7);
    assert_eq!(opened.backup.as_deref(), Some(expected_backup.as_path()));
    let title: String = opened.conn.query_row("SELECT title FROM sessions WHERE id = 's7'", [], |r| r.get(0)).unwrap();
    assert_eq!(title, "七");
    let local_count: i64 = opened.conn.query_row("SELECT count(*) FROM local_projects", [], |r| r.get(0)).unwrap();
    assert_eq!(local_count, 0);
    drop(opened);

    let copy = Connection::open_with_flags(&expected_backup, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(db::user_version(&copy).unwrap(), 7);
    let has_local: i64 =
        copy.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'local_projects'", [], |r| r.get(0)).unwrap();
    assert_eq!(has_local, 0, "the version 7 backup must not contain local_projects");
    drop(copy);

    let again = db::open_database(&dir).unwrap();
    assert_eq!(again.previous_version, Some(db::LATEST_SCHEMA_VERSION));
    assert!(again.applied.is_empty());
    assert!(again.backup.is_none());
    let bak_count =
        fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|name| name.ends_with(".bak")).count();
    assert_eq!(bak_count, 1);
}

// L1: T5 - SQLite CHECK and UNIQUE constraints reject invalid rows and apply defaults to valid rows.
#[test]
fn the_table_checks_reject_bad_rows() {
    let conn = db();

    // id length 11
    assert!(
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
             VALUES ('0123456789a', '/a', '/m', 1, 'h', 'SCANNING', 1, 1)",
            [],
        )
        .is_err()
    );
    // id with uppercase G
    assert!(
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
             VALUES ('0123456789aG', '/a', '/m', 1, 'h', 'SCANNING', 1, 1)",
            [],
        )
        .is_err()
    );
    // ignore_user object instead of array
    assert!(
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, ignore_user, status, created_at, updated_at) \
             VALUES ('0123456789ab', '/a', '/m', 1, 'h', '{}', 'SCANNING', 1, 1)",
            [],
        )
        .is_err()
    );
    // ignore_user invalid JSON
    assert!(
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, ignore_user, status, created_at, updated_at) \
             VALUES ('0123456789ab', '/a', '/m', 1, 'h', 'not json', 'SCANNING', 1, 1)",
            [],
        )
        .is_err()
    );
    // limits array instead of object
    assert!(
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, limits, status, created_at, updated_at) \
             VALUES ('0123456789ab', '/a', '/m', 1, 'h', '[]', 'SCANNING', 1, 1)",
            [],
        )
        .is_err()
    );
    // empty consent_text_hash
    assert!(
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
             VALUES ('0123456789ab', '/a', '/m', 1, '', 'SCANNING', 1, 1)",
            [],
        )
        .is_err()
    );

    // valid row with defaults
    conn.execute(
        "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
         VALUES ('0123456789ab', '/a', '/m', 1, 'h', 'SCANNING', 1, 1)",
        [],
    )
    .unwrap();
    let (ignore_user, limits, status_detail): (String, String, String) = conn
        .query_row("SELECT ignore_user, limits, status_detail FROM local_projects WHERE id = '0123456789ab'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(ignore_user, "[]");
    assert_eq!(limits, "{}");
    assert_eq!(status_detail, "");

    // duplicate root_path
    assert!(
        conn.execute(
            "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
             VALUES ('0123456789ac', '/a', '/m2', 1, 'h', 'SCANNING', 1, 1)",
            [],
        )
        .is_err()
    );
}

// L1: T6 - register writes one row in SCANNING state and creates no files or folders.
#[test]
fn register_records_one_row_and_creates_nothing() {
    let conn = db();
    let dir = folder("local-t6");
    fs::write(dir.join("note.txt"), "hello").unwrap();
    let before_entries: Vec<String> = fs::read_dir(&*dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();

    let project = register(&conn, conn.dir(), &dir, consent()).unwrap();

    assert_eq!(project.id.len(), 12);
    assert!(project.id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "id={}", project.id);
    assert_eq!(project.root_path, normalize(&dir));
    assert_eq!(project.mirror_path, mirror_path(&normalize(conn.dir()), &project.id));
    assert_eq!(project.status, Status::Scanning);
    assert_eq!(project.status_detail, "");
    assert!(project.ignore_user.is_empty());
    assert_eq!(project.limits, json!({}));
    assert_eq!(project.last_sync_sha, None);
    assert_eq!(project.last_sync_at, None);
    assert!(project.created_at > 0 && project.created_at == project.updated_at);
    assert!(!conn.dir().join("local").exists(), "register must not create <data>/local");
    let after_entries: Vec<String> = fs::read_dir(&*dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(after_entries, before_entries);
}

// L1: T7 - register refuses a Git repository, its subdirectories, and a folder with a .git file.
#[test]
fn register_refuses_a_git_work_tree_and_anything_inside_it() {
    let conn = db();
    let repo = folder("local-t7-repo");
    git_init(&repo);
    let sub = repo.join("a").join("b");
    fs::create_dir_all(&sub).unwrap();

    let err_root = register(&conn, conn.dir(), &repo, consent()).unwrap_err();
    assert!(
        matches!(err_root, RegistryError::InsideGitWorkTree { ref marker } if marker == &normalize(&repo).join(".git")),
        "err_root={err_root:?}"
    );

    let err_sub = register(&conn, conn.dir(), &sub, consent()).unwrap_err();
    assert!(
        matches!(err_sub, RegistryError::InsideGitWorkTree { ref marker } if marker == &normalize(&repo).join(".git")),
        "err_sub={err_sub:?}"
    );

    let worktree = folder("local-t7-gitfile");
    fs::write(worktree.join(".git"), "gitdir: x\n").unwrap();
    let err_file = register(&conn, conn.dir(), &worktree, consent()).unwrap_err();
    assert!(
        matches!(err_file, RegistryError::InsideGitWorkTree { ref marker } if marker == &normalize(&worktree).join(".git")),
        "err_file={err_file:?}"
    );

    assert!(list(&conn).unwrap().is_empty());
}

// L1: T8 - a nested Git repository inside a folder does not make the outer folder a Git project.
#[test]
fn a_git_repository_inside_the_folder_does_not_make_it_git() {
    let conn = db();
    let outer = folder("local-t8-outer");
    let nested = outer.join("vendor").join("lib");
    let nested_x = nested.join("x");
    fs::create_dir_all(&nested_x).unwrap();
    git_init(&nested);

    assert_eq!(git_marker(&outer), None);
    assert_eq!(git_marker(&nested_x), Some(normalize(&nested).join(".git")));
    let registered = register(&conn, conn.dir(), &outer, consent()).unwrap();
    assert_eq!(registered.root_path, normalize(&outer));
}

// L1: T9 - register refuses the data directory itself, paths inside it, and ancestors containing it.
#[test]
fn register_refuses_the_data_dir_inside_and_around_it() {
    let conn = db();
    let data_dir = conn.dir();
    let inside = data_dir.join("local").join("x");
    fs::create_dir_all(&inside).unwrap();
    let parent = data_dir.parent().unwrap();

    assert!(matches!(register(&conn, data_dir, data_dir, consent()), Err(RegistryError::DataDir)));
    assert!(matches!(register(&conn, data_dir, &inside, consent()), Err(RegistryError::DataDir)));
    assert!(matches!(register(&conn, data_dir, parent, consent()), Err(RegistryError::DataDir)));
    assert!(list(&conn).unwrap().is_empty());
}

// L1: T10 - register refuses relative, missing, and file paths as well as empty consent.
#[test]
fn register_refuses_relative_missing_and_file_paths_and_empty_consent() {
    let conn = db();
    let dir = folder("local-t10");
    let missing = dir.join("missing");
    let file = dir.join("file.txt");
    fs::write(&file, "x").unwrap();

    assert!(matches!(register(&conn, conn.dir(), Path::new("relative/path"), consent()), Err(RegistryError::NotAbsolute)));
    assert!(matches!(register(&conn, conn.dir(), &missing, consent()), Err(RegistryError::NotADirectory)));
    assert!(matches!(register(&conn, conn.dir(), &file, consent()), Err(RegistryError::NotADirectory)));
    assert!(matches!(register(&conn, conn.dir(), &dir, Consent { at: 1, text_hash: "  " }), Err(RegistryError::EmptyConsent)));
    assert!(list(&conn).unwrap().is_empty());
}

fn windows_spellings(dir: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let text = dir.to_string_lossy().into_owned();
        if text.len() >= 2 && text.as_bytes()[1] == b':' {
            let mut lower_drive = text.clone();
            lower_drive.replace_range(0..1, &text[0..1].to_ascii_lowercase());
            return vec![PathBuf::from(lower_drive), PathBuf::from(text.to_ascii_uppercase())];
        }
    }
    #[cfg(not(windows))]
    let _ = dir;
    Vec::new()
}

// L1: T11 - registering the same folder under different spellings returns AlreadyRegistered and find matches all of them.
#[test]
fn the_same_folder_is_registered_once_whatever_the_spelling() {
    let conn = db();
    let dir = folder("local-t11");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();

    let first = register(&conn, conn.dir(), &dir, consent()).unwrap();
    let sep = std::path::MAIN_SEPARATOR;
    let spellings: Vec<PathBuf> =
        [PathBuf::from(format!("{}{sep}", dir.display())), PathBuf::from(format!("{}{sep}.{sep}", dir.display())), sub.join("..")]
            .into_iter()
            .chain(windows_spellings(&dir))
            .collect();

    for spelling in &spellings {
        let err = register(&conn, conn.dir(), spelling, consent()).unwrap_err();
        assert!(
            matches!(err, RegistryError::AlreadyRegistered { ref id } if id == &first.id),
            "spelling={} err={err:?}",
            spelling.display()
        );
        assert_eq!(find(&conn, spelling).unwrap().as_ref(), Some(&first), "find failed for {}", spelling.display());
    }
    assert_eq!(list(&conn).unwrap().len(), 1);
}

// L1: T12 - find, list, set_status, record_sync, and remove behave as specified without touching disk.
#[test]
fn find_list_status_sync_and_remove() {
    let conn = db();
    let unseen = folder("local-t12-unseen");
    assert_eq!(find(&conn, &unseen).unwrap(), None);

    let gone = folder("local-t12-gone");
    let gone_path = gone.to_path_buf();
    let p1 = register(&conn, conn.dir(), &gone, consent()).unwrap();
    drop(gone);
    assert!(!gone_path.exists());
    assert_eq!(find(&conn, &gone_path).unwrap(), Some(p1.clone()));

    thread::sleep(Duration::from_millis(5));
    let keep = folder("local-t12-keep");
    let sentinel = keep.join("sentinel.txt");
    fs::write(&sentinel, "stay").unwrap();
    let p2 = register(&conn, conn.dir(), &keep, consent()).unwrap();

    let all = list(&conn).unwrap();
    assert_eq!(all.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), vec![p1.id.as_str(), p2.id.as_str()]);

    thread::sleep(Duration::from_millis(5));
    assert!(set_status(&conn, &p2.id, Status::Ready, "").unwrap());
    let updated = get(&conn, &p2.id).unwrap().unwrap();
    assert_eq!(updated.status, Status::Ready);
    assert!(updated.updated_at > p2.updated_at);
    assert!(!set_status(&conn, "ffffffffffff", Status::Failed, "nope").unwrap());

    for status in Status::ALL {
        assert_eq!(Status::parse(status.as_str()), Some(status));
        assert!(set_status(&conn, &p2.id, status, "detail").unwrap());
        let row = get(&conn, &p2.id).unwrap().unwrap();
        assert_eq!(row.status, status);
        assert_eq!(row.status_detail, "detail");
    }

    let good_sha = "a".repeat(40);
    assert!(record_sync(&conn, &p2.id, &good_sha, 12345).unwrap());
    let synced = get(&conn, &p2.id).unwrap().unwrap();
    assert_eq!(synced.last_sync_sha.as_deref(), Some(good_sha.as_str()));
    assert_eq!(synced.last_sync_at, Some(12345));

    let short_sha = "a".repeat(39);
    let upper_sha = format!("A{}", "a".repeat(39));
    assert!(matches!(record_sync(&conn, &p2.id, &short_sha, 99999), Err(RegistryError::InvalidSha)));
    assert!(matches!(record_sync(&conn, &p2.id, &upper_sha, 99999), Err(RegistryError::InvalidSha)));
    let still = get(&conn, &p2.id).unwrap().unwrap();
    assert_eq!(still.last_sync_sha.as_deref(), Some(good_sha.as_str()));
    assert_eq!(still.last_sync_at, Some(12345));

    fs::create_dir_all(&p2.mirror_path).unwrap();
    assert!(remove(&conn, &p2.id).unwrap());
    assert!(!remove(&conn, &p2.id).unwrap());
    assert_eq!(get(&conn, &p2.id).unwrap(), None);
    assert!(sentinel.exists(), "remove must not touch user files");
    assert!(p2.mirror_path.exists(), "remove must not touch mirror directory");
}

// L1: T13 - an unknown status value in the database returns an error rather than guessing.
#[test]
fn an_unknown_status_in_the_table_is_an_error_not_a_guess() {
    let conn = db();
    let dir = folder("local-t13");
    let project = register(&conn, conn.dir(), &dir, consent()).unwrap();
    conn.execute("UPDATE local_projects SET status = 'SYNCING' WHERE id = ?", params![project.id]).unwrap();
    let err = get(&conn, &project.id).unwrap_err();
    assert!(matches!(err, rusqlite::Error::FromSqlConversionFailure(..)), "{err:?}");
}

// L1: T14 - root_identity returns posix:<dev>:<ino>[:<creation time>] on unix, windows:<number>-<creation time> on Windows where the disk
// keeps file numbers (None elsewhere), and None for missing paths.
#[test]
fn root_identity_by_platform() {
    let conn = db();
    let dir1 = folder("local-t14-a");
    let dir2 = folder("local-t14-b");
    let missing = dir1.join("missing");

    assert_eq!(root_identity(&missing), None);

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(&*dir1).unwrap();
        let mut expected = format!("posix:{}:{}", meta.dev(), meta.ino());
        if let Ok(made) = meta.created() {
            expected += &format!(":{}", made.duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        }
        assert_eq!(root_identity(&dir1), Some(expected));
        assert_eq!(root_identity(&dir1), root_identity(&dir1.join(".")));
        assert_ne!(root_identity(&dir1), root_identity(&dir2));
    }
    #[cfg(windows)]
    {
        // The test folder is on a drive of this computer; NTFS and ReFS have to give an identity there.
        let disk = contain::volume::volume_info(&dir1).unwrap().fs_type;
        if ["NTFS", "ReFS"].contains(&disk.as_str()) {
            let expected = format!("windows:{}", contain::volume::folder_identity(&dir1).unwrap());
            assert_eq!(root_identity(&dir1), Some(expected));
            assert_eq!(root_identity(&dir1), root_identity(&dir1.join(".")));
            assert_ne!(root_identity(&dir1), root_identity(&dir2));
        } else {
            assert_eq!(root_identity(&dir1), None, "{disk}");
        }
    }

    let project = register(&conn, conn.dir(), &dir1, consent()).unwrap();
    assert_eq!(project.root_identity, root_identity(&dir1));
}

// L1: T15 - classify distinguishes Git, LocalFolder, and Unregistered, with Git taking precedence even over a stray row.
#[test]
fn classify_git_local_and_unregistered() {
    let conn = db();
    let plain = folder("local-t15-plain");
    let repo = folder("local-t15-repo");
    git_init(&repo);
    let repo_sub = repo.join("nested");
    fs::create_dir_all(&repo_sub).unwrap();
    let local = folder("local-t15-local");
    let registered = register(&conn, conn.dir(), &local, consent()).unwrap();

    assert_eq!(classify(&conn, &plain).unwrap(), ProjectKind::Unregistered);
    assert_eq!(classify(&conn, &repo).unwrap(), ProjectKind::Git { marker: normalize(&repo).join(".git") });
    assert_eq!(classify(&conn, &repo_sub).unwrap(), ProjectKind::Git { marker: normalize(&repo).join(".git") });
    assert_eq!(classify(&conn, &local).unwrap(), ProjectKind::LocalFolder(Box::new(get(&conn, &registered.id).unwrap().unwrap())));

    // Bypass register and insert a stray row for the Git repo directly.
    let repo_norm = normalize(&repo);
    conn.execute(
        "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
         VALUES ('abcdef012345', ?, '/tmp/stray-mirror', 1, 'h', 'READY', 1, 1)",
        params![repo_norm.to_string_lossy().as_ref()],
    )
    .unwrap();
    assert_eq!(classify(&conn, &repo).unwrap(), ProjectKind::Git { marker: repo_norm.join(".git") });
}

// L1: T16 - property test: git_workspace returns every unregistered path (and Git paths) verbatim.
#[test]
fn git_workspace_returns_every_unregistered_path_exactly_as_given() {
    let conn = db();
    let a = folder("local-t16-a");
    let b = folder("local-t16-b");
    let a_child = a.join("child");
    let b_child = b.join("child");
    fs::create_dir_all(&a_child).unwrap();
    fs::create_dir_all(&b_child).unwrap();
    let _pa = register(&conn, conn.dir(), &a, consent()).unwrap();
    let _pb = register(&conn, conn.dir(), &b, consent()).unwrap();
    let a_norm = normalize(&a);
    let b_norm = normalize(&b);

    let plain = folder("local-t16-plain");
    let repo = folder("local-t16-repo");
    git_init(&repo);
    let repo_sub = repo.join("sub");
    fs::create_dir_all(&repo_sub).unwrap();
    let missing = plain.join("does-not-exist");

    let bases = [plain.to_path_buf(), repo.to_path_buf(), repo_sub, missing, a_child, b_child, PathBuf::from("rel")];
    let segments = ["项目", "文件 夹", "😀", "a.b", ".github", "x.git", "node_modules", ".", "..", "ß"];

    let mut seed: u64 = 0x517cc1b727220a95;
    let mut next = || -> usize {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize
    };

    let mut tested = 0usize;
    for _ in 0..300 {
        let mut p = bases[next() % bases.len()].clone();
        let depth = next() % 4;
        for _ in 0..depth {
            p.push(segments[next() % segments.len()]);
        }
        if next() % 2 == 1 {
            p = PathBuf::from(format!("{}{}", p.display(), std::path::MAIN_SEPARATOR));
        }
        let norm = normalize(&p);
        if norm == a_norm || norm == b_norm {
            continue;
        }
        let mapped = git_workspace(&conn, &p).unwrap();
        assert_eq!(mapped.as_os_str(), p.as_os_str(), "path was altered: {}", p.display());
        tested += 1;
    }
    assert!(tested >= 250, "expected at least 250 non-skipped paths, got {tested}");
}

// L1: T17 - git_workspace maps a registered folder to its mirror regardless of spelling or status, while leaving subfolders unchanged.
#[test]
fn git_workspace_maps_a_registered_folder_to_its_mirror_whatever_the_spelling() {
    let conn = db();
    let a = folder("local-t17-a");
    let sub = a.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let project: LocalProject = register(&conn, conn.dir(), &a, consent()).unwrap();

    let sep = std::path::MAIN_SEPARATOR;
    let spellings: Vec<PathBuf> = [
        a.to_path_buf(),
        PathBuf::from(format!("{}{sep}", a.display())),
        PathBuf::from(format!("{}{sep}.{sep}", a.display())),
        sub.join(".."),
    ]
    .into_iter()
    .chain(windows_spellings(&a))
    .collect();

    for spelling in &spellings {
        assert_eq!(git_workspace(&conn, spelling).unwrap(), project.mirror_path, "spelling={}", spelling.display());
    }

    assert!(set_status(&conn, &project.id, Status::Failed, "boom").unwrap());
    assert_eq!(git_workspace(&conn, &a).unwrap(), project.mirror_path);
    assert_eq!(git_workspace(&conn, &sub).unwrap().as_os_str(), sub.as_os_str());
}

// L1: T18 - a Git project is returned unchanged by git_workspace even if a stray row exists in local_projects.
#[test]
fn a_git_project_is_returned_unchanged_even_with_a_stray_row() {
    let conn = db();
    let repo = folder("local-t18-repo");
    git_init(&repo);

    assert_eq!(git_workspace(&conn, &repo).unwrap().as_os_str(), repo.as_os_str());

    let repo_norm = normalize(&repo);
    conn.execute(
        "INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, created_at, updated_at) \
         VALUES ('fedcba987654', ?, '/tmp/other-mirror', 1, 'h', 'READY', 1, 1)",
        params![repo_norm.to_string_lossy().as_ref()],
    )
    .unwrap();

    assert_eq!(git_workspace(&conn, &repo).unwrap().as_os_str(), repo.as_os_str());
}

// L1: T19 - a folder inside another Git repository stays a Git project until the outer .git is removed.
#[test]
fn a_folder_inside_another_git_repository_stays_a_git_project() {
    let conn = db();
    let outer = folder("local-t19-outer");
    git_init(&outer);
    let child = outer.join("docs").join("资料");
    fs::create_dir_all(&child).unwrap();
    let outer_git = normalize(&outer).join(".git");

    let err = register(&conn, conn.dir(), &child, consent()).unwrap_err();
    assert!(matches!(err, RegistryError::InsideGitWorkTree { ref marker } if marker == &outer_git), "{err:?}");
    assert!(list(&conn).unwrap().is_empty());
    assert_eq!(classify(&conn, &child).unwrap(), ProjectKind::Git { marker: outer_git.clone() });
    assert_eq!(git_workspace(&conn, &child).unwrap().as_os_str(), child.as_os_str());

    fs::rename(outer.join(".git"), outer.join(".git-off")).unwrap();
    let registered = register(&conn, conn.dir(), &child, consent()).unwrap();
    assert_eq!(classify(&conn, &child).unwrap(), ProjectKind::LocalFolder(Box::new(registered)));
}

// L1: T20 - running git init on an already registered folder switches it back to the Git path while keeping the row.
#[test]
fn git_init_after_registration_goes_back_to_the_git_path() {
    let conn = db();
    let dir = folder("local-t20");
    let registered = register(&conn, conn.dir(), &dir, consent()).unwrap();
    assert_eq!(git_workspace(&conn, &dir).unwrap(), registered.mirror_path);

    git_init(&dir);
    assert_eq!(classify(&conn, &dir).unwrap(), ProjectKind::Git { marker: normalize(&dir).join(".git") });
    assert_eq!(git_workspace(&conn, &dir).unwrap().as_os_str(), dir.as_os_str());
    assert_eq!(get(&conn, &registered.id).unwrap(), Some(registered.clone()));
    assert!(list(&conn).unwrap().iter().any(|p| p.id == registered.id));

    fs::remove_dir_all(dir.join(".git")).unwrap();
    assert_eq!(git_workspace(&conn, &dir).unwrap(), registered.mirror_path);
}

// L4b: version 11 adds two empty tables, changes nothing older and can run again.
#[test]
fn version_11_adds_exactly_the_two_turn_tables_and_keeps_every_older_row() {
    let dir = util::test_dir("local-v10-upgrade");
    let path = dir.join("history.db");
    let rows = |conn: &Connection| -> Vec<(String, Vec<String>)> {
        let tables: Vec<String> =
            full_schema(conn).into_iter().filter(|(t, n, _)| t == "table" && !n.contains("_fts")).map(|o| o.1).collect();
        let dump = |name: &String| {
            let filter = if name == "schema_migrations" { " WHERE version <= 10" } else { "" };
            let mut stmt = conn.prepare(&format!("SELECT * FROM {name}{filter}")).unwrap();
            let width = stmt.column_count();
            let read = |r: &rusqlite::Row<'_>| (0..width).map(|i| r.get::<_, rusqlite::types::Value>(i)).collect::<Result<Vec<_>, _>>();
            stmt.query_map([], read).unwrap().map(|r| format!("{:?}", r.unwrap())).collect()
        };
        tables.iter().map(|name| (name.clone(), dump(name))).collect()
    };
    let (schema, before) = {
        let conn = Connection::open(&path).unwrap();
        db::run_migrations(&conn, &db::MIGRATIONS[..10]).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, title, workspace_path, supervisor_agent_id, created_at, updated_at) VALUES ('s10', '十', '/w', 'claude', 1, 1);
             INSERT INTO local_projects (id, root_path, mirror_path, consent_at, consent_text_hash, status, last_sync_at, created_at, updated_at)
             VALUES ('0123456789ab', '/p', '/m', 10, 'h', 'READY', 7, 10, 10);",
        )
        .unwrap();
        (full_schema(&conn), rows(&conn))
    };
    let copy = util::test_dir("local-v10-opened");
    std::fs::copy(&path, copy.join("history.db")).unwrap();
    let opened = db::open_database(&copy).unwrap();
    assert_eq!((opened.previous_version, opened.applied.first()), (Some(10), Some(&11)));
    drop(opened);
    // Step 11 and no later one: what the later steps add has tests of its own.
    let conn = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    assert_eq!(db::run_migrations(&conn, &db::MIGRATIONS[..11]).unwrap(), [11]);
    db::v11(&conn).unwrap();
    let after = full_schema(&conn);
    assert!(schema.iter().all(|o| after.contains(o)), "an older object changed");
    let added: Vec<&str> = after.iter().filter(|o| !schema.contains(o) && !o.1.starts_with("sqlite_stat")).map(|o| o.1.as_str()).collect();
    let tables = ["local_size_consents", "local_sync_commits"];
    assert_eq!(added, [&["sqlite_autoindex_local_size_consents_1", "sqlite_autoindex_local_sync_commits_1"][..], &tables[..]].concat());
    let now = rows(&conn);
    for (name, content) in &before {
        assert_eq!(now.iter().find(|(n, _)| n == name).map(|(_, c)| c), Some(content), "{name}");
    }
    assert!(tables.iter().all(|t| now.iter().any(|(n, c)| n == t && c.is_empty())), "both start empty");
}
