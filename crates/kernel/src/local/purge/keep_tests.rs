//! `local::purge::keep` against records made here: what is listed, what is named of the user's, and that nothing that
//! cannot be read is taken for an answer.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::super::git_dir::inspect_writeback_history;
use super::super::plan::{Presence, PurgeTarget, UnclearReason};
use super::{About, Case, Content, Holds, Keep, Source, UserVersion, Wanted, look};
use crate::local::journal::{self, Direction, End, Journal, JournalOp, JournalState, Now, OpKind, OpStatus, Phase, Traits};
use crate::local::writeback::volume_ignores_case;
use crate::util::{TestDir, Unreadable, dir_link, test_dir};

const SECRET: &str = "私人/日记 1.txt";
const SECRET_BLOB: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER: &str = "公开/说明.txt";
const OTHER_BLOB: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct Fixture {
    _root: TestDir,
    user: PathBuf,
    data: PathBuf,
}

fn fixture(label: &str) -> Fixture {
    let root = test_dir(label);
    let (user, data) = (root.join("user"), root.join("data"));
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(data.join("history")).unwrap();
    Fixture { _root: root, user, data }
}

fn target(path: &str, blobs: &[&str]) -> PurgeTarget {
    PurgeTarget { path: path.into(), blob_oids: blobs.iter().map(|b| b.to_string()).collect(), shared_content: vec![] }
}

fn secret() -> Presence<PurgeTarget> {
    Presence::Present { items: vec![target(SECRET, &[SECRET_BLOB])] }
}

fn op(path: &str, kind: OpKind) -> JournalOp {
    JournalOp {
        path: path.into(),
        kind,
        old_hash: (kind != OpKind::Add).then(|| "1".repeat(40)),
        new_hash: (kind != OpKind::Delete).then(|| "2".repeat(40)),
        old_mode: None,
        new_mode: None,
        tmp: String::new(),
        old: String::new(),
        rtmp: String::new(),
        pre: None,
        post: None,
        replaced: false,
        status: OpStatus::Done,
        phase: Phase::M7,
        dir: Direction::Forward,
        rescued: vec![],
        by_rename: false,
        mark: None,
        left: vec![],
        away: Default::default(),
        end: None,
        traits: Traits::default(),
    }
}

impl Fixture {
    fn put(&self, rel: &str, content: &str) -> PathBuf {
        let path = rel.split('/').fold(self.data.clone(), |p, part| p.join(part));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn record(&self, id: &str, ops: Vec<JournalOp>) {
        let record = Journal {
            version: 1,
            id: id.into(),
            root: self.user.clone(),
            root_identity: None,
            algo: "sha1".into(),
            state: JournalState::Applied,
            created_at_ms: 1_700_000_000_000,
            planned_dirs: vec![],
            created_dirs: vec![],
            probes: vec![],
            ops,
            outcome: None,
        };
        journal::write(&self.data.join("history").join(id), &record).unwrap();
    }

    fn look(&self, targets: &Presence<PurgeTarget>) -> Keep {
        look(&self.data, &self.user, targets)
    }
}

/// The ids of the listed records, and what is unclear.
fn split(keep: &Keep) -> (Vec<&str>, Vec<&About>) {
    let (records, unclear) = match keep {
        Keep::Certain { records } => (records, None),
        Keep::Unsure { records, unclear } => {
            assert!(!unclear.is_empty() && unclear.iter().all(|u| !u.reasons.is_empty()), "unsure of nothing: {keep:?}");
            (records, Some(unclear))
        }
    };
    (records.iter().map(|r| r.record_id.as_str()).collect(), unclear.into_iter().flatten().map(|u| &u.about).collect())
}

fn versions<'a>(keep: &'a Keep, id: &str) -> &'a [UserVersion] {
    let (Keep::Certain { records } | Keep::Unsure { records, .. }) = keep;
    &records.iter().find(|r| r.record_id == id).unwrap_or_else(|| panic!("{id} is not listed: {keep:?}")).versions
}

