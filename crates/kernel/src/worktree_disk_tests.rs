//! What git does not say about a work tree: real repositories, looked at as for the user.

use super::super::leftovers::{Item, Report, look, tests::shut};
use super::super::tests::{db, repo};
use super::*;
use crate::util::TestDir;
use crate::worktree::{Worktrees, git};
use crate::worktree_quarantine::Quarantine;

fn sh(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").args(["-c", "protocol.file.allow=always"]).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn put(path: PathBuf, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn commit(dir: &Path) {
    sh(dir, &["add", "-A"]);
    sh(dir, &["commit", "-q", "-m", "work"]);
}

struct Place {
    ws: TestDir,
    data: TestDir,
    db: (crate::db::Db, TestDir),
}

impl Place {
    async fn new(label: &str) -> Place {
        Place { ws: repo(label).await, data: crate::util::test_dir(&format!("{label}-data")), db: db(&format!("{label}-db")) }
    }

    async fn member(&self, thread: &str) -> PathBuf {
        let trees = Worktrees::with_quarantine(&self.data, Quarantine::memory());
        trees.prepare(&self.db.0, &self.ws, "s1", thread, Some("HEAD")).await.unwrap().execution_path
    }

    /// Everything the member committed is in the candidate of its run.
    fn taken_over(&self, thread: &str) {
        sh(&self.ws, &["branch", &format!("agentoffice/run-{thread}"), &format!("agentoffice/{thread}")]);
    }
}

async fn looked(dir: &Path) -> Report {
    look(&Item { path: dir.to_path_buf(), repository: None, registration: None }).await
}

/// That it is told, as something that would be lost or that cannot be told.
async fn told(dir: &Path, why: &str) {
    let report = looked(dir).await;
    assert!(report.lost.iter().chain(&report.unclear).any(|said| said.contains(why)), "{why}: {report:?}");
}

async fn nothing(dir: &Path) {
    let report = looked(dir).await;
    assert!(report.nothing() && report.seen.is_some(), "{report:?}");
}

fn all(dir: &Path) -> Walked {
    walk(dir, &AtomicBool::new(false))
}

fn lacks(commit: &Commit, dir: &Path) -> Vec<String> {
    commit.lacks(&all(dir).all, &HashSet::new()).0
}

/// What `status` says of it, so that a test is about what git does not see.
fn silent(dir: &Path) {
    assert_eq!(
        sh(dir, &["--no-optional-locks", "status", "--porcelain", "--untracked-files=all", "--ignored", "--ignore-submodules=none"]),
        ""
    );
}

#[tokio::test]
async fn work_below_a_submodule_stays() {
    const WHY: &str = "子模块或嵌套的 git 仓库的文件夹里有东西";
    let place = Place::new("wd-sub").await;
    let lib = repo("wd-lib").await;
    sh(&place.ws, &["submodule", "--quiet", "add", &lib.to_string_lossy().replace('\\', "/"), "vendor/lib"]);
    sh(&place.ws, &["commit", "-q", "-m", "sub"]);

    let dir = place.member("files").await;
    put(dir.join("vendor/lib/new.c"), "work\n");
    silent(&dir);
    told(&dir, WHY).await;
    assert!(dir.join("vendor/lib/new.c").exists());

    let dir = place.member("folder").await;
    fs::create_dir(dir.join("vendor/lib/new")).unwrap();
    silent(&dir);
    told(&dir, WHY).await;

    let dir = place.member("initialised").await;
    sh(&dir, &["submodule", "--quiet", "update", "--init"]);
    silent(&dir);
    told(&dir, WHY).await;

    let dir = place.member("nested").await;
    put(dir.join("tool/t.c"), "work\n");
    sh(&dir.join("tool"), &["init", "-q"]);
    sh(&dir.join("tool"), &["config", "user.email", "test@example.invalid"]);
    sh(&dir.join("tool"), &["config", "user.name", "Test"]);
    commit(&dir.join("tool"));
    commit(&dir);
    place.taken_over("nested");
    silent(&dir);
    told(&dir, WHY).await;
    assert!(dir.join("tool/t.c").exists());

    // The empty folder git makes for a submodule is nothing.
    let dir = place.member("untouched").await;
    nothing(&dir).await;
}

