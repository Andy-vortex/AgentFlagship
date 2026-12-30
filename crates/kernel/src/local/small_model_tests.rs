//! Every state a stopped write-back can be found in, with real files: whatever is under the three names of a
//! file, wherever its folder went, whichever step the journal stopped at, and whatever became of the backup.
//! After the recovery the folders are read again here, on their own, and every sentence the user gets is held
//! against that.
//!
//! What is left out, and why:
//! - `.old` beside a change or a new file that the journal has as not begun: the name is only ever given after
//!   the step before is on record.
//! - With the folder gone, or another one in its place, what is in the one that was taken away is not varied:
//!   from the root nothing of it can be seen, so these are one and the same state. That nobody looks for it
//!   there either is held by reading it afterwards. What could be in it by the step the journal stopped at is
//!   told, though, and that is held here ([`Scene::could_be_away`]); that nothing else can be is held by
//!   `receipt_tests.rs`, where the program really stops there.
//! - A journal that is being taken back already, at a step forward: one that nobody wants any more becomes
//!   exactly that with the first thing the recovery writes, and that one is here.
//! - A journal that is being taken back, and is wanted: the recovery does not ask that any more.
//! - A new file has no old content and no backup, a deletion no new content.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

use serde_json::{Value, json};

use super::evidence_tests::{Evidence, evidence, forget, report, take_unasked};
use super::journal::{self, Away, Direction, Journal, JournalOp, JournalState, OpKind, OpStatus, Phase, blob_id_bytes};
use super::publish::{Fate, Place, settle_journals};
use super::registry::{LocalProject, Status};
use super::settle::{after, stuck};
use crate::orchestrator::git_run::REMEMBERED;
use crate::util::{TestDir, dir_link, test_dir};

const OLD: &[u8] = b"what the user had";
const NEW: &[u8] = b"what the member wrote";
const A: &str = "sub/a.txt";
const Z: &str = "z.txt";
const ID: &str = "wb-model";
const TMP: &str = ".agentoffice-11111111111111111111111111111111.tmp";
const ASIDE: &str = ".agentoffice-22222222222222222222222222222222.old";
const RTMP: &str = ".agentoffice-33333333333333333333333333333333.tmp";

/// What is under a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Has {
    Nothing,
    Old,
    New,
    Users,
    Folder,
}
use Has::{Folder, New, Nothing, Old, Users};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sub {
    There,
    Gone,
    /// A real folder in its place, made anew or another one.
    Another,
    /// The folder was moved inside the user's folder, and a link to it is in its place.
    LinkBack,
    /// A link to a folder that has nothing to do with it.
    LinkOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backup {
    Good,
    Missing,
    Damaged,
}

/// Where the journal stopped.
#[derive(Clone, Copy, Debug)]
struct Stage {
    state: JournalState,
    status: OpStatus,
    phase: Phase,
    dir: Direction,
    /// The other file was written too.
    both: bool,
}

#[derive(Clone, Copy, Debug)]
struct Combo {
    kind: OpKind,
    by_rename: bool,
    stage: Stage,
    sub: Sub,
    target: Has,
    tmp: Has,
    old: Has,
    backup: Backup,
    /// The user saved the other file meanwhile.
    other_changed: bool,
    /// The write-back is still wanted: the program was started again. Otherwise the run is over, by "不再继续"
    /// or "结束".
    wanted: bool,
}

fn stages(kind: OpKind) -> Vec<Stage> {
    use Direction::{Forward, Restore};
    use JournalState::{Prepared, RollingBack};
    use OpStatus::{Done, Kept, Pending, RolledBack};
    use Phase::*;
    let (forward, back): (&[Phase], &[(OpStatus, Phase)]) = match kind {
        OpKind::Modify => (
            &[M0, M1, M2, M3, M5, M6, M7],
            &[(Pending, M1), (Pending, M2), (Pending, M3), (Pending, M5), (RolledBack, M4), (Kept, M6), (Kept, M7)],
        ),
        OpKind::Delete => (&[D0, D1, D3], &[(Done, A1), (Done, A2), (RolledBack, A3), (Kept, A4)]),
        _ => (&[A0, A1, A2, A4], &[(Done, D1), (RolledBack, D2), (Kept, D3)]),
    };
    let done = match kind {
        OpKind::Modify => M4,
        OpKind::Delete => D2,
        _ => A3,
    };
    let mut out = Vec::new();
    out.extend(forward.iter().map(|&phase| Stage { state: Prepared, status: Pending, phase, dir: Forward, both: false }));
    out.extend([false, true].map(|both| Stage { state: Prepared, status: Done, phase: done, dir: Forward, both }));
    // On the way back a file has been written before, so its status is still `Done`, or it was in the middle.
    for &(status, phase) in back {
        out.push(Stage { state: RollingBack, status, phase, dir: Restore, both: false });
        if status == Pending {
            out.push(Stage { state: RollingBack, status: Done, phase, dir: Restore, both: false });
        }
    }
    out
}

fn combos(kind: OpKind, by_rename: bool, state: JournalState) -> Vec<Combo> {
    let has: &[Has] = match kind {
        OpKind::Modify => &[Nothing, Old, New, Users, Folder],
        OpKind::Delete => &[Nothing, Old, Users, Folder],
        _ => &[Nothing, New, Users, Folder],
    };
    // In the order of the folder: moving a link takes long.
    let mut places = vec![(Sub::Gone, Nothing, Nothing, Nothing)];
    for &target in has {
        places.push((Sub::Another, target, Nothing, Nothing));
        places.push((Sub::LinkOut, target, Nothing, Nothing));
        for &tmp in has {
            places.extend(has.iter().flat_map(|&old| [Sub::There, Sub::LinkBack].map(|sub| (sub, target, tmp, old))));
        }
    }
    places.sort_by_key(|(sub, ..)| *sub as u8);
    let backups: &[Backup] = if kind == OpKind::Add { &[Backup::Missing] } else { &[Backup::Good, Backup::Missing, Backup::Damaged] };
    let mut out = Vec::new();
    for &(sub, target, tmp, old) in &places {
        for stage in stages(kind).into_iter().filter(|stage| stage.state == state) {
            if old != Nothing && matches!(stage.phase, Phase::M0 | Phase::A0) {
                continue;
            }
            for &backup in backups {
                for other_changed in [false, true] {
                    let asked: &[bool] = if state == JournalState::Prepared { &[true, false] } else { &[false] };
                    out.extend(asked.iter().map(|&wanted| Combo {
                        kind,
                        by_rename,
                        stage,
                        sub,
                        target,
                        tmp,
                        old,
                        backup,
                        other_changed,
                        wanted,
                    }));
                }
            }
        }
    }
    out
}

/// What is under a name now, by reading it, never through a link.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Found {
    Nothing,
    File(Vec<u8>),
    Folder,
    Link,
}