fn version(source: Source, path: Option<&str>, stored_at: &str, bytes: u64) -> UserVersion {
    UserVersion { source, path: path.map(str::to_string), stored_at: stored_at.into(), content: Content::Readable { bytes } }
}

/// Every way a record can have something to do with a file, by the name of the record. `path` and `blob` are of it.
fn shapes(f: &Fixture, prefix: &str, path: &str, blob: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut id = |name: &str| {
        let id = format!("wb-{prefix}-{name}");
        ids.insert(id.clone());
        id
    };
    let plain = || op("别的/a.txt", OpKind::Modify);

    // Only among the files that were changed, in every kind of change, and not as the first.
    for (name, kind) in [("add", OpKind::Add), ("modify", OpKind::Modify), ("delete", OpKind::Delete), ("chmod", OpKind::Chmod)] {
        f.record(&id(name), vec![plain(), op(path, kind)]);
    }
    // A renaming is a deletion and an addition: of the old name, and of the new one.
    f.record(&id("renamed-from"), vec![op(path, OpKind::Delete), op("别的/新名.txt", OpKind::Add)]);
    f.record(&id("renamed-to"), vec![op("别的/旧名.txt", OpKind::Delete), op(path, OpKind::Add)]);
    // Only by its content, under another name: before, and after.
    f.record(&id("blob-old"), vec![plain(), JournalOp { old_hash: Some(blob.into()), ..op("别的/b.txt", OpKind::Delete) }]);
    f.record(&id("blob-new"), vec![plain(), JournalOp { new_hash: Some(blob.into()), ..op("别的/c.txt", OpKind::Add) }]);
    // Nothing was written to it: only the user's version was set aside.
    let it = id("rescued");
    let kept = JournalOp { status: OpStatus::Kept, rescued: vec!["rescued/1-x.txt".into()], ..op(path, OpKind::Modify) };
    f.record(&it, vec![plain(), kept]);
    f.put(&format!("history/{it}/rescued/1-x.txt"), "mine");
    // The user's version was replaced, and the journal says so.
    let it = id("replaced");
    f.record(&it, vec![plain(), JournalOp { replaced: true, ..op(path, OpKind::Modify) }]);
    f.put(&format!("replaced/{it}/{path}"), "mine");
    // It is in `replaced/` only: the journal does not name it at all.
    let it = id("replaced-only");
    f.record(&it, vec![plain()]);
    f.put(&format!("replaced/{it}/{path}"), "mine");
    ids
}

// Invariant 1: a record is listed if and only if it holds something to clear.
#[test]
fn a_record_is_listed_exactly_when_it_holds_something_to_clear() {
    let f = fixture("keep-iff");
    let with = shapes(&f, "with", SECRET, SECRET_BLOB);
    let without = shapes(&f, "without", OTHER, OTHER_BLOB);

    let keep = f.look(&secret());
    assert!(keep.is_certain(), "{keep:?}");
    let (listed, _) = split(&keep);
    assert_eq!(listed, with.iter().collect::<Vec<_>>());

    // The other way round, and both, and nothing.
    let other = target(OTHER, &[OTHER_BLOB]);
    assert_eq!(split(&f.look(&Presence::Present { items: vec![other.clone()] })).0, without.iter().collect::<Vec<_>>());
    let both = Presence::Present { items: vec![target(SECRET, &[SECRET_BLOB]), other] };
    assert_eq!(split(&f.look(&both)).0, with.union(&without).collect::<Vec<_>>());
    assert_eq!(f.look(&Presence::Absent), Keep::Certain { records: vec![] });
}