#[tokio::test]
async fn what_git_calls_clean_is_read() {
    let place = Place::new("wd-clean").await;

    // The same size and times: git does not look into it.
    let dir = place.member("times").await;
    let file = dir.join("a.txt");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    sh(&dir, &["status"]);
    let (len, at) = (fs::read(&file).unwrap().len(), fs::metadata(&file).unwrap().modified().unwrap());
    fs::write(&file, "z".repeat(len)).unwrap();
    fs::File::options().write(true).open(&file).unwrap().set_modified(at).unwrap();
    // Where the time of the last change counts too (POSIX) git does look.
    if cfg!(windows) {
        silent(&dir);
        told(&dir, "内容和提交里的不一样：a.txt").await;
    } else {
        told(&dir, "a.txt").await;
    }

    // A filter that drops the result of the work.
    sh(&place.ws, &["config", "filter.strip.clean", "sed -e /OUT/d"]);
    for (thread, attributes, text) in
        [("filter", "*.nb filter=strip\n", "code\nOUT work\n"), ("ident", "*.nb ident\n", "code\n$Id: work $\n")]
    {
        let dir = place.member(thread).await;
        put(dir.join(".gitattributes"), attributes);
        put(dir.join("r.nb"), text);
        commit(&dir);
        place.taken_over(thread);
        silent(&dir);
        told(&dir, "没法确认它的内容别处也有：r.nb").await;
        assert_eq!(fs::read_to_string(dir.join("r.nb")).unwrap(), text);
    }

    // Files git does not name, below a folder no commit has; the folder alone is nothing.
    let dir = place.member("folder").await;
    fs::create_dir_all(dir.join("e/f")).unwrap();
    let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
    assert_eq!(lacks(&commit, &dir), Vec::<String>::new());
    fs::write(dir.join("e/f/new.txt"), "work\n").unwrap();
    assert!(lacks(&commit, &dir)[0].contains("e/f/new.txt"));
    fs::remove_file(dir.join("e/f/new.txt")).unwrap();
    nothing(&dir).await;
}

#[tokio::test]
async fn what_only_differs_in_line_ends_is_the_same() {
    let place = Place::new("wd-ends").await;
    // A commit with CRLF in it, as another system or setting made it.
    sh(&place.ws, &["config", "core.autocrlf", "false"]);
    fs::write(place.ws.join("crlf.txt"), "a\r\nb\r\n").unwrap();
    fs::write(place.ws.join("lf.txt"), "a\nb\n").unwrap();
    commit(&place.ws);
    for setting in ["false", "true"] {
        sh(&place.ws, &["config", "core.autocrlf", setting]);
        let dir = place.member(&format!("t-{setting}")).await;
        assert_eq!(fs::read(dir.join("lf.txt")).unwrap().contains(&b'\r'), setting == "true");
        nothing(&dir).await;
    }
}

#[tokio::test]
async fn a_link_the_commit_has_is_compared_by_where_it_leads() {
    let place = Place::new("wd-link").await;
    fs::write(place.ws.join("to"), "a.txt").unwrap();
    let blob = sh(&place.ws, &["hash-object", "-w", "to"]);
    fs::remove_file(place.ws.join("to")).unwrap();
    sh(&place.ws, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},link")]);
    sh(&place.ws, &["commit", "-q", "-m", "link"]);
    sh(&place.ws, &["reset", "-q", "--hard"]);
    let dir = place.member("t1").await;
    assert!(dir.join("link").symlink_metadata().is_ok());
    nothing(&dir).await;

    let dir = place.member("t2").await;
    let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
    assert_eq!(lacks(&commit, &dir), Vec::<String>::new());
    fs::remove_file(dir.join("a.txt")).unwrap();
    crate::util::dir_link(&dir.join("a.txt"), &place.ws);
    assert!(lacks(&commit, &dir)[0].contains("a.txt"), "a link where the commit has a file");
}