fn find(path: &Path) -> Found {
    match fs::symlink_metadata(path) {
        Err(_) => Found::Nothing,
        Ok(meta) if meta.file_type().is_symlink() => Found::Link,
        Ok(meta) if meta.is_dir() => Found::Folder,
        Ok(_) => Found::File(fs::read(path).unwrap()),
    }
}

fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Found>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
        let found = find(&path);
        if found == Found::Folder {
            walk(base, &path, out);
        }
        out.insert(rel, found);
    }
}

fn tree(dir: &Path) -> BTreeMap<String, Found> {
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// Folders that are used for one combination after the other.
struct Bench {
    base: TestDir,
    place: Place,
    /// What the last combination left in the folder of the user and beside it.
    there: RefCell<BTreeMap<String, Found>>,
    /// The link that is in the place of the folder now.
    link: RefCell<Option<Sub>>,
}

impl Bench {
    fn new() -> Bench {
        let base = test_dir("model");
        for dir in ["root/moved", "world/away", "world/out", "data/journal", "spare"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        // A link costs a process on Windows: made once, moved in and out of its place.
        dir_link(&base.join("spare/back"), &base.join("root/moved"));
        dir_link(&base.join("spare/out"), &base.join("world/out"));
        let project = LocalProject {
            id: "model".into(),
            root_path: base.join("root"),
            root_identity: None,
            mirror_path: base.join("data/mirror"),
            consent_at: 1,
            consent_text_hash: String::new(),
            ignore_user: Vec::new(),
            limits: Value::Null,
            last_sync_sha: None,
            last_sync_at: None,
            status: Status::Ready,
            status_detail: String::new(),
            created_at: 1,
            updated_at: 1,
        };
        let place = Place { project, base: base.join("data") };
        let there = [
            ("root/moved".to_string(), Found::Folder),
            ("world".into(), Found::Folder),
            ("world/away".into(), Found::Folder),
            ("world/out".into(), Found::Folder),
        ];
        Bench { base, place, there: RefCell::new(there.into()), link: RefCell::new(None) }
    }

    /// `rel` with this content into `want`, which has what is in the folder of the user or beside it, by its
    /// path from the bench.
    fn has(want: &mut BTreeMap<String, Found>, rel: String, has: Has, users: &str) {
        let found = match has {
            Nothing => return,
            Old => Found::File(OLD.to_vec()),
            New => Found::File(NEW.to_vec()),
            Users => Found::File(users.into()),
            Folder => {
                want.insert(format!("{rel}/in"), Found::File(users.into()));
                Found::Folder
            }
        };
        want.insert(rel, found);
    }

    /// Makes what is there what `want` says. Whatever is as it should be already stays.
    fn make(&self, want: &BTreeMap<String, Found>, sub: Sub) {
        let (mut there, mut link) = (self.there.borrow_mut(), self.link.borrow_mut());
        let spare = |sub: Sub| self.base.join(if sub == Sub::LinkBack { "spare/back" } else { "spare/out" });
        let place = self.base.join("root/sub");
        if let Some(old) = link.take_if(|old| *old != sub) {
            fs::rename(&place, spare(old)).unwrap();
            there.remove("root/sub");
        }
        for (rel, found) in there.iter().rev().filter(|(rel, found)| want.get(*rel) != Some(*found)) {
            let path = self.base.join(rel);
            if *found == Found::Folder { fs::remove_dir(path).unwrap() } else { fs::remove_file(path).unwrap() }
        }
        for (rel, found) in want.iter().filter(|(rel, found)| there.get(*rel) != Some(*found)) {
            match found {
                Found::File(bytes) => fs::write(self.base.join(rel), bytes).unwrap(),
                Found::Folder => fs::create_dir(self.base.join(rel)).unwrap(),
                Found::Link => {
                    fs::rename(spare(sub), &place).unwrap();
                    *link = Some(sub);
                }
                Found::Nothing => {}
            }
        }
        *there = want.clone();
    }

    /// Makes what `c` says, and returns it.
    fn set_up(&self, c: &Combo) -> BTreeMap<String, Found> {
        let root = self.base.join("root");
        let mut want: BTreeMap<String, Found> = ["world", "world/away", "world/out"].map(|dir| (dir.to_string(), Found::Folder)).into();
        let real = match c.sub {
            Sub::There | Sub::Another => "root/sub",
            Sub::Gone => "world/away",
            Sub::LinkBack => "root/moved",
            Sub::LinkOut => "world/out",
        };
        want.insert(real.into(), Found::Folder);
        if matches!(c.sub, Sub::LinkBack | Sub::LinkOut) {
            want.insert("root/sub".into(), Found::Link);
        }
        Bench::has(&mut want, format!("{real}/keep.txt"), Users, "users keep");
        Bench::has(&mut want, format!("{real}/a.txt"), c.target, "users target");
        Bench::has(&mut want, format!("{real}/{TMP}"), c.tmp, "users tmp");
        Bench::has(&mut want, format!("{real}/{ASIDE}"), c.old, "users old");
        let z = if c.other_changed {
            "users z"
        } else if c.stage.both {
            "new z"
        } else {
            "old z"
        };
        Bench::has(&mut want, "root/z.txt".into(), Users, z);
        self.make(&want, c.sub);

        // The folder of the journal is used again: only what a recovery changed in it is made anew.
        let dir = self.base.join("data/journal").join(ID);
        let filed = self.base.join("data/history").join(ID);
        if filed.exists() {
            fs::rename(&filed, &dir).unwrap();
        }
        let _ = fs::remove_dir_all(dir.join("rescued"));
        if !dir.exists() {
            for sub in ["pre", "new"] {
                fs::create_dir_all(dir.join(sub)).unwrap();
            }
            fs::write(dir.join("new/0"), NEW).unwrap();
            fs::write(dir.join("pre/1"), "old z").unwrap();
            fs::write(dir.join("new/1"), "new z").unwrap();
        }
        let (had, writes) = (c.kind != OpKind::Add, c.kind != OpKind::Delete);
        let backup: Option<&[u8]> = match c.backup {
            Backup::Good => Some(OLD),
            Backup::Damaged => Some(b"what the us"),
            Backup::Missing => None,
        };
        let pre = dir.join("pre/0");
        if fs::read(&pre).ok().as_deref() != backup {
            match backup {
                Some(bytes) => fs::write(pre, bytes).unwrap(),
                None => fs::remove_file(pre).unwrap(),
            }
        }
        let mode = 0o100644;
        let a = JournalOp {
            path: A.into(),
            kind: c.kind,
            old_hash: had.then(|| blob_id_bytes(OLD)),
            new_hash: writes.then(|| blob_id_bytes(NEW)),
            old_mode: had.then_some(mode),
            new_mode: writes.then_some(mode),
            tmp: TMP.into(),
            old: ASIDE.into(),
            rtmp: RTMP.into(),
            pre: had.then(|| "pre/0".into()),
            post: writes.then(|| "new/0".into()),
            replaced: false,
            status: c.stage.status,
            phase: c.stage.phase,
            dir: c.stage.dir,
            rescued: Vec::new(),
            by_rename: c.by_rename,
            mark: None,
            left: Vec::new(),
            away: Away::default(),
            end: None,
            traits: Default::default(),
        };
        let name = |digit: &str, ext: &str| format!(".agentoffice-{}{ext}", digit.repeat(32));
        let z = JournalOp {
            path: Z.into(),
            kind: OpKind::Modify,
            old_hash: Some(blob_id_bytes(b"old z")),
            new_hash: Some(blob_id_bytes(b"new z")),
            old_mode: Some(mode),
            new_mode: Some(mode),
            tmp: name("4", ".tmp"),
            old: name("5", ".old"),
            rtmp: name("6", ".tmp"),
            pre: Some("pre/1".into()),
            post: Some("new/1".into()),
            status: if c.stage.both { OpStatus::Done } else { OpStatus::Pending },
            phase: if c.stage.both { Phase::M4 } else { Phase::M0 },
            dir: Direction::Forward,
            ..a.clone()
        };
        let journal = Journal {
            version: journal::JOURNAL_VERSION,
            id: ID.into(),
            root,
            algo: "sha1".into(),
            state: c.stage.state,
            created_at_ms: 1,
            planned_dirs: Vec::new(),
            created_dirs: Vec::new(),
            probes: Vec::new(),
            ops: vec![a, z],
            outcome: None,
        };
        fs::write(dir.join(journal::JOURNAL_FILE), serde_json::to_vec(&journal).unwrap()).unwrap();
        want
    }

    /// Runs one combination; every way in which it is wrong, and what the user is told.
    fn run(&self, c: &Combo) -> (Vec<String>, Vec<String>) {
        let before = self.set_up(c);
        let root = self.base.join("root");
        let part = |of: &str| {
            before.iter().filter_map(|(rel, f)| Some((rel.strip_prefix(of)?.to_string(), f.clone()))).collect::<BTreeMap<_, _>>()
        };
        let world = part("world/");
        let before = part("root/");
        let wanted: HashSet<String> = if c.wanted { [ID.to_string()].into() } else { HashSet::new() };
        // A recovery neither moves a folder nor makes a link.
        REMEMBERED.set(Some(Default::default()));
        let fates = settle_journals(&self.place, &wanted);
        REMEMBERED.set(None);
        let now = tree(&root);
        let beside = tree(&self.base.join("world"));
        let all = now.iter().map(|(rel, f)| (format!("root/{rel}"), f.clone()));
        let all = all.chain(beside.iter().map(|(rel, f)| (format!("world/{rel}"), f.clone())));
        *self.there.borrow_mut() = all.chain([("world".to_string(), Found::Folder)]).collect();
        let fates = match fates {
            Ok(fates) => fates,
            Err(why) => return (vec![format!("no fate: {why}")], Vec::new()),
        };
        let Some(fate) = fates.get(ID) else { return (vec!["no fate".into()], Vec::new()) };
        let mut scene = Scene { c, root: &root, now, wrong: Vec::new(), forward: matches!(fate, Fate::Forward(_)) };
        if beside != world {
            scene.says("I3: something outside the folder was changed");
        }
        let moved = |all: &BTreeMap<String, Found>| {
            all.iter().filter(|(rel, _)| rel.starts_with("moved")).map(|(r, f)| (r.clone(), f.clone())).collect::<Vec<_>>()
        };
        if moved(&scene.now) != moved(&before) {
            scene.says("I3: something was changed behind the link");
        }
        let open = self.base.join("data/journal").join(ID).exists();
        if open == matches!(fate, Fate::Forward(_) | Fate::Back(_)) {
            scene.says("the journal is not where its end says");
        }
        scene.files(&before, open, &self.base.join("data"));
        // All that the user may be told of it: at the start, and when they end the run.
        let record = json!({"id": ID, "state": "writing", "message": "", "done": "已写回你的文件夹：改了 2 个文件。"});
        let mut said = vec![after(record, Some(fate), !c.wanted)["message"].as_str().unwrap().to_string()];
        said.extend(stuck(&fates));
        for said in &said {
            scene.hears(said, open);
        }
        (scene.wrong, said)
    }
}

impl Bench {
    /// What there is to see after a combination that went wrong.
    fn evidence(&self, at: std::time::Duration) -> Evidence {
        let folders = ["data/journal", "data/history", "root"].map(|dir| self.base.join(dir));
        evidence(at, &self.base, &folders.each_ref().map(PathBuf::as_path))
    }
}

struct Scene<'a> {
    c: &'a Combo,
    root: &'a Path,
    now: BTreeMap<String, Found>,
    wrong: Vec<String>,
    /// All of it is in the folder, and wanted.
    forward: bool,
}

const NOTHING: &Found = &Found::Nothing;

impl Scene<'_> {
    fn says(&mut self, what: impl Into<String>) {
        self.wrong.push(what.into());
    }

    fn at(&self, rel: &str) -> &Found {
        self.now.get(rel).unwrap_or(NOTHING)
    }

    fn bytes(rel: &str, new: bool) -> Option<&'static [u8]> {
        match (rel, new) {
            (A, false) => Some(OLD),
            (A, true) => Some(NEW),
            (Z, false) => Some(b"old z"),
            (Z, true) => Some(b"new z"),
            _ => None,
        }
    }

    fn was_there(&self, rel: &str) -> bool {
        rel == Z || self.c.kind != OpKind::Add
    }

    fn is_old(&self, rel: &str) -> bool {
        if self.was_there(rel) {
            matches!(self.at(rel), Found::File(b) if Some(&b[..]) == Self::bytes(rel, false))
        } else {
            self.at(rel) == NOTHING
        }
    }

    fn is_new(&self, rel: &str) -> bool {
        matches!(self.at(rel), Found::File(b) if Some(&b[..]) == Self::bytes(rel, true))
    }

    fn is_missing(&self, rel: &str) -> bool {
        self.was_there(rel) && self.at(rel) == NOTHING
    }

    fn is_users(&self, rel: &str) -> bool {
        !self.is_old(rel) && !self.is_new(rel) && self.at(rel) != NOTHING
    }

    /// What the journal says of the file is that it was never touched. A deletion may be ahead of it.
    fn untouched(&self, rel: &str) -> bool {
        if rel == Z { !self.c.stage.both } else { matches!(self.c.stage.phase, Phase::M0 | Phase::A0) }
    }

    fn away(&self) -> bool {
        matches!(self.c.sub, Sub::Gone | Sub::LinkBack | Sub::LinkOut)
    }

    /// What is on the disk, whatever is said of it.
    fn files(&mut self, before: &BTreeMap<String, Found>, open: bool, data: &Path) {
        let c = self.c;
        let ours = [TMP, ASIDE, RTMP].map(|name| format!("sub/{name}"));
        // Nothing of the user's own is gone, or changed where it was.
        let kept = std::cell::OnceCell::new();
        for (rel, found) in before {
            let theirs = match found {
                Found::File(bytes) => bytes.starts_with(b"users"),
                Found::Folder | Found::Link => true,
                Found::Nothing => false,
            };
            let set_aside = ours.contains(rel) && *found != Found::Folder;
            let there = self.at(rel) == found
                || set_aside && (self.now.values().any(|f| f == found) || kept.get_or_init(|| tree(data)).values().any(|f| f == found));
            if theirs && !there {
                self.says(format!("the user's {rel} is gone"));
            }
        }
        for (rel, found) in self.now.clone() {
            let known = before.contains_key(&rel) || rel == A;
            let beside = rel.rsplit('/').next().is_some_and(|name| name.starts_with(".agentoffice-"));
            if !known && !beside {
                self.says(format!("{rel} was made: {found:?}"));
            }
            if rel == A || rel == Z {
                let bytes = matches!(&found, Found::File(_)) && !self.is_old(&rel) && !self.is_new(&rel);
                if bytes && before.get(&rel) != Some(&found) && !found_is_users(&found) {
                    self.says(format!("{rel} is neither old nor new nor the user's"));
                }
            }
        }
        // I4, and that it does come to an end once the folder is there.
        if open {
            if !self.away() {
                self.says("still open, with the folder in its place");
            }
            return;
        }
        let had = |rel: &str| rel != A || self.had_it(before);
        let mut wrong = Vec::new();
        for rel in [A, Z] {
            let bad = if self.forward {
                match (rel, c.kind) {
                    (A, OpKind::Delete) => !(self.at(rel) == NOTHING || self.is_users(rel)),
                    _ => !(self.is_new(rel) || self.is_users(rel)),
                }
            } else if rel == A && self.away() {
                // Behind a link, or without the folder, only what was never touched or was seen to already is over.
                let settled = matches!(c.stage.status, OpStatus::RolledBack | OpStatus::Kept);
                !(self.untouched(rel) || settled || !self.was_there(rel) && self.at(rel) == NOTHING)
            } else {
                self.is_new(rel) && !self.untouched(rel) && had(rel) || self.is_missing(rel) && !self.untouched(rel) && had(rel)
            };
            if bad {
                wrong.push(format!("I4: closed with {rel} as {:?}", self.at(rel)));
            }
        }
        if self.forward && !c.wanted {
            wrong.push("carried through though nobody wants it".into());
        }
        self.wrong.extend(wrong);
    }

    /// Before the recovery the old content of the first file was under one of its names or in the backup.
    fn had_it(&self, before: &BTreeMap<String, Found>) -> bool {
        let old = Found::File(OLD.to_vec());
        let names = [A.to_string(), format!("sub/{ASIDE}")];
        !self.was_there(A) || self.c.backup == Backup::Good || names.iter().any(|rel| before.get(rel) == Some(&old))
    }

    /// What can be under our names in the folder that was taken away: one step may be done that the journal does not
    /// have. Whether the user's file can be there under the name `ASIDE`, and what is ours. Nothing where the
    /// new place looks as it would if no folder had been moved.
    fn could_be_away(&self) -> (bool, Vec<&'static str>) {
        use Phase::*;
        let c = self.c;
        let another = match c.sub {
            Sub::Gone => true,
            Sub::Another => matches!(c.target, Users | Folder) || c.kind == OpKind::Modify && c.target == Nothing,
            _ => false,
        };
        if !another || matches!(c.stage.status, OpStatus::RolledBack | OpStatus::Kept) {
            return (false, vec![]);
        }
        match (c.stage.dir, c.stage.phase) {
            (Direction::Forward, M0 | A0 | A1 | A2) => (false, vec![TMP]),
            (Direction::Forward, M1 | M5) => (true, vec![TMP]),
            (Direction::Forward, M2 | M3) => (true, vec![TMP, RTMP]),
            (Direction::Forward, D0 | D1) => (true, vec![]),
            (Direction::Restore, M1 | M2 | M3 | M5) => (false, vec![TMP, ASIDE, RTMP]),
            (Direction::Restore, A1 | A2) => (false, vec![RTMP]),
            (Direction::Restore, D1) => (false, vec![ASIDE]),
            _ => (false, vec![]),
        }
    }

    /// Every sentence has to be true, and everything that is not as it was has to be named.
    fn hears(&mut self, said: &str, open: bool) {
        let mut named: HashSet<String> = HashSet::new();
        let mut old_at: HashSet<String> = HashSet::new();
        let mut lost: HashSet<String> = HashSet::new();
        let (mut theirs_away, mut ours_away) = (false, Vec::new());
        let (mut all_back, mut all_but, mut not_back, mut rest) = (false, false, false, false);
        let said_all = said.replace("写回停在了半路：", "写回停在了半路。");
        for sentence in said_all.split(['。', '；']).map(str::trim).filter(|s| !s.is_empty()) {
            let mut odd = None;
            let (what, names) = sentence.split_once('：').unwrap_or((sentence, ""));
            let (names, now) =
                if what == "这些文件还没恢复" { names.split_once('，').unwrap_or((names, "")) } else { (names, "") };
            let files = || names.split('、').map(str::to_string).collect::<Vec<_>>();
            // “X”的在“P” and “X”的是你的文件夹里的“P”.
            let places = || {
                let each = names.split('，').map(|one| one.split(['“', '”']).collect::<Vec<_>>());
                each.map(|parts| (parts.get(1).unwrap_or(&"").to_string(), parts.get(3).unwrap_or(&"").to_string())).collect::<Vec<_>>()
            };
            let mut claim = |holds: &dyn Fn(&Scene<'_>, &str) -> bool| {
                for rel in files() {
                    if ![A, Z].contains(&rel.as_str()) || !holds(self, &rel) {
                        self.wrong.push(format!("I2: not so for {rel} ({:?}): {sentence}", self.now.get(&rel)));
                    }
                    named.insert(rel);
                }
            };
            if what.ends_with(&format!("已经写进去的，内容都恢复成写回之前的了{}，没有写回", super::receipt::NOT_KEPT))
            {
                if what.contains("除了下面点名的文件") { all_but = true } else { all_back = true }
            } else if what.contains("都恢复") || what.contains("原样") {
                odd = Some("a sentence nobody knows about being as before");
            } else if what == "这些文件你在写回过程中改过，保留了你的内容" {
                claim(&|s, rel| s.is_users(rel));
            } else if what == "这些文件现在是成员写的版本" {
                claim(&|s, rel| s.is_new(rel));
            } else if what == "这些文件现在不在原来的位置" {
                claim(&|s, rel| s.is_missing(rel) || rel == A && s.away());
            } else if what == "这次写回要动的其他文件，内容都和写回之前一样" {
                rest = true;
            } else if what == "这些文件写回没有动过，现在不在原来的位置" {
                claim(&|s, rel| s.untouched(rel) && (s.is_missing(rel) || rel == A && s.away()));
            } else if what == "这些文件之前已经处理好了，现在不在原来的位置" {
                claim(&|s, rel| rel == A && s.away() && matches!(s.c.stage.status, OpStatus::RolledBack | OpStatus::Kept));
            } else if what == "这些文件写回没有动过，但现在的内容和成员写的版本一样" {
                claim(&|s, rel| s.untouched(rel) && s.is_new(rel));
            } else if what == "这些文件现在是成员写的版本，写回之前的那份丢了，备份也坏了或不在了，没能恢复"
            {
                claim(&|s, rel| s.is_new(rel));
                lost.extend(files());
            } else if what == "这些文件丢了" {
                let names = names.rsplit_once('：').map_or("", |(_, names)| names);
                for rel in names.split('、').map(str::to_string) {
                    if !self.is_missing(&rel) {
                        self.wrong.push(format!("I2: {rel} is there: {sentence}"));
                    }
                    named.insert(rel.clone());
                    lost.insert(rel);
                }
            } else if what == "这些文件写回之前的那份已经丢了，备份坏了或不在了"
                || what == "这些文件写回之前的那份找不到了，备份也坏了或不在了"
            {
                lost.extend(files());
            } else if what == "这些文件写回之前的备份坏了或不在了，程序没有另一份" {
                claim(&|s, rel| rel == A && s.away() && s.c.backup != Backup::Good);
                lost.extend(files());
            } else if what.starts_with("这些文件中途不见了，已经用动手之前的备份恢复成原来的内容") {
                claim(&|s, rel| s.is_old(rel));
            } else if what == "它们写回之前的那份还在备份里，需要时可以拷回来" || what == "写回之前的那份还在"
            {
                for (rel, at) in places() {
                    let has = find(&if Path::new(&at).is_absolute() { PathBuf::from(&at) } else { self.root.join(&at) });
                    if !matches!(&has, Found::File(b) if Some(&b[..]) == Self::bytes(&rel, false)) {
                        self.wrong.push(format!("I2: {has:?} at {at}: {sentence}"));
                    }
                    old_at.insert(rel);
                }
            } else if what == "过程中被挪开的内容另外存了一份，需要时可以拷回来" {
                for (rel, at) in places() {
                    if rel != A || !matches!(find(Path::new(&at)), Found::File(_)) {
                        self.wrong.push(format!("I2: nothing at {at}: {sentence}"));
                    }
                }
            } else if what.starts_with("如果你把文件所在的文件夹挪走过，写回之前的那份可能也在被挪走的文件夹里")
            {
                if places() != [(A.to_string(), ASIDE.to_string())] {
                    odd = Some("another name");
                }
                theirs_away = true;
            } else if what.starts_with("如果你把文件所在的文件夹挪走过，里面可能还留着程序的临时文件") {
                ours_away = files();
                if !ours_away.iter().all(|rel| [TMP, ASIDE, RTMP].iter().any(|name| *rel == format!("sub/{name}"))) {
                    odd = Some("another name");
                }
            } else if what == "这些位置有不是程序放的文件夹或链接，占了临时文件的名字，没有动" {
                for rel in files() {
                    if self.at(&rel) != &Found::Folder {
                        self.wrong.push(format!("I2: no folder at {rel}"));
                    }
                }
            } else if what.starts_with("断电或拔盘留下了这些临时文件，它们可能和你的文件共用磁盘上的同一份数据")
            {
                for rel in files() {
                    if !self.c.by_rename || !matches!(self.at(&rel), Found::File(_)) {
                        self.wrong.push(format!("I2: nothing at {rel}"));
                    }
                }
            } else if what == "这些文件还没恢复" && now == "它们现在是成员写的版本" {
                not_back = true;
                claim(&|s, rel| s.is_new(rel));
            } else if what == "这些文件还没恢复" && now == "它们现在不在原来的位置" {
                not_back = true;
                claim(&|s, rel| s.is_missing(rel));
            } else if what == "这些文件跟着它不见了，还没恢复" {
                not_back = true;
                claim(&|s, rel| rel == A && s.away());
            } else if what == "这些新文件要放在它里面，还没有写进去" {
                not_back = true;
                claim(&|s, rel| rel == A && s.c.kind == OpKind::Add && s.untouched(rel) && s.away());
            } else if what == "这些文件可能写了一半，或者已经是成员写的内容" {
                not_back = true;
                claim(&|s, rel| !s.is_old(rel) && !s.is_users(rel));
            } else if what.starts_with("你的文件夹里，子文件夹“sub”不在原来的位置了") {
                if !self.away() {
                    self.wrong.push(format!("I2: the folder is there: {sentence}"));
                }
            } else if what.starts_with("上次写回被中断，现在已经接着做完")
                || what.starts_with("这一轮已经取消或结束，但在那之前成果已经写进你的文件夹")
            {
                if !self.forward {
                    self.wrong.push(format!("I2: {sentence}"));
                }
            } else if !FIXED.iter().any(|known| sentence.starts_with(known)) {
                odd = Some("a sentence nobody knows");
            }
            if let Some(why) = odd {
                self.wrong.push(format!("I2: {why}: {sentence}"));
            }
        }
        if (all_back || all_but) == (open || self.forward) {
            self.wrong.push(format!("I2: said to be over, or not: {said}"));
        }
        if !open && !self.forward {
            let (theirs, ours) = self.could_be_away();
            if theirs && !theirs_away {
                self.wrong.push(format!("I5: nobody says what theirs is called in the folder that was taken away: {said}"));
            }
            for name in ours.iter().filter(|name| !ours_away.contains(&format!("sub/{name}"))) {
                self.wrong.push(format!("I5: nobody says that {name} can be in the folder that was taken away: {said}"));
            }
        }
        if open && !not_back {
            self.wrong.push(format!("I2: nobody says what is not back: {said}"));
        }
        for rel in [A, Z] {
            // What cannot be seen without following a link is not known to be as before.
            let seen = rel == Z || !self.was_there(rel) || !matches!(self.c.sub, Sub::LinkBack | Sub::LinkOut);
            let (old, new) = (self.is_old(rel) && seen, self.is_new(rel));
            if self.forward {
                if !new && !(rel == A && self.c.kind == OpKind::Delete && self.at(rel) == NOTHING) && !named.contains(rel) {
                    self.wrong.push(format!("I2: {rel} is not the member's, and not named: {said}"));
                }
                continue;
            }
            if all_back && !old || !open && !old && !named.contains(rel) && self.was_there(rel) || all_but && new && !named.contains(rel) {
                self.wrong.push(format!("I2: {rel} is not as before, and not named: {said}"));
            }
            if (open && new || rest && seen && !old) && !named.contains(rel) {
                self.wrong.push(format!("I2: {rel} is not as before, and nobody says so of what is not ended: {said}"));
            }
            // I1 and I1b.
            if !self.was_there(rel) {
                continue;
            }
            let backup = rel == Z || self.c.backup == Backup::Good;
            let (in_target, in_old) = (self.c.target == Old, self.c.old == Old);
            let had = backup || self.c.sub == Sub::There && (in_target || in_old) || self.c.sub == Sub::Another && in_target;
            if had && !old && !old_at.contains(rel) {
                self.wrong.push(format!("I1: nobody says where the old {rel} is: {said}"));
            }
            if had && lost.contains(rel) {
                self.wrong.push(format!("I1: {rel} is said to be lost: {said}"));
            }
            if !had && !old && !old_at.contains(rel) && !lost.contains(rel) {
                self.wrong.push(format!("I1b: the loss of {rel} is not told: {said}"));
            }
        }
    }
}