// The plan tells the user which undos are lost: these must be the same ones, for all that the journals say.
#[test]
fn the_records_are_those_that_the_plan_calls_lost() {
    let f = fixture("keep-plan");
    shapes(&f, "with", SECRET, SECRET_BLOB);
    shapes(&f, "without", OTHER, OTHER_BLOB);
    let (_, lost) = inspect_writeback_history(&f.data, &secret());
    let lost: Vec<&str> = lost.items().iter().map(|l| l.record_id.as_str()).collect();
    let keep = f.look(&secret());
    let (listed, _) = split(&keep);
    // The plan does not look at the names in `replaced/`.
    assert_eq!(listed.into_iter().filter(|id| *id != "wb-with-replaced-only").collect::<Vec<_>>(), lost);
}

// Invariant 2: every version of a listed record, of whatever file, and none of another record.
#[test]
fn every_version_of_the_user_in_a_listed_record_is_named_and_no_other() {
    use Source::{Replaced, Rescued};
    let f = fixture("keep-versions");
    let first =
        JournalOp { rescued: vec!["rescued/0-日记 1.txt".into(), "rescued/0-1-日记 1.txt".into()], ..op(SECRET, OpKind::Modify) };
    // Another file of the same record: it goes too, so it is named too.
    let second = JournalOp { rescued: vec!["rescued/1-说明.txt".into()], replaced: true, ..op(OTHER, OpKind::Modify) };
    f.record("wb-1", vec![first, second]);
    f.put("history/wb-1/rescued/0-日记 1.txt", "a");
    f.put("history/wb-1/rescued/0-1-日记 1.txt", "bb");
    f.put("history/wb-1/rescued/1-说明.txt", "ccc");
    f.put(&format!("replaced/wb-1/{OTHER}"), "dddd");
    // Not in the journal: a copy made just before a crash, one of a probe, one in `replaced/`.
    f.put("history/wb-1/rescued/1-1-说明.txt", "eeeee");
    f.put("history/wb-1/rescued/probe-.agentoffice-0.tmp", "ffffff");
    f.put("replaced/wb-1/深/处/b.txt", "");
    // Not the user's: what the undo works with.
    f.put("history/wb-1/pre/0", "old");
    f.put("history/wb-1/new/0", "new");
    // Another record, which stays with all it has.
    f.record("wb-2", vec![JournalOp { rescued: vec!["rescued/0-说明.txt".into()], replaced: true, ..op(OTHER, OpKind::Modify) }]);
    f.put("history/wb-2/rescued/0-说明.txt", "x");
    f.put(&format!("replaced/wb-2/{OTHER}"), "y");

    let keep = f.look(&secret());
    assert!(keep.is_certain(), "{keep:?}");
    assert_eq!(split(&keep).0, ["wb-1"]);
    let mut all = vec![
        version(Rescued, Some(SECRET), "history/wb-1/rescued/0-日记 1.txt", 1),
        version(Rescued, Some(SECRET), "history/wb-1/rescued/0-1-日记 1.txt", 2),
        version(Rescued, Some(OTHER), "history/wb-1/rescued/1-说明.txt", 3),
        version(Replaced, Some(OTHER), &format!("replaced/wb-1/{OTHER}"), 4),
        version(Rescued, Some(OTHER), "history/wb-1/rescued/1-1-说明.txt", 5),
        version(Rescued, None, "history/wb-1/rescued/probe-.agentoffice-0.tmp", 6),
        version(Replaced, Some("深/处/b.txt"), "replaced/wb-1/深/处/b.txt", 0),
    ];
    all.sort();
    assert_eq!(versions(&keep, "wb-1"), all);
}

/// Makes the record `id`, which would be read without trouble, unreadable in one way. What is returned keeps it so.
type Damage = fn(&Fixture, &str) -> Option<Unreadable>;