#[tokio::test]
async fn what_belongs_to_another_work_tree_or_only_to_this_one_stays() {
    let place = Place::new("wd-own").await;
    // A reference nobody else can see, to something that is not even a commit.
    let dir = place.member("ref").await;
    put(dir.join("a.tmp"), "work\n");
    let blob = sh(&dir, &["hash-object", "-w", "a.tmp"]);
    fs::remove_file(dir.join("a.tmp")).unwrap();
    sh(&dir, &["update-ref", "refs/worktree/x", &blob]);
    silent(&dir);
    told(&dir, "有只属于这个工作树的 git 引用：refs/worktree/x").await;
    sh(&dir, &["update-ref", "-d", "refs/worktree/x"]);
    sh(&dir, &["update-ref", "refs/worktree/y", "HEAD"]);
    told(&dir, "refs/worktree/y").await;
    sh(&dir, &["update-ref", "-d", "refs/worktree/y"]);
    sh(&dir, &["update-ref", "refs/bisect/bad", "HEAD"]);
    told(&dir, "refs/bisect/bad").await;

    // A `.git` that leads to another member's.
    let (dir, other) = (place.member("t1").await, place.member("t2").await);
    let own = fs::read(dir.join(".git")).unwrap();
    fs::copy(other.join(".git"), dir.join(".git")).unwrap();
    told(&dir, "登记属于别的文件夹").await;
    fs::write(dir.join(".git"), own).unwrap();
    nothing(&dir).await;
    assert!(git(&other, &["status"]).await.ok, "the other one is still registered");

    // Registered by a relative path.
    sh(&place.ws, &["config", "worktree.useRelativePaths", "true"]);
    let dir = place.member("relative").await;
    nothing(&dir).await;
}