fn found_is_users(found: &Found) -> bool {
    matches!(found, Found::File(bytes) if bytes.starts_with(b"users"))
}

/// Sentences that say nothing of what is in a file.
const FIXED: &[&str] = &[
    "已写回你的文件夹",
    "不想要的话，可以在这里撤销这次写回",
    "请在恢复区点“写回文件夹”再试",
    "写回中途出了问题，没有做完，过程都记下来了",
    "程序会先把没做完的接着理好",
    "重启本软件时也会",
    "不想要这次的成果，就结束这一轮，程序会先把已经写进去的恢复成写回之前的内容",
    "请关掉正在用这些文件的程序",
    "系统报的是",
    "没有读写权限的，请先加上权限",
    "磁盘报错",
    "程序数据所在的磁盘报错",
    "请先看看那个磁盘满没满、有没有别的问题",
    "请把它放回原来的位置",
    "实在找不回来，可以在原处新建一个同名的空文件夹",
    "这一轮已经取消，写回停在了半路",
    "这一轮不再继续了，写回停在了半路",
    "下次派工、刷新文件夹、写回、撤销或重启程序时，会先把写进去的恢复成写回之前的内容",
    "上一次写回或撤销停在半路，还没收拾完",
    "请再试一次",
    "然后再试一次",
    "请先给这个磁盘做一次“检查错误”，再自己删",
    "如果是你自己删的，可以再删一次",
    "请先看一眼有没有你要的内容，断电或拔过盘的还要先给磁盘做一次“检查错误”，再自己删",
];