fn edit(f: &Fixture, id: &str, change: impl Fn(&mut serde_json::Value)) {
    let path = f.data.join("history").join(id).join("journal.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    change(&mut record);
    fs::write(path, record.to_string()).unwrap();
}

/// With these nobody can say what the record holds.
const RECORD_LOST: [(&str, Damage); 7] = [
    ("no journal", |f, id| {
        fs::remove_file(f.data.join("history").join(id).join("journal.json")).unwrap();
        None
    }),
    ("only files in replaced/", |f, id| {
        fs::remove_dir_all(f.data.join("history").join(id)).unwrap();
        None
    }),
    ("half a journal", |f, id| {
        let path = f.data.join("history").join(id).join("journal.json");
        let whole = fs::read(&path).unwrap();
        fs::write(path, &whole[..whole.len() / 2]).unwrap();
        None
    }),
    ("a field is missing", |f, id| {
        edit(f, id, |record| {
            record["ops"][0].as_object_mut().unwrap().remove("path");
        });
        None
    }),
    ("another version", |f, id| {
        edit(f, id, |record| record["version"] = 2.into());
        None
    }),
    ("no right to read the journal", |f, id| Some(Unreadable::new(&f.data.join("history").join(id).join("journal.json")))),
    ("the record is a link", |f, id| {
        let (dir, elsewhere) = (f.data.join("history").join(id), f._root.join(format!("elsewhere-{id}")));
        fs::rename(&dir, &elsewhere).unwrap();
        dir_link(&dir, &elsewhere);
        None
    }),
];

/// With these the record can be read, but not all of the user's versions.
const VERSION_LOST: [(&str, Damage); 6] = [
    ("the rescued file is gone", |f, id| {
        fs::remove_file(f.data.join("history").join(id).join("rescued/0-x.txt")).unwrap();
        None
    }),
    ("the replaced file is gone", |f, id| {
        fs::remove_file(f.data.join("replaced").join(id).join("x.txt")).unwrap();
        None
    }),
    ("no right to read the rescued file", |f, id| Some(Unreadable::new(&f.data.join("history").join(id).join("rescued/0-x.txt")))),
    ("no right to read the replaced file", |f, id| Some(Unreadable::new(&f.data.join("replaced").join(id).join("x.txt")))),
    ("the folder of the replaced files is a link", |f, id| {
        let (dir, elsewhere) = (f.data.join("replaced").join(id), f._root.join(format!("elsewhere-{id}")));
        fs::rename(&dir, &elsewhere).unwrap();
        dir_link(&dir, &elsewhere);
        None
    }),
    ("the journal leads out of the record", |f, id| {
        edit(f, id, |record| record["ops"][0]["rescued"][0] = "rescued/../../../x.txt".into());
        None
    }),
];

/// `wb-with` and `wb-without`, each with a version of both kinds, and one that is sound.
fn pair(label: &str) -> Fixture {
    let f = fixture(label);
    for (id, path) in [("wb-with", SECRET), ("wb-without", OTHER)] {
        let both = JournalOp { rescued: vec!["rescued/0-x.txt".into()], ..op(path, OpKind::Modify) };
        f.record(id, vec![both, JournalOp { replaced: true, ..op("x.txt", OpKind::Modify) }]);
        f.put(&format!("history/{id}/rescued/0-x.txt"), "mine");
        f.put(&format!("replaced/{id}/x.txt"), "mine");
    }
    f.record("wb-sound", vec![op(SECRET, OpKind::Modify)]);
    let keep = f.look(&secret());
    assert!(keep.is_certain(), "{keep:?}");
    assert_eq!(split(&keep).0, ["wb-sound", "wb-with"]);
    f
}

// Invariant 3: a record that cannot be read is not listed and not passed over, whatever it held.
#[test]
fn a_record_that_cannot_be_read_is_neither_listed_nor_passed_over() {
    for (k, (what, damage)) in RECORD_LOST.iter().enumerate() {
        for id in ["wb-with", "wb-without"] {
            let f = pair(&format!("keep-lost-{k}"));
            let _held = damage(&f, id);
            let keep = f.look(&secret());
            assert!(!keep.is_certain(), "{what}, {id}: {keep:?}");
            let (listed, unclear) = split(&keep);
            assert!(unclear.contains(&&About::Record(id.into())), "{what}, {id}: {keep:?}");
            assert!(!listed.contains(&id), "{what}, {id}: {keep:?}");
            assert!(listed.contains(&"wb-sound"), "{what}, {id}: {keep:?}");
            assert_eq!(listed.contains(&"wb-with"), id != "wb-with", "{what}, {id}: {keep:?}");
        }
    }
}

// Invariant 3, for the versions: the record stays listed, its version is still named where the journal names it, and
// the answer as a whole is unsure. Ruling 4 of LK3-3A: whether a record holds something takes only its journal (paths
// and blob ids). One whose journal says no stays out of it whatever version is missing: the user may have moved it
// away themself, and no clearing would ever be certain again.
#[test]
fn a_version_that_cannot_be_read_makes_the_answer_unsure_only_if_its_record_goes() {
    for (k, (what, damage)) in VERSION_LOST.iter().enumerate() {
        for id in ["wb-with", "wb-without"] {
            let f = pair(&format!("keep-version-{k}"));
            let _held = damage(&f, id);
            let keep = f.look(&secret());
            let (listed, unclear) = split(&keep);
            assert_eq!(listed, ["wb-sound", "wb-with"], "{what}, {id}");
            if id == "wb-without" {
                assert!(keep.is_certain(), "{what}, {id}: {keep:?}");
                continue;
            }
            assert!(!keep.is_certain(), "{what}, {id}: {keep:?}");
            assert_eq!(unclear, [&About::VersionsOf(id.into())], "{what}, {id}: {keep:?}");
            assert_eq!(versions(&keep, id).len(), 2, "{what}: {keep:?}");
            // The one that the journal looks for elsewhere is found where it is.
            assert_eq!(unread(&keep, id).len(), usize::from(!what.contains("leads out")), "{what}: {keep:?}");
        }
    }
}

/// Where the versions of `id` are that cannot be read.
fn unread<'a>(keep: &'a Keep, id: &str) -> Vec<&'a str> {
    let all = versions(keep, id).iter();
    all.filter(|v| matches!(v.content, Content::Unreadable { .. })).map(|v| v.stored_at.as_str()).collect()
}