#[tokio::test]
async fn a_link_that_leads_elsewhere_now_is_told() {
    let place = Place::new("wd-relink").await;
    fs::write(place.ws.join("to"), "a.txt").unwrap();
    let blob = sh(&place.ws, &["hash-object", "-w", "to"]);
    fs::remove_file(place.ws.join("to")).unwrap();
    sh(&place.ws, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},link")]);
    sh(&place.ws, &["commit", "-q", "-m", "link"]);
    sh(&place.ws, &["reset", "-q", "--hard"]);
    let dir = place.member("t1").await;
    let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
    let differs = async || commit.differs(&dir, &dir.join(".git"), &["link".to_string()]).await.unwrap();
    assert_eq!(differs().await, Vec::<String>::new());
    // Asked by itself, for `status` sees this one too.
    fs::remove_file(dir.join("link")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("b.txt", dir.join("link")).unwrap();
    #[cfg(windows)]
    fs::write(dir.join("link"), "b.txt").unwrap();
    assert_eq!(differs().await, ["内容和提交里的不一样：link"]);
}

#[tokio::test]
async fn a_walk_that_does_not_end_is_no_answer() {
    let place = Place::new("wd-late").await;
    let dir = place.member("t1").await;
    let go_on = AtomicBool::new(false);
    let late = walk_within(&dir, &go_on, Duration::ZERO);
    assert!(!late.whole && late.unclear[0].contains("逐个查看文件超时"), "{late:?}");
    assert_eq!(print(vec![late]).await, None);
    // Nobody waits any more.
    let left = walk(&dir, &AtomicBool::new(true));
    assert!(!left.whole && left.all.is_empty(), "{left:?}");
    assert!(all(&dir.join("missing")).unclear[0].contains("读不了"));
    let before = print(vec![all(&dir)]).await;
    assert!(before.is_some());
    assert_eq!(print(vec![all(&dir)]).await, before);
    fs::write(dir.join("new.txt"), "x").unwrap();
    assert_ne!(print(vec![all(&dir)]).await, before);
}

/// Whoever stops waiting for a look ends the walk too.
#[tokio::test]
async fn a_walk_stops_when_nobody_waits_for_it() {
    let (began, begun) = std::sync::mpsc::channel();
    let (ended, end) = std::sync::mpsc::channel();
    let work = aside(move |stop| {
        began.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        while !stop.load(Ordering::Relaxed) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        ended.send(stop.load(Ordering::Relaxed)).unwrap();
    });
    // Begun, and others are answered meanwhile.
    assert!(tokio::time::timeout(Duration::from_millis(200), work).await.is_err());
    begun.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(end.recv_timeout(Duration::from_secs(30)).unwrap());
}

/// By the walk alone: with git before it `status` would have said something first.
#[tokio::test]
async fn what_the_walk_cannot_read_is_told_and_links_are_not_followed() {
    let dir = crate::util::test_dir("wd-shut");
    let outside = crate::util::test_dir("wd-shut-outside");
    put(outside.join("deep/precious.txt"), "x");
    put(dir.join("open/a.txt"), "x");
    crate::util::dir_link(&dir.join("link"), &outside);
    let seen = all(&dir);
    assert_eq!(seen.all.keys().collect::<Vec<_>>(), ["link", "open", "open/a.txt"]);
    assert!(seen.unclear.is_empty() && seen.whole, "{seen:?}");

    put(dir.join("shut/work.txt"), "x");
    let closed = shut(&dir.join("shut"), true);
    let seen = all(&dir);
    // A folder without `.git`, too: that there is nothing in it was not seen.
    let report = looked(&dir.join("shut")).await;
    shut(&dir.join("shut"), false);
    if closed {
        assert!(seen.unclear.iter().any(|why| why.contains("shut")), "{seen:?}");
        assert!(!report.nothing() && report.unclear[0].contains("读不了"), "{report:?}");
    }

    // Listed, but nothing more can be told of what is in it.
    #[cfg(unix)]
    if closed {
        let mode = |bits| fs::set_permissions(dir.join("shut"), std::os::unix::fs::PermissionsExt::from_mode(bits)).unwrap();
        mode(0o600);
        let seen = all(&dir);
        mode(0o700);
        assert!(seen.all.contains_key("shut/work.txt") && seen.unclear.iter().any(|why| why.contains("shut/work.txt")), "{seen:?}");
    }

    // Of what the commit has in it nobody knows whether it is there. That is not lost for sure.
    let place = Place::new("wd-hidden").await;
    let dir_of = place.member("t1").await;
    put(dir_of.join("shut/in.txt"), "x");
    for args in [&["add", "-A"][..], &["commit", "-qm", "in"]] {
        assert!(git(&dir_of, args).await.ok, "{args:?}");
    }
    let closed = shut(&dir_of.join("shut"), true);
    let report = looked(&dir_of).await;
    shut(&dir_of.join("shut"), false);
    if closed {
        let unsure = |said: &String| said.contains("不知道还在不在：shut/in.txt");
        assert!(report.unclear.iter().any(unsure) && !report.lost.iter().any(unsure), "{report:?}");
    }

    // The registrations of a repository that cannot be listed.
    fs::write(dir.join("worktrees"), "no folder").unwrap();
    assert!(registrations(&dir, &dir.join("t1")).is_err());
    assert_eq!(registrations(&dir.join("open"), &dir.join("t1")), Ok(vec![]));
}

/// `registrations` distinguishes: missing common dir (Err), present common dir without `worktrees` (Ok([])),
/// and unreadable common dir or `worktrees` (Err).
#[test]
fn registrations_requires_a_readable_common_dir() {
    let base = crate::util::test_dir("wd-regs");
    let target = base.join("t1");

    // 1. Common dir does not exist -> Err (must not be taken for "no registrations").
    let missing = base.join("missing-common");
    let err = registrations(&missing, &target).unwrap_err();
    assert!(err.contains("找不到项目仓库的公共目录"), "{err}");

    // 2. Common dir exists and is readable, `worktrees` subdir absent -> Ok([]).
    let present = base.join("present-common");
    fs::create_dir(&present).unwrap();
    assert_eq!(registrations(&present, &target), Ok(vec![]));

    // 3. Unreadable common dir or unreadable `worktrees` -> Err.
    let not_a_dir = base.join("common-file");
    fs::write(&not_a_dir, "not a dir").unwrap();
    assert!(registrations(&not_a_dir, &target).is_err());

    let unreadable_common = base.join("shut-common");
    fs::create_dir(&unreadable_common).unwrap();
    if shut(&unreadable_common, true) {
        let res = registrations(&unreadable_common, &target);
        shut(&unreadable_common, false);
        assert!(res.is_err(), "unreadable common dir must be Err: {res:?}");
    }

    let unreadable_worktrees = base.join("shut-worktrees");
    fs::create_dir_all(unreadable_worktrees.join("worktrees")).unwrap();
    if shut(&unreadable_worktrees.join("worktrees"), true) {
        let res = registrations(&unreadable_worktrees, &target);
        shut(&unreadable_worktrees.join("worktrees"), false);
        assert!(res.is_err(), "unreadable worktrees dir must be Err: {res:?}");
    }
}

/// A repository inside is looked into like everything else, its `.git` as well.
#[tokio::test]
async fn a_git_folder_below_is_no_exception() {
    let place = Place::new("wd-below").await;
    let dir = place.member("t1").await;
    let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
    put(dir.join("tool/.git/hooks/work.sh"), "work\n");
    assert!(lacks(&commit, &dir)[0].contains("tool/.git/hooks/work.sh"));
    // A file of the commit that is not on the disk.
    fs::remove_dir_all(dir.join("tool")).unwrap();
    fs::remove_file(dir.join("a.txt")).unwrap();
    assert_eq!(lacks(&commit, &dir), ["提交里有的文件，磁盘上没有了：a.txt"]);
    // Nor can that be said of one in a folder that was not read, or when nothing was.
    let commit = Commit(std::collections::BTreeMap::from(
        ["a/b.txt", "ab.txt"].map(|name| (name.to_string(), ("100644".to_string(), "x".to_string()))),
    ));
    let unread = Stamp { is: Is::Unread, len: 0, written: None, id: [0; 3] };
    let hidden = "提交里有的文件，所在的文件夹读不了，不知道还在不在：";
    let (gone, unsure, _) = commit.lacks(&Entries::from([("a".to_string(), unread.clone())]), &HashSet::new());
    assert_eq!((gone, unsure), (vec!["提交里有的文件，磁盘上没有了：ab.txt".to_string()], Some(format!("{hidden}a/b.txt"))));
    let (gone, unsure, _) = commit.lacks(&Entries::from([(String::new(), unread)]), &HashSet::new());
    assert!(gone.is_empty() && unsure.as_ref().is_some_and(|said| said.starts_with(hidden)), "{gone:?} {unsure:?}");
    let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
    // What git named already is not told twice.
    let named = HashSet::from(["a.txt".to_string()]);
    assert_eq!(commit.lacks(&all(&dir).all, &named).0, Vec::<String>::new());
}

/// Windows takes `sub.` for `sub`, unless told otherwise. Elsewhere they are two names like any others.
#[tokio::test]
async fn a_name_is_read_as_it_is_written() {
    let place = Place::new("wd-dot").await;
    for (thread, name) in [("dot", "sub."), ("space", "sub "), ("deep", "e/sub.")] {
        let dir = place.member(thread).await;
        let raw = |name: &str| literal(&dir.join(name.replace('/', std::path::MAIN_SEPARATOR_STR)));
        fs::create_dir_all(raw(name.trim_end_matches(['.', ' ']))).unwrap();
        fs::create_dir_all(raw(name)).unwrap();
        fs::write(raw(name).join("work.txt"), "hours\n").unwrap();
        let seen = all(&dir);
        assert!(seen.all.contains_key(&format!("{name}/work.txt")), "{seen:?}");
        let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
        assert!(lacks(&commit, &dir)[0].contains(&format!("{name}/work.txt")));
        assert!(!looked(&dir).await.nothing(), "{name}");
    }
    // Git would read another file than the one there is.
    for (name, other) in [("a.", true), ("b /c", true), ("NUL", true), ("d/con.txt", true), ("com1", true), ("a.txt", false), (".x", false)]
    {
        assert_eq!(misread(name), other, "{name}");
    }
    #[cfg(windows)]
    {
        // Also when the commit has such a name: git would read `a.txt` for it, and find what it looks for.
        let dir = place.member("both").await;
        let mut commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
        commit.0.insert("a.txt.".into(), commit.0["a.txt"].clone());
        fs::write(literal(&dir).join("a.txt."), "hours\n").unwrap();
        assert_eq!(lacks(&commit, &dir), ["有提交里没有的文件，或者类型和提交里的不一样：a.txt."]);
        assert_eq!(literal(Path::new(r"C:\a/b.\c")), Path::new(r"\\?\C:\a\b.\c"));
        assert_eq!(literal(Path::new(r"\\host\share\a.")), Path::new(r"\\?\UNC\host\share\a."));
        assert_eq!(literal(Path::new(r"\\?\C:\a.")), Path::new(r"\\?\C:\a."));
    }
}

/// How long a large one takes: `cargo test … -- --ignored a_large_work_tree --nocapture`.
#[tokio::test]
#[ignore]
async fn a_large_work_tree() {
    let place = Place::new("wd-large").await;
    for i in 0..20_000 {
        put(place.ws.join(format!("d{}/e{}/f{i}.txt", i % 100, i % 7)), &format!("line {i}\n").repeat(200));
    }
    commit(&place.ws);
    let dir = place.member("t1").await;
    let began = Instant::now();
    let report = looked(&dir).await;
    println!("LARGE looked for {:?}: {report:?}", began.elapsed());
    let began = Instant::now();
    all(&dir);
    println!("LARGE one walk {:?}", began.elapsed());
    let trees = Worktrees::with_quarantine(&place.data, Quarantine::memory());
    let yes = crate::routes::confirmed::Confirmed::in_a_test(report.seen);
    let began = Instant::now();
    trees.remove(&Item { path: dir, repository: None, registration: None }, &yes).await.unwrap();
    println!("LARGE removed {:?}", began.elapsed());
}