/// The benches of all these tests together: no more than there are processors, and none left behind.
struct Pool {
    free: Vec<Bench>,
    out: usize,
    tests: usize,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { free: Vec::new(), out: 0, tests: 0 });
static BACK: Condvar = Condvar::new();

fn on_a_bench<T>(most: usize, work: impl FnOnce(&Bench) -> T) -> T {
    let mut pool = BACK.wait_while(POOL.lock().unwrap(), |pool| pool.out >= most).unwrap();
    pool.out += 1;
    let bench = pool.free.pop();
    drop(pool);
    let bench = bench.unwrap_or_else(Bench::new);
    let done = work(&bench);
    let mut pool = POOL.lock().unwrap();
    pool.out -= 1;
    pool.free.push(bench);
    BACK.notify_one();
    done
}

fn hold(kind: OpKind, by_rename: bool, state: JournalState) {
    let all = combos(kind, by_rename, state);
    let (next, wrong, unasked, begun) = (AtomicUsize::new(0), Mutex::new(Vec::new()), Mutex::new(Vec::new()), std::time::Instant::now());
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 16));
    POOL.lock().unwrap().tests += 1;
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                // Nobody pulls the plug here.
                journal::NO_SYNC.set(true);
                while let Some(combo) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let (found, unasked_here) = on_a_bench(workers, |bench| {
                        forget();
                        let found = bench.run(combo).0;
                        let found = (!found.is_empty()).then(|| (format!("{combo:?}"), found, bench.evidence(begun.elapsed())));
                        let bench_name = bench.base.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        let unasked_here: Vec<String> = take_unasked()
                            .into_iter()
                            .map(|one| format!("{:.1?} after the start, in {bench_name} ({combo:?}): {one}", begun.elapsed()))
                            .collect();
                        (found, unasked_here)
                    });
                    wrong.lock().unwrap().extend(found);
                    unasked.lock().unwrap().extend(unasked_here);
                }
            });
        }
    });
    let mut pool = POOL.lock().unwrap();
    pool.tests -= 1;
    let done = if pool.tests == 0 { std::mem::take(&mut pool.free) } else { Vec::new() };
    drop(pool);
    drop(done);
    let wrong = wrong.into_inner().unwrap();
    let unasked = unasked.into_inner().unwrap();
    println!(
        "small model {kind:?} by_rename={by_rename} {state:?}: {} combinations, {} wrong, {} unasked, {:?}",
        all.len(),
        wrong.len(),
        unasked.len(),
        begun.elapsed()
    );
    assert!(wrong.is_empty(), "{} of {} combinations are wrong:\n{}", wrong.len(), all.len(), report(&wrong));
    assert!(
        unasked.is_empty(),
        "{} unasked system refusals during {} combinations (first 20):\n{}",
        unasked.len(),
        all.len(),
        unasked.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
}