// A version of nobody knows what file: named if the record goes, and no reason to doubt one that stays (ruling 4).
#[test]
fn a_rescued_file_that_no_record_explains_is_named_if_its_record_goes() {
    for id in ["wb-with", "wb-without"] {
        let f = pair("keep-probe");
        f.put(&format!("history/{id}/rescued/probe-x"), "mine");
        let keep = f.look(&secret());
        assert!(keep.is_certain(), "{keep:?}");
        let probe = version(Source::Rescued, None, "history/wb-with/rescued/probe-x", 4);
        assert_eq!(versions(&keep, "wb-with").contains(&probe), id == "wb-with", "{keep:?}");
    }
}

fn end(copy: Option<&str>, locked: Option<&str>) -> Option<End> {
    let (copy, locked) = (copy.map(str::to_string), locked.map(str::to_string));
    Some(End { now: Now::Absent, untouched: false, aside: None, copy, locked, locked_code: None, taken_along: None, strays: vec![] })
}

/// A record that was taken back, of the file to clear (number 0) and another one (1), each with a backup, and what
/// the last look at the other one said.
fn taken_back(f: &Fixture, id: &str, first: &str, last: Option<End>) {
    let with = |k: usize, path: &str, end| JournalOp { pre: Some(format!("pre/{k}")), end, ..op(path, OpKind::Modify) };
    f.record(id, vec![with(0, first, end(None, None)), with(1, OTHER, last)]);
    edit(f, id, |record| record["state"] = "rolledBack".into());
    f.put(&format!("history/{id}/pre/0"), "a");
    f.put(&format!("history/{id}/pre/1"), "bb");
}

