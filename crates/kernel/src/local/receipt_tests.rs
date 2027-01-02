//! What the user is told after any number of tries, against what was really done to their folder. The program is
//! watched from the outside: whatever changes in the folder while the user does nothing was done by it.

use std::sync::{Arc, Mutex};

use super::*;
use crate::local::registry::Status;
use crate::local::settle::after;
use crate::local::writeback::{CrashPoint, PathHook, TMP_PREFIX, TestHooks};
use crate::util::{TestDir, test_dir};

/// What the member wants: the content before and after. In the order they are written.
const FILES: [(&str, Option<&str>, Option<&str>); 6] = [
    ("a.txt", Some("old a"), Some("new a")),
    ("d1/b.txt", Some("old b"), Some("new b")),
    ("d1/m.txt", None, Some("new m")),
    ("d2/c.txt", Some("old c"), None),
    ("d2/e.txt", Some("old e"), Some("new e")),
    ("d3/n.txt", None, Some("new n")),
];
const FOLDERS: [&str; 3] = ["d1", "d2", "d3"];

type Tree = BTreeMap<String, Option<Vec<u8>>>;

/// Every file under `dir` with its content, and every folder.
fn tree(dir: &Path) -> Tree {
    fn walk(base: &Path, dir: &Path, out: &mut Tree) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                out.insert(rel, None);
                walk(base, &path, out);
            } else {
                out.insert(rel, Some(fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Tree::new();
    walk(dir, dir, &mut out);
    out
}

fn is_temp(rel: &str) -> bool {
    rel.rsplit('/').next().unwrap().starts_with(TMP_PREFIX)
}

/// The user, who does things while the program is at work, and sees what it does.
struct User {
    root: PathBuf,
    /// Where the folders go that they take away.
    away: PathBuf,
    seed: u64,
    /// How many things they still do.
    acts: usize,
    taken: Vec<(String, PathBuf)>,
    last: Tree,
    /// The files that the program changed, made or removed in any try, with what it left there the last time.
    touched: BTreeMap<String, Option<Vec<u8>>>,
    /// The folders it made.
    made: BTreeSet<String>,
    log: Vec<String>,
}

impl User {
    fn pick(&mut self, below: usize) -> usize {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.seed >> 33) as usize % below
    }

    /// What changed since the last look was the program.
    fn look(&mut self) {
        let now = tree(&self.root);
        let all: BTreeSet<&String> = now.keys().chain(self.last.keys()).collect();
        for rel in all.into_iter().filter(|rel| !is_temp(rel) && now.get(*rel) != self.last.get(*rel)) {
            let folder = now.get(rel) == Some(&None);
            self.log.push(format!("program: {rel} is {:?}", now.get(rel).map(|b| b.as_deref().map(String::from_utf8_lossy))));
            if !now.contains_key(rel) {
                // Taken back: one of that name that comes later is the user's.
                self.made.remove(rel);
            }
            if folder {
                self.made.insert(rel.clone());
            } else if self.last.get(rel) != Some(&None) {
                self.touched.insert(rel.clone(), now.get(rel).cloned().flatten());
            }
        }
        self.last = now;
    }

    fn act(&mut self) {
        let (file, _, _) = FILES[self.pick(FILES.len())];
        let dir = FOLDERS[self.pick(FOLDERS.len())];
        let (path, at) = (target(&self.root, file), self.root.join(dir));
        let n = self.log.len();
        let done = match self.pick(8) {
            0..=2 => fs::remove_file(&path).map(|()| format!("deletes {file}")),
            3 if path.parent().unwrap().is_dir() => fs::write(&path, format!("users {n}")).map(|()| format!("saves {file}")),
            4 | 5 if at.is_dir() => {
                let to = self.away.join(format!("{n}-{dir}"));
                fs::rename(&at, &to).map(|()| {
                    self.taken.push((dir.into(), to));
                    self.made.remove(dir);
                    format!("takes {dir} away")
                })
            }
            6 if at.is_dir() => fs::write(at.join(format!("users-{n}")), "users").map(|()| format!("puts something into {dir}")),
            6 => fs::create_dir(&at).map(|()| format!("makes {dir}")),
            _ => return self.bring_back(),
        };
        if let Ok(what) = done {
            self.log.push(format!("user {what}"));
        }
    }

    fn bring_back(&mut self) {
        if let Some((dir, from)) = self.taken.pop() {
            if !self.root.join(&dir).exists() && fs::rename(&from, self.root.join(&dir)).is_ok() {
                self.log.push(format!("user brings {dir} back"));
            } else {
                self.taken.insert(0, (dir, from));
            }
        }
    }

    /// Between two steps of the program.
    fn step(&mut self) {
        self.look();
        if self.acts > 0 && self.pick(5) == 0 {
            self.acts -= 1;
            self.act();
            self.last = tree(&self.root);
        }
    }
}

struct Scene {
    _base: TestDir,
    place: Place,
    blobs: BTreeMap<String, PathBuf>,
    user: Arc<Mutex<User>>,
}

fn blob(text: &str) -> (u32, String) {
    (MODE_FILE, journal::blob_id_bytes(text.as_bytes()))
}

impl Scene {
    fn new(seed: u64) -> Scene {
        let base = test_dir("receipt");
        let (root, away) = (base.join("root"), base.join("away"));
        for dir in ["root/d1", "root/d2", "away", "data/journal", "blobs"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        let mut blobs = BTreeMap::new();
        for (rel, before, after) in FILES {
            if let Some(text) = before {
                fs::write(target(&root, rel), text).unwrap();
            }
            if let Some(text) = after {
                let id = blob(text).1;
                fs::write(base.join("blobs").join(&id), text).unwrap();
                blobs.insert(id.clone(), base.join("blobs").join(id));
            }
        }
        fs::write(root.join("d2/keep.txt"), "users").unwrap();
        let project = LocalProject {
            id: "receipt".into(),
            root_path: root.clone(),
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
        let user = User {
            last: tree(&root),
            root,
            away,
            seed,
            acts: 0,
            taken: Vec::new(),
            touched: BTreeMap::new(),
            made: BTreeSet::new(),
            log: Vec::new(),
        };
        Scene { _base: base, place, blobs, user: Arc::new(Mutex::new(user)) }
    }

    fn root(&self) -> &Path {
        &self.place.project.root_path
    }

    fn hooks(&self, hooks: TestHooks) {
        FAULTS.lock().unwrap().insert(self.root().to_path_buf(), hooks);
    }

    /// The user is there at every step.
    fn watched(&self, no_hard_links: bool, crash: Option<CrashPoint>) -> TestHooks {
        let user = self.user.clone();
        let step: Option<PathHook> = Some(Arc::new(move |_, _| user.lock().unwrap().step()));
        TestHooks {
            crash,
            no_hard_links,
            before_look: step.clone(),
            before_op: step.clone(),
            before_move_aside: step.clone(),
            before_revert_move: step.clone(),
            before_verify: step.clone(),
            before_place: step,
            ..Default::default()
        }
    }

    /// One click, as `landed` and `write` do it: the tries of it, with what `record` has to tell already.
    fn click(&self, record: &Value) -> Value {
        let mut before = Theirs::of(record);
        if ["writing", "unfinished"].contains(&text(record, "state")) {
            before.add(self.place.theirs(text(record, "id")));
        }
        let recorded = |(rel, before, after): (&str, Option<&str>, Option<&str>)| Recorded {
            rel: rel.into(),
            before: before.map(blob),
            after: after.map(blob),
        };
        let mut changes: Vec<Recorded> = FILES.into_iter().map(recorded).collect();
        changes.retain(|c| !already_there(self.root(), c));
        let folders = |all: &[&str]| all.iter().map(|dir| dir.to_string()).collect::<BTreeSet<_>>();
        let plan = Plan {
            changes,
            all_changes: Vec::new(),
            contents: self.blobs.clone(),
            folders_before: folders(&["d1", "d2"]),
            folders_after: folders(&["d1", "d2", "d3"]),
            mine: Mine::new(),
            keep_mine: Vec::new(),
        };
        let plan = Arc::new(plan);
        let done = summary(&plan.changes);
        let mut tries = Tries { plan: plan.clone(), done, record: waiting("writing", String::new()), before, count: 0 };
        loop {
            let id = tries.begin(&self.place);
            let came = carry_out(&crate::local::recognize::Recognized::unasked(), &id, &self.place, &plan);
            self.user.lock().unwrap().look();
            let Some(end) = tries.end(&self.place, Ok(came)) else { continue };
            return match end {
                Ok(()) => {
                    let mut record = tries.record;
                    tell(&mut record, &self.place.theirs(&id));
                    if !plan.changes.is_empty() {
                        self.place.file(&id).unwrap();
                    }
                    written(record, false)
                }
                Err(record) => record,
            };
        }
    }

    /// A start of the program, or the end of the run.
    fn settle(&self, record: Value, wanted: bool) -> Value {
        let id = text(&record, "id").to_string();
        let ids = if wanted { [id.clone()].into() } else { HashSet::new() };
        let fates = settle_journals(&self.place, &ids).unwrap();
        self.user.lock().unwrap().look();
        after(record, fates.get(&id), !wanted)
    }

    /// Every way in which `record` keeps something back.
    fn wrong(&self, record: &Value) -> Vec<String> {
        let user = self.user.lock().unwrap();
        let said = text(record, "message");
        let mut wrong = Vec::new();
        if said.contains("保持原样") && !user.touched.is_empty() {
            wrong.push("the folder is said to be as it was".into());
        }
        if fs::read_dir(self.place.journal()).unwrap().next().is_some() {
            // The rest is told when it is over.
            return wrong;
        }
        let theirs = Theirs::of(record);
        let named: BTreeSet<&String> = [&theirs.kept, &theirs.lost, &theirs.from_backup, &theirs.back]
            .into_iter()
            .flatten()
            .chain(theirs.rescued.iter().map(|(rel, _)| rel))
            .chain(theirs.notes.iter().map(|note| &note.rel))
            .collect();
        let written = record["state"] == "written";
        let now = tree(&user.root);
        for (rel, last) in &user.touched {
            let wants = FILES.iter().find(|(path, ..)| path == rel).and_then(|(.., after)| after.map(|text| text.as_bytes().to_vec()));
            // Counted among the written ones, whatever the user did to it after that.
            if written && *last == wants {
                continue;
            }
            let back =
                theirs.back.contains(rel) && (said.contains("内容都恢复成写回之前的了") || said.contains("又都退回到写回之前的状态了："));
            if !named.contains(rel) || !said.contains(rel.as_str()) && !back {
                wrong.push(format!("{rel} was touched, and is not named"));
            }
        }
        for dir in user.made.iter().filter(|dir| !written && now.contains_key(*dir)) {
            if !theirs.notes.iter().any(|note| note.about == About::Folder && note.rel == *dir) || !said.contains(dir.as_str()) {
                wrong.push(format!("the folder {dir} was made, and is not named"));
            }
        }
        for rel in now.keys().chain(tree(&user.away).keys()).filter(|rel| is_temp(rel)) {
            if !said.contains(rel.rsplit('/').next().unwrap()) {
                wrong.push(format!("{rel} is left, and not named"));
            }
        }
        wrong
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        FAULTS.lock().unwrap().remove(self.root());
    }
}

/// The user does up to four things, at any step of up to four tries, starts and ends of the run. Returns how much
/// was told of, and everything that was not.
fn go(seed: u64) -> (usize, Option<String>) {
    let scene = Scene::new(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let pick = |below| scene.user.lock().unwrap().pick(below);
    let no_hard_links = pick(2) == 0;
    scene.user.lock().unwrap().acts = 1 + pick(4);
    let mut record = json!({ "state": "", "message": "" });
    for round in 0..4 {
        let op = pick(FILES.len());
        let points = [CrashPoint::AfterStaged(op), CrashPoint::AfterMovedAside(op), CrashPoint::AfterPlaced(op), CrashPoint::AfterOp(op)];
        let crash = if round < 3 && pick(3) == 0 { Some(points[pick(points.len())]) } else { None };
        scene.hooks(scene.watched(no_hard_links, crash));
        let open = ["writing", "unfinished"].contains(&text(&record, "state"));
        let what = if open && round > 0 { pick(4) } else { 3 };
        record = if open {
            // What is open is always ended first.
            scene.settle(record, what != 0)
        } else {
            scene.click(&record)
        };
        let mut user = scene.user.lock().unwrap();
        user.log.push(format!("{round}: crash {crash:?}, {}: {}", record["state"], text(&record, "message")));
        if user.acts == 0 || round == 2 {
            user.bring_back();
            user.last = tree(&user.root);
        }
        drop(user);
        let wrong = scene.wrong(&record);
        if !wrong.is_empty() {
            let user = scene.user.lock().unwrap();
            return (0, Some(format!("seed {seed}, no hard links {no_hard_links}: {wrong:?}\n  {}", user.log.join("\n  "))));
        }
        if record["state"] == "written" {
            break;
        }
    }
    let touched = scene.user.lock().unwrap().touched.len();
    (touched, None)
}

// The user deletes, changes and moves things between any two steps. Whatever the program did to a file in any of
// its tries is told by the last of them, and only if it did nothing the folder is said to be as it was.
#[test]
fn whatever_was_done_in_any_try_is_told_by_the_last() {
    let most = std::env::var("RECEIPT_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(600);
    let (next, wrong) = (std::sync::atomic::AtomicU64::new(0), Mutex::new(Vec::new()));
    let touched = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8)) {
            scope.spawn(|| {
                journal::NO_SYNC.set(true);
                loop {
                    let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed >= most {
                        break;
                    }
                    let (n, found) = go(seed);
                    touched.fetch_add(usize::from(n > 0), std::sync::atomic::Ordering::Relaxed);
                    wrong.lock().unwrap().extend(found);
                }
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    println!("receipts: {most} sequences, {} with something touched, {} wrong", touched.into_inner(), wrong.len());
    assert!(wrong.is_empty(), "{} of {most} are wrong:\n{}", wrong.len(), wrong.iter().take(6).cloned().collect::<Vec<_>>().join("\n"));
}

/// `act` once, when it is the turn of the op number `at`.
fn once(at: usize, act: impl Fn() + Send + Sync + 'static) -> Option<PathHook> {
    let done = Mutex::new(false);
    Some(Arc::new(move |k, _| {
        let mut done = done.lock().unwrap();
        if k == at && !std::mem::replace(&mut *done, true) {
            act();
        }
    }))
}

// Word for word what the acceptance of L5b-R5 found: the first try put back a file that the user had deleted,
// and the second one said that the folder was as it was.
#[test]
fn a_second_try_does_not_forget_what_the_first_one_did() {
    for no_hard_links in [false, true] {
        for deleted in [true, false] {
            let scene = Scene::new(1);
            let (root, away) = (scene.root().to_path_buf(), scene.place.base.join("d1"));
            let act = {
                let root = root.clone();
                move || {
                    if deleted {
                        fs::remove_file(root.join("a.txt")).unwrap();
                    }
                    fs::rename(root.join("d1"), &away).unwrap();
                }
            };
            scene.hooks(TestHooks { no_hard_links, before_op: once(1, act), ..Default::default() });
            let record = scene.click(&json!({ "state": "", "message": "" }));
            let said = text(&record, "message");
            assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "old a");
            assert!(!said.contains("保持原样"), "{said}");
            assert!(said.starts_with("没有写回。除了下面点名的文件，已经写进去的，内容都恢复成写回之前的了"), "{said}");
            assert!(said.contains("没有动过，现在不在原来的位置：d1/b.txt。"), "{said}");
            if deleted {
                // Not tried again: that could write over a file that the user is asked to look at.
                assert_eq!((&record["state"], &record["fromBackup"]), (&json!("failed"), &json!(["a.txt"])), "{record}");
                assert!(
                    said.contains(
                        "已经用动手之前的备份恢复成原来的内容，那一刻刚存的改动可能不在里面：a.txt。如果是你自己删的，可以再删一次。"
                    ),
                    "{said}"
                );
            } else {
                // Tried again: nothing has to be looked at before. What the first try did is told with it.
                assert_eq!((&record["state"], &record["putBack"]), (&json!("conflict"), &json!(["a.txt"])), "{record}");
                assert!(
                    said.contains("内容都恢复成写回之前的了：a.txt（内容以外的，")
                        && said.contains("成员要改的这些文件，现在不能直接写：\n- d1/b.txt："),
                    "{said}"
                );
            }
            assert!(shown(&record).get("putBack").is_none(), "the contract knows no such field");
            // Neither does a later click, whatever it comes to.
            scene.hooks(TestHooks { no_hard_links, ..Default::default() });
            let later = scene.click(&record);
            let said = text(&later, "message");
            assert!(said.contains("a.txt") && !said.contains("保持原样"), "{said}");
        }
    }
}

// Right in the middle of a step, with the program still at work: the user deletes a file that has just been written,
// puts another folder in the place of one with a temporary file in it, or puts something into a folder that was just made.
#[test]
fn what_the_user_does_in_the_middle_of_a_step_is_told_with_its_names() {
    for no_hard_links in [false, true] {
        let scene = Scene::new(1);
        let path = target(scene.root(), "d1/b.txt");
        let delete = once(1, move || fs::remove_file(&path).unwrap());
        scene.hooks(TestHooks { no_hard_links, before_verify: delete, ..Default::default() });
        let record = scene.click(&json!({ "state": "", "message": "" }));
        assert_eq!(fs::read_to_string(target(scene.root(), "d1/b.txt")).unwrap(), "old b", "{record}");
        assert_eq!(record["fromBackup"], json!(["d1/b.txt"]), "{record}");
        assert_eq!(scene.wrong(&record), Vec::<String>::new());

        let scene = Scene::new(1);
        let (from, to) = (scene.root().join("d1"), scene.user.lock().unwrap().away.join("d1"));
        let (dir, away) = (from.clone(), to.clone());
        let swap = once(1, move || {
            fs::rename(&dir, &away).unwrap();
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("b.txt"), "users").unwrap();
        });
        scene.hooks(TestHooks { no_hard_links, before_move_aside: swap, ..Default::default() });
        let record = scene.click(&json!({ "state": "", "message": "" }));
        let temps: Vec<String> = tree(&to).into_keys().filter(|rel| is_temp(rel)).collect();
        assert_eq!((temps.len(), &record["kept"]), (1, &json!(["d1/b.txt"])), "{temps:?} {record}");
        assert_eq!(fs::read_to_string(from.join("b.txt")).unwrap(), "users");
        assert!(text(&record, "message").contains(&format!("程序的临时文件：d1/{}。", temps[0])), "{record}");
        assert_eq!(scene.wrong(&record), Vec::<String>::new());

        let scene = Scene::new(1);
        let new = scene.root().join("d3");
        let put = once(5, move || {
            fs::write(new.join("users"), "users").unwrap();
            fs::write(new.join("n.txt"), "users").unwrap();
        });
        scene.hooks(TestHooks { no_hard_links, before_place: put, ..Default::default() });
        let record = scene.click(&json!({ "state": "", "message": "" }));
        assert!(text(&record, "message").contains("这些文件夹是写回时新建的，里面有别的内容，留着没删：d3。"), "{record}");
    }
}

// The folder of a file that is to be deleted is taken away right after the file was set aside in it. The file is made
// anew from the backup, now or by the next start, and it is told where the one from before is.
#[test]
fn a_deleted_file_that_went_with_its_folder_is_told_when_it_is_there_again() {
    for no_hard_links in [false, true] {
        for crash in [None, Some(CrashPoint::InRollbackAfter(2)), Some(CrashPoint::InRollbackAfter(0))] {
            let scene = Scene::new(1);
            let (dir, away) = (scene.root().join("d2"), scene.user.lock().unwrap().away.join("d2"));
            let to = away.clone();
            let swap = once(3, move || {
                fs::rename(&dir, &to).unwrap();
                fs::create_dir(&dir).unwrap();
            });
            scene.hooks(TestHooks { no_hard_links, crash, before_verify: swap, ..Default::default() });
            let mut record = scene.click(&json!({ "state": "", "message": "" }));
            scene.hooks(TestHooks { no_hard_links, ..Default::default() });
            if record["state"] == "unfinished" {
                record = scene.settle(record, true);
            }
            let label = format!("no links {no_hard_links} {crash:?}: {record}");
            assert_eq!(fs::read_to_string(target(scene.root(), "d2/c.txt")).unwrap(), "old c", "{label}");
            let old = tree(&away).into_keys().find(|rel| rel.ends_with(".old")).unwrap();
            let old = old.rsplit('/').next().unwrap();
            assert!(text(&record, "message").contains(&format!("“d2/c.txt”的叫“{old}”")), "{label}");
        }
    }
}

// Nothing was touched: then it is said, and it is so.
#[test]
fn a_folder_that_was_not_touched_is_said_to_be_as_it_was() {
    let scene = Scene::new(1);
    fs::write(scene.root().join("d2/e.txt"), "users").unwrap();
    let before = tree(scene.root());
    let record = scene.click(&json!({ "state": "", "message": "" }));
    assert!(text(&record, "message").starts_with("没有写回，你的文件夹保持原样。"), "{record}");
    assert_eq!(tree(scene.root()), before);
}

/// What is where the folder was when it is looked at again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Then {
    Gone,
    Empty,
    /// A folder with a file of the user's under the same name.
    Theirs,
}

// The program stops at any step, on the way there or back, and then the folder of the file is taken away with all
// that is in it. When it is over, every name of ours that is in that folder is told.
#[test]
fn what_was_in_a_folder_that_is_taken_away_is_told() {
    journal::NO_SYNC.set(true);
    let (mut runs, mut seen, mut wrong) = (0, 0, Vec::new());
    for (op, (rel, was, will)) in FILES.into_iter().enumerate().skip(1).take(FILES.len() - 2) {
        for back in [false, true] {
            for at in 0..6 {
                let point = [
                    CrashPoint::AfterStaged(op),
                    CrashPoint::AfterMovedAside(op),
                    CrashPoint::AfterPlaced(op),
                    CrashPoint::InRevert(op),
                    CrashPoint::BeforePutBack(op),
                    CrashPoint::AfterOp(op),
                ][at];
                for no_hard_links in [false, true] {
                    for new in [Then::Gone, Then::Empty, Then::Theirs] {
                        for wanted in [true, false] {
                            let scene = Scene::new(1);
                            // The user saves right before the file is set aside: only then it is put back.
                            let reverts = matches!(point, CrashPoint::InRevert(_) | CrashPoint::BeforePutBack(_));
                            let path = target(scene.root(), rel);
                            let save = move || fs::write(&path, "users first").unwrap();
                            let crash = |point| TestHooks {
                                crash: Some(point),
                                no_hard_links,
                                before_move_aside: if reverts { once(op, save.clone()) } else { None },
                                ..Default::default()
                            };
                            let mut record = json!({ "state": "", "message": "" });
                            if back {
                                scene.hooks(TestHooks { crash: Some(CrashPoint::BeforeFinish), no_hard_links, ..Default::default() });
                                record = scene.click(&record);
                                scene.hooks(crash(point));
                                record = scene.settle(record, false);
                            } else {
                                scene.hooks(crash(point));
                                record = scene.click(&record);
                            }
                            if record["state"] != "unfinished" {
                                continue; // The step is none of this kind of change.
                            }
                            runs += 1;
                            let dir = rel.split_once('/').unwrap().0;
                            let (from, to) = (scene.root().join(dir), scene.user.lock().unwrap().away.join(dir));
                            fs::rename(&from, &to).unwrap();
                            if new != Then::Gone {
                                fs::create_dir(&from).unwrap();
                            }
                            if new == Then::Theirs {
                                fs::write(target(scene.root(), rel), "users").unwrap();
                            }
                            scene.user.lock().unwrap().last = tree(scene.root());
                            scene.hooks(TestHooks { no_hard_links, ..Default::default() });
                            record = scene.settle(record, wanted);
                            if new == Then::Gone && text(&record, "state") == "unfinished" {
                                // It waits for the folder: the user makes a new one, as they are told.
                                fs::create_dir(&from).unwrap();
                                scene.user.lock().unwrap().last = tree(scene.root());
                                record = scene.settle(record, wanted);
                            }
                            let label = format!("{rel} back {back} {point:?} no links {no_hard_links} {new:?} wanted {wanted}");
                            let temps: Vec<String> = tree(&to).into_keys().filter(|rel| is_temp(rel)).collect();
                            seen += temps.len();
                            // Its place looks as it does when nothing had been done yet: nobody can know.
                            let kind = (was.is_some(), will.is_some());
                            let like_before = new == Then::Empty
                                && match (kind, back) {
                                    ((false, true), false) => at == 0,
                                    ((false, true), true) => true,
                                    ((true, false), false) => wanted,
                                    ((true, false), true) => at == 0,
                                    _ => false,
                                };
                            let found = scene.wrong(&record);
                            if text(&record, "state") == "unfinished" {
                                wrong.push(format!("{label}: still open: {record}"));
                            } else if !found.is_empty() && !like_before {
                                wrong.push(format!("{label}: {found:?} {temps:?}: {}", text(&record, "message")));
                            }
                            // The one that was theirs is said to be that.
                            let old = temps.iter().find(|temp| temp.ends_with(".old") && !back);
                            if let Some(old) = old.filter(|_| kind.0 && !like_before)
                                && !text(&record, "message").contains(&format!("“{rel}”的叫“{old}”"))
                            {
                                wrong.push(format!("{label}: not said where theirs is: {}", text(&record, "message")));
                            }
                        }
                    }
                }
            }
        }
    }
    println!("folders taken away: {runs} runs, {seen} names in them, {} wrong", wrong.len());
    assert!(runs > 300 && seen > 300, "{runs} {seen}");
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

/// Every hook of a write-back, a recovery included.
fn at_every_step(step: PathHook, no_hard_links: bool) -> TestHooks {
    let step = Some(step);
    TestHooks {
        no_hard_links,
        before_look: step.clone(),
        before_op: step.clone(),
        before_move_aside: step.clone(),
        before_revert_move: step.clone(),
        before_verify: step.clone(),
        before_place: step,
        ..Default::default()
    }
}

/// [`Scene::settle`] by a program that is gone at the step number `dies`; `None`: that is what happened.
fn settle_and_die(scene: &Scene, record: &Value, wanted: bool, no_hard_links: bool, dies: usize) -> Option<Value> {
    struct Gone;
    let count = std::sync::atomic::AtomicUsize::new(0);
    let step: PathHook = Arc::new(move |_, _| {
        if count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == dies {
            std::panic::resume_unwind(Box::new(Gone));
        }
    });
    scene.hooks(at_every_step(step, no_hard_links));
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scene.settle(record.clone(), wanted)));
    match ended {
        Ok(record) => Some(record),
        Err(why) if why.is::<Gone>() => {
            // What it had done is seen now.
            scene.user.lock().unwrap().look();
            None
        }
        Err(why) => std::panic::resume_unwind(why),
    }
}

// The power goes twice: while it is written, and then, with other folders in the place of those that were there, at
// any step of the recovery. The next one still tells every name of ours that is in the folders taken away.
#[test]
fn what_was_in_a_folder_is_told_when_the_recovery_is_cut_off_too() {
    // The first file is in no folder.
    let points: Vec<(usize, CrashPoint)> = (1..FILES.len())
        .flat_map(|op| [CrashPoint::AfterStaged(op), CrashPoint::AfterMovedAside(op), CrashPoint::AfterPlaced(op)].map(|point| (op, point)))
        .collect();
    let mut cases = Vec::new();
    for (op, point) in points {
        for no_hard_links in [false, true] {
            // What is in the new folder makes no difference to how a file gets its name: once is enough.
            for theirs in [false, true].into_iter().filter(|theirs| !theirs || no_hard_links) {
                for wanted in [true, false] {
                    cases.push((op, point, no_hard_links, theirs, wanted));
                }
            }
        }
    }
    let (next, runs, seen) = (Default::default(), Default::default(), Default::default());
    let (next, runs, seen): (std::sync::atomic::AtomicUsize, std::sync::atomic::AtomicUsize, std::sync::atomic::AtomicUsize) =
        (next, runs, seen);
    let wrong = Mutex::new(Vec::new());
    let add = |to: &std::sync::atomic::AtomicUsize, n: usize| to.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    let one = |&(op, point, no_hard_links, theirs, wanted): &(usize, CrashPoint, bool, bool, bool)| {
        for dies in 0.. {
            let scene = Scene::new(1);
            scene.hooks(TestHooks { crash: Some(point), no_hard_links, ..Default::default() });
            let record = scene.click(&json!({ "state": "", "message": "" }));
            if record["state"] != "unfinished" {
                return; // The step is none of this kind of change.
            }
            let away = scene.user.lock().unwrap().away.clone();
            for dir in FOLDERS.iter().filter(|dir| scene.root().join(dir).is_dir()) {
                fs::rename(scene.root().join(dir), away.join(dir)).unwrap();
                fs::create_dir(scene.root().join(dir)).unwrap();
            }
            let (rel, was, will) = FILES[op];
            if theirs && rel.contains('/') && target(scene.root(), rel).parent().unwrap().is_dir() {
                fs::write(target(scene.root(), rel), "users").unwrap();
            }
            scene.user.lock().unwrap().last = tree(scene.root());
            let once = settle_and_die(&scene, &record, wanted, no_hard_links, dies);
            let died = once.is_none();
            scene.hooks(TestHooks { no_hard_links, ..Default::default() });
            let record = once.unwrap_or_else(|| scene.settle(record, wanted));
            add(&runs, 1);
            let label = format!("{rel} {point:?} no links {no_hard_links} theirs {theirs} wanted {wanted} dies {dies}");
            if text(&record, "state") == "unfinished" {
                wrong.lock().unwrap().push(format!("{label}: still open: {record}"));
            }
            let temps: Vec<String> = tree(&away).into_keys().filter(|rel| is_temp(rel)).collect();
            add(&seen, temps.len());
            // As in `what_was_in_a_folder_that_is_taken_away_is_told`: nobody can know.
            let like_before = !theirs
                && match (was.is_some(), will.is_some()) {
                    (false, true) => matches!(point, CrashPoint::AfterStaged(_)),
                    (true, false) => wanted,
                    _ => false,
                };
            let found = scene.wrong(&record);
            if !found.is_empty() && !like_before {
                wrong.lock().unwrap().push(format!("{label}: {found:?} {temps:?}: {}", text(&record, "message")));
            }
            if !died {
                return;
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8)) {
            scope.spawn(|| {
                journal::NO_SYNC.set(true);
                while let Some(case) = cases.get(add(&next, 1)) {
                    one(case);
                }
            });
        }
    });
    let (wrong, runs, seen) = (wrong.into_inner().unwrap(), runs.into_inner(), seen.into_inner());
    println!("folders taken away, cut off twice: {runs} runs, {seen} names in them, {} wrong", wrong.len());
    assert!(runs > 300 && seen > 300, "{runs} {seen}");
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

// The two empty files with which it is found out whether there are hard links go the same way, and are told too.
#[test]
fn what_tried_the_folder_out_is_told_when_the_folder_is_taken_away() {
    let mut seen = 0;
    for no_hard_links in [false, true] {
        for n in 0..FOLDERS.len() + 1 {
            for empty in [false, true] {
                let scene = Scene::new(1);
                scene.hooks(TestHooks { crash: Some(CrashPoint::AfterProbeLinked(n)), no_hard_links, ..Default::default() });
                let record = scene.click(&json!({ "state": "", "message": "" }));
                scene.hooks(TestHooks { no_hard_links, ..Default::default() });
                let there = tree(scene.root()).into_keys().find(|rel| is_temp(rel));
                let Some(dir) = there.and_then(|rel| rel.split_once('/').map(|(dir, _)| dir.to_string())) else { continue };
                let away = scene.user.lock().unwrap().away.join(&dir);
                fs::rename(scene.root().join(&dir), &away).unwrap();
                if empty {
                    fs::create_dir(scene.root().join(&dir)).unwrap();
                }
                scene.user.lock().unwrap().last = tree(scene.root());
                let record = scene.settle(record, true);
                if !empty {
                    seen += tree(&away).keys().filter(|rel| is_temp(rel)).count();
                    assert_eq!(scene.wrong(&record), Vec::<String>::new(), "{n} {no_hard_links}: {record}");
                }
                // Those of the other folders were found, and are gone.
                let strays: Vec<String> = Theirs::of(&record).notes.into_iter().map(|note| note.rel).collect();
                assert!(strays.iter().all(|rel| rel.starts_with(&format!("{dir}/"))), "{dir} {no_hard_links}: {strays:?}");
            }
        }
    }
    assert!(seen >= 4, "{seen}");
}

// What an earlier try said of a file is over once the file is written.
#[test]
fn a_file_that_is_written_after_all_is_not_told_as_left_alone() {
    let scene = Scene::new(1);
    let path = target(scene.root(), "d1/b.txt");
    let gone = path.clone();
    scene.hooks(TestHooks { before_op: once(1, move || fs::remove_file(&gone).unwrap()), ..Default::default() });
    let record = scene.click(&json!({ "state": "", "message": "" }));
    assert!(text(&record, "message").contains("没有动过，现在不在原来的位置：d1/b.txt。"), "{record}");
    fs::write(&path, "old b").unwrap();
    scene.user.lock().unwrap().last = tree(scene.root());
    scene.hooks(TestHooks::default());
    let record = scene.click(&record);
    assert_eq!((&record["state"], fs::read_to_string(&path).unwrap()), (&json!("written"), "new b".into()), "{record}");
    assert!(!text(&record, "message").contains("d1/b.txt"), "{record}");
}