macro_rules! shards {
    ($($name:ident: $kind:ident, $by_rename:literal, $state:ident;)*) => {
        $(#[test]
        fn $name() {
            hold(OpKind::$kind, $by_rename, JournalState::$state);
        })*
    };
}

shards! {
    a_change_that_was_going_on: Modify, false, Prepared;
    a_change_that_was_being_taken_back: Modify, false, RollingBack;
    a_change_without_hard_links_that_was_going_on: Modify, true, Prepared;
    a_change_without_hard_links_that_was_being_taken_back: Modify, true, RollingBack;
    a_deletion_that_was_going_on: Delete, false, Prepared;
    a_deletion_that_was_being_taken_back: Delete, false, RollingBack;
    a_deletion_without_hard_links_that_was_going_on: Delete, true, Prepared;
    a_deletion_without_hard_links_that_was_being_taken_back: Delete, true, RollingBack;
    a_new_file_that_was_going_on: Add, false, Prepared;
    a_new_file_that_was_being_taken_back: Add, false, RollingBack;
    a_new_file_without_hard_links_that_was_going_on: Add, true, Prepared;
    a_new_file_without_hard_links_that_was_being_taken_back: Add, true, RollingBack;
}

// Word for word what the acceptance of L5b-R3 found wrong: what is there afterwards, and what is said.
#[test]
fn what_is_said_is_what_is_there() {
    let bench = Bench::new();
    let stage = |status, phase| Stage { state: JournalState::Prepared, status, phase, dir: Direction::Forward, both: false };
    let base = Combo {
        kind: OpKind::Modify,
        by_rename: true,
        stage: stage(OpStatus::Pending, Phase::M2),
        sub: Sub::There,
        target: New,
        tmp: New,
        old: Old,
        backup: Backup::Good,
        other_changed: false,
        wanted: false,
    };
    let backup = bench.place.history(ID).join("pre").join("0");
    let backup = backup.display();
    let over = "这一轮不再继续了，写回停在了半路：除了下面点名的文件，已经写进去的，内容都恢复成写回之前的了（内容以外的，如修改时间、单独设的访问规则、附加数据流或扩展属性、压缩标记，不一定还在），没有写回。";
    // The member's version made room, and may share its data with the other name.
    let twin = format!(
        "断电或拔盘留下了这些临时文件，它们可能和你的文件共用磁盘上的同一份数据，所以没有删：sub/{TMP}、sub/{RTMP}。请先给这个磁盘做一次“检查错误”，再自己删。"
    );
    let anew = "这些文件中途不见了，已经用动手之前的备份恢复成原来的内容，那一刻刚存的改动可能不在里面：sub/a.txt。如果是你自己删的，可以再删一次。";
    let along = format!("如果你把文件所在的文件夹挪走过，写回之前的那份可能也在被挪走的文件夹里：“sub/a.txt”的叫“{ASIDE}”。");
    let stray = format!(
        "如果你把文件所在的文件夹挪走过，里面可能还留着程序的临时文件：sub/{TMP}、sub/{RTMP}。请先看一眼有没有你要的内容，断电或拔过盘的还要先给磁盘做一次“检查错误”，再自己删。"
    );
    for (what, combo, told, there) in [
        ("a cut that left two names", base, format!("{over}{twin}"), Old),
        (
            "written, and the folder made anew",
            Combo { stage: stage(OpStatus::Done, Phase::M4), sub: Sub::Another, target: Nothing, tmp: Nothing, old: Nothing, ..base },
            format!("{over}{anew}"),
            Old,
        ),
        (
            "another folder with a file of the same name",
            Combo { sub: Sub::Another, target: Users, tmp: Nothing, old: Nothing, ..base },
            format!(
                "{over}这些文件你在写回过程中改过，保留了你的内容：sub/a.txt。它们写回之前的那份还在备份里，需要时可以拷回来：“sub/a.txt”的在“{backup}”。{along}{stray}"
            ),
            Users,
        ),
    ] {
        let (wrong, said) = bench.run(&combo);
        assert_eq!((wrong, said), (Vec::new(), vec![told]), "{what}");
        let left = bench.there.borrow().get("root/sub/a.txt").cloned();
        let bytes: &[u8] = if there == Old { OLD } else { b"users target" };
        assert_eq!(left, Some(Found::File(bytes.to_vec())), "{what}");
    }
    // The folder was moved, and a link to it is in its place: nothing is touched, and the folder is named.
    let before = bench.set_up(&Combo { sub: Sub::LinkBack, ..base });
    let (wrong, said) = bench.run(&Combo { sub: Sub::LinkBack, ..base });
    assert!(wrong.is_empty() && *bench.there.borrow() == before, "{wrong:?}");
    let open = bench.place.journal().join(ID).join("pre").join("0");
    for named in
        ["子文件夹“sub”不在原来的位置了", "这些文件跟着它不见了，还没恢复：sub/a.txt。", &format!("“sub/a.txt”的在“{}”", open.display())]
    {
        assert!(said[0].contains(named) && !said[0].contains("保留了你的内容") && !said[0].contains("都恢复"), "{}", said[0]);
    }
}