// Ruling 1 of LK3-3A: the program told the user that what they had is in `pre/`. It may be all there is of it.
#[test]
fn a_backup_that_the_user_was_sent_to_is_a_version_of_theirs() {
    let pre = |k: usize, path: &str| version(Source::Pre, Some(path), &format!("history/wb-1/pre/{k}"), k as u64 + 1);
    let other = vec![pre(1, OTHER)];
    for (what, last, expected) in [
        ("a copy", end(Some("pre/1"), None), other.clone()),
        ("one that was locked then", end(None, Some("pre/1")), other.clone()),
        ("both, the same", end(Some("pre/1"), Some("pre/1")), other.clone()),
        ("both", end(Some("pre/1"), Some("pre/0")), vec![pre(0, OTHER), pre(1, OTHER)]),
        ("neither", end(None, None), vec![]),
        // No last look on record: the user was told by another one, of which nothing is known.
        ("no end", None, other),
    ] {
        let f = fixture("keep-pre");
        taken_back(&f, "wb-1", SECRET, last.clone());
        // One that stays is asked for nothing.
        taken_back(&f, "wb-2", "别的/a.txt", last);
        let keep = f.look(&secret());
        assert!(keep.is_certain(), "{what}: {keep:?}");
        assert_eq!(split(&keep).0, ["wb-1"], "{what}");
        assert_eq!(versions(&keep, "wb-1"), expected, "{what}");
    }

    // Carried through at the first try: nobody was sent to a backup, and what is in it is what the undo works with.
    let f = fixture("keep-pre-applied");
    taken_back(&f, "wb-1", SECRET, None);
    edit(&f, "wb-1", |record| {
        record["state"] = "applied".into();
        record["ops"][0].as_object_mut().unwrap().remove("end");
    });
    assert_eq!(versions(&f.look(&secret()), "wb-1"), []);
    // After a stop in the middle: while it was open they may have been.
    edit(&f, "wb-1", |record| {
        record["state"] = "recovered".into();
        record["outcome"] = "forward".into();
    });
    assert_eq!(versions(&f.look(&secret()), "wb-1"), [pre(1, OTHER), pre(0, SECRET)]);

    // A copy in `rescued/` is named once, as what it is.
    let f = fixture("keep-pre-rescued");
    let last = end(Some("rescued/0-x.txt"), None);
    f.record("wb-1", vec![JournalOp { rescued: vec!["rescued/0-x.txt".into()], end: last, ..op(SECRET, OpKind::Modify) }]);
    f.put("history/wb-1/rescued/0-x.txt", "a");
    assert_eq!(versions(&f.look(&secret()), "wb-1"), [version(Source::Rescued, Some(SECRET), "history/wb-1/rescued/0-x.txt", 1)]);
}