// The judge itself: a journal that was closed over something that is not as before is not let pass.
#[test]
fn a_journal_that_was_closed_too_early_is_noticed() {
    let stage = |state, status, phase| Stage { state, status, phase, dir: Direction::Forward, both: false };
    let base = Combo {
        kind: OpKind::Modify,
        by_rename: false,
        stage: stage(JournalState::RollingBack, OpStatus::Done, Phase::M4),
        sub: Sub::There,
        target: New,
        tmp: Nothing,
        old: Nothing,
        backup: Backup::Good,
        other_changed: false,
        wanted: true,
    };
    let file = |bytes: &[u8]| Some(Found::File(bytes.to_vec()));
    for (what, c, a, forward, said) in [
        ("the member's, taken back", base, file(NEW), false, "I4: closed with sub/a.txt"),
        ("gone, taken back", base, None, false, "I4: closed with sub/a.txt"),
        ("the old one, carried through", base, file(OLD), true, "I4: closed with sub/a.txt"),
        ("carried through for nobody", Combo { wanted: false, ..base }, file(NEW), true, "carried through though nobody wants it"),
        ("out of sight", Combo { sub: Sub::Gone, ..base }, None, false, "I4: closed with sub/a.txt"),
    ] {
        let z = Found::File(if forward { b"new z".to_vec() } else { b"old z".to_vec() });
        let mut now: BTreeMap<String, Found> = [(Z.to_string(), z)].into();
        now.extend(a.map(|found| (A.to_string(), found)));
        let mut scene = Scene { c: &c, root: Path::new("nowhere"), now, wrong: Vec::new(), forward };
        scene.files(&BTreeMap::new(), false, Path::new("nowhere"));
        assert!(scene.wrong.iter().any(|wrong| wrong.starts_with(said)), "{what}: {:?}", scene.wrong);
    }
}

#[path = "small_model_fault_tests.rs"]
mod faults;

#[cfg(target_os = "macos")]
#[path = "macos_rename_diag_tests.rs"]
mod macos_rename_diag;