#[test]
fn a_backup_that_cannot_be_read_is_named_and_makes_the_answer_unsure() {
    let damages: [(&str, Damage, &[&str]); 5] = [
        (
            "gone",
            |f, id| {
                fs::remove_file(f.data.join("history").join(id).join("pre/1")).unwrap();
                None
            },
            &["history/wb-1/pre/1"],
        ),
        ("no right", |f, id| Some(Unreadable::new(&f.data.join("history").join(id).join("pre/1"))), &["history/wb-1/pre/1"]),
        (
            "pre/ is a link",
            |f, id| {
                let (dir, elsewhere) = (f.data.join("history").join(id).join("pre"), f._root.join(format!("elsewhere-{id}")));
                fs::rename(&dir, &elsewhere).unwrap();
                dir_link(&dir, &elsewhere);
                None
            },
            &["history/wb-1/pre/1"],
        ),
        (
            "a copy that was set aside is gone",
            |f, id| {
                edit(f, id, |record| record["ops"][1]["end"]["copy"] = "rescued/1-x".into());
                None
            },
            &["history/wb-1/rescued/1-x"],
        ),
        (
            "the end leads out of the record",
            |f, id| {
                edit(f, id, |record| record["ops"][1]["end"]["copy"] = "pre/../../../x".into());
                None
            },
            &[],
        ),
    ];
    for (what, damage, lost) in damages {
        let f = fixture("keep-pre-lost");
        taken_back(&f, "wb-1", SECRET, end(Some("pre/1"), None));
        taken_back(&f, "wb-2", "别的/a.txt", end(Some("pre/1"), None));
        let _held = (damage(&f, "wb-1"), damage(&f, "wb-2"));
        let keep = f.look(&secret());
        assert_eq!(split(&keep), (vec!["wb-1"], vec![&About::VersionsOf("wb-1".into())]), "{what}: {keep:?}");
        assert_eq!(unread(&keep, "wb-1"), lost, "{what}");
    }

    // An end that is none spoils the journal it is in: nobody can say what the record holds.
    let f = fixture("keep-pre-torn");
    taken_back(&f, "wb-1", SECRET, end(Some("pre/1"), None));
    edit(&f, "wb-1", |record| record["ops"][1]["end"] = "x".into());
    assert_eq!(split(&f.look(&secret())), (vec![], vec![&About::Record("wb-1".into())]));
}

// What is not of one record is of all of them.
#[test]
fn what_keeps_the_records_or_the_targets_from_being_known_is_unclear_for_everything() {
    let everything = |keep: &Keep, what: &str| {
        assert!(!keep.is_certain(), "{what}: {keep:?}");
        assert!(split(keep).1.contains(&&About::Everything), "{what}: {keep:?}");
    };
    let f = pair("keep-all");
    // The plan is not sure of its targets: those it has are still looked for.
    let partly = Presence::Unclear { partial: vec![target(SECRET, &[])], reasons: vec![UnclearReason::new("main", "x")] };
    let keep = f.look(&partly);
    everything(&keep, "targets");
    assert_eq!(split(&keep).0, ["wb-sound", "wb-with"]);
    everything(&f.look(&Presence::Present { items: vec![target("私人\\日记.txt", &[])] }), "a target that is no path");

    everything(&look(&f._root.join("nowhere"), &f.user, &secret()), "no data folder");
    for name in ["history", "replaced"] {
        let f = pair("keep-all-link");
        let (dir, elsewhere) = (f.data.join(name), f._root.join("elsewhere"));
        fs::rename(&dir, &elsewhere).unwrap();
        dir_link(&dir, &elsewhere);
        everything(&f.look(&secret()), name);
    }
    // No history yet is an answer.
    let f = fixture("keep-none");
    fs::remove_dir(f.data.join("history")).unwrap();
    assert_eq!(f.look(&secret()), Keep::Certain { records: vec![] });
}

// A path with `\` is none of the program's: it is not taken for the file, nor for another one.
#[test]
fn a_record_with_the_other_separator_is_unclear() {
    let f = fixture("keep-separator");
    f.record("wb-1", vec![op("docs\\a.txt", OpKind::Modify)]);
    let keep = f.look(&Presence::Present { items: vec![target("docs/a.txt", &[])] });
    assert_eq!(split(&keep), (vec![], vec![&About::Record("wb-1".into())]));
}

// On every system, whatever its disk does.
#[test]
fn another_case_is_the_same_file_only_where_the_disk_says_so() {
    let items = [target("Docs/Café 1.TXT", &[])];
    let wanted = |case| Wanted::new(&items, case, &mut Vec::new());
    for case in [Case::Ignored, Case::Told, Case::Unknown] {
        assert_eq!(wanted(case).holds("Docs/Café 1.TXT"), Holds::Yes, "{case:?}");
        for other in ["Docs/Café 2.TXT", "Docs/Cafés 1.TXT", "Docs-Café 1.TXT", "Café 1.TXT"] {
            assert_eq!(wanted(case).holds(other), Holds::No, "{case:?} {other}");
        }
    }
    for spelled in ["docs/café 1.txt", "DOCS/CAFÉ 1.TXT", "docs/cafe\u{301} 1.txt"] {
        assert_eq!(wanted(Case::Ignored).holds(spelled), Holds::Yes, "{spelled}");
        assert_eq!(wanted(Case::Told).holds(spelled), Holds::No, "{spelled}");
        assert_eq!(wanted(Case::Unknown).holds(spelled), Holds::Perhaps, "{spelled}");
    }
}

// The same through the whole look, with the disk that is there: Windows and most Macs ignore case, Linux does not.
#[test]
fn a_record_in_another_case_is_listed_where_the_disk_ignores_case() {
    let f = fixture("keep-case");
    f.record("wb-journal", vec![op("docs/SECRET.txt", OpKind::Modify)]);
    let spelled = Traits { spelled: Some("DOCS/secret.txt".into()), ..Traits::default() };
    f.record("wb-spelled", vec![JournalOp { traits: spelled, replaced: true, ..op("docs/Secret.TXT", OpKind::Modify) }]);
    f.put("replaced/wb-spelled/DOCS/secret.txt", "mine");
    f.record("wb-replaced", vec![op(OTHER, OpKind::Modify)]);
    f.put("replaced/wb-replaced/docs/SECRET.TXT", "mine");
    f.record("wb-other", vec![op("docs/secret2.txt", OpKind::Modify)]);
    let targets = Presence::Present { items: vec![target("Docs/Secret.txt", &[])] };

    let ignores = volume_ignores_case(&f.user);
    if cfg!(windows) {
        assert!(ignores, "the test folder of Windows ignores case");
    }
    let keep = f.look(&targets);
    assert!(keep.is_certain(), "{keep:?}");
    assert_eq!(split(&keep).0, if ignores { vec!["wb-journal", "wb-replaced", "wb-spelled"] } else { vec![] });

    // With the user's folder away nobody can say which disk it is on.
    let keep = look(&f.data, &f._root.join("away"), &targets);
    let about = ["wb-journal", "wb-replaced", "wb-spelled"].map(|id| About::Record(id.into()));
    assert_eq!(split(&keep), (vec![], about.iter().collect()));
}

// Two files of one folder whose name the member wrote in two ways: one folder where the disk ignores
// case and two elsewhere, and each file once.
#[test]
fn a_replaced_file_in_a_folder_of_another_spelling_is_named_once() {
    let f = fixture("keep-folder-case");
    let replaced = |path: &str| JournalOp { replaced: true, ..op(path, OpKind::Modify) };
    f.record("wb-1", vec![op(SECRET, OpKind::Modify), replaced("Docs/a.txt"), replaced("docs/b.txt")]);
    f.put("replaced/wb-1/Docs/a.txt", "a");
    f.put("replaced/wb-1/docs/b.txt", "bb");
    let keep = f.look(&secret());
    assert!(keep.is_certain(), "{keep:?}");
    let named: Vec<_> = versions(&keep, "wb-1").iter().map(|v| (v.path.as_deref().unwrap(), &v.content)).collect();
    assert_eq!(named, [("Docs/a.txt", &Content::Readable { bytes: 1 }), ("docs/b.txt", &Content::Readable { bytes: 2 })]);
}

fn everything_under(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(everything_under(&path));
            out.push((path, None));
        } else {
            out.push((path.clone(), Some(fs::read(&path).unwrap())));
        }
    }
    out.sort();
    out
}

#[test]
fn a_look_leaves_everything_as_it_was() {
    let f = pair("keep-reads");
    f.put("history/wb-torn/journal.json", "{");
    let before = everything_under(&f._root);
    let _ = f.look(&secret());
    assert_eq!(everything_under(&f._root), before);
}
