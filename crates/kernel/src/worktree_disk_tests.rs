//! What git does not say about a work tree: real repositories, taken to `take_away` as a start does.

use super::super::leftovers::take_away;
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

async fn stays(dir: &Path, why: &str) {
    let kept = take_away(dir).await;
    assert!(kept.as_ref().is_err_and(|kept| kept.contains(why)), "{why}: {kept:?}");
    assert!(dir.exists(), "{why}");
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
    stays(&dir, WHY).await;
    assert!(dir.join("vendor/lib/new.c").exists());

    let dir = place.member("folder").await;
    fs::create_dir(dir.join("vendor/lib/new")).unwrap();
    silent(&dir);
    stays(&dir, WHY).await;

    let dir = place.member("initialised").await;
    sh(&dir, &["submodule", "--quiet", "update", "--init"]);
    silent(&dir);
    stays(&dir, WHY).await;

    let dir = place.member("nested").await;
    put(dir.join("tool/t.c"), "work\n");
    sh(&dir.join("tool"), &["init", "-q"]);
    sh(&dir.join("tool"), &["config", "user.email", "test@example.invalid"]);
    sh(&dir.join("tool"), &["config", "user.name", "Test"]);
    commit(&dir.join("tool"));
    commit(&dir);
    place.taken_over("nested");
    silent(&dir);
    stays(&dir, WHY).await;
    assert!(dir.join("tool/t.c").exists());

    // The empty folder git makes for a submodule is nothing.
    let dir = place.member("untouched").await;
    assert_eq!(take_away(&dir).await, Ok(()));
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
        stays(&dir, "内容和提交里的不一样：a.txt").await;
    } else {
        stays(&dir, "a.txt").await;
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
        stays(&dir, "没法确认它的内容别处也有：r.nb").await;
        assert_eq!(fs::read_to_string(dir.join("r.nb")).unwrap(), text);
    }

    // Files git does not name, below a folder no commit has; the folder alone is nothing.
    let dir = place.member("folder").await;
    fs::create_dir_all(dir.join("e/f")).unwrap();
    let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
    assert_eq!(commit.lacks(&walk(&dir).unwrap()), None);
    fs::write(dir.join("e/f/new.txt"), "work\n").unwrap();
    assert!(commit.lacks(&walk(&dir).unwrap()).unwrap().contains("e/f/new.txt"));
    fs::remove_file(dir.join("e/f/new.txt")).unwrap();
    assert_eq!(take_away(&dir).await, Ok(()));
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
        assert_eq!(take_away(&dir).await, Ok(()), "{setting}");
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
    assert_eq!(take_away(&dir).await, Ok(()));

    let entries = |dir: &Path| walk(dir).unwrap();
    let dir = place.member("t2").await;
    let commit = Commit::head(&dir, &dir.join(".git")).await.unwrap();
    assert_eq!(commit.lacks(&entries(&dir)), None);
    fs::remove_file(dir.join("a.txt")).unwrap();
    crate::util::dir_link(&dir.join("a.txt"), &place.ws);
    assert!(commit.lacks(&entries(&dir)).unwrap().contains("a.txt"), "a link where the commit has a file");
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
    stays(&dir, "有只属于这个工作树的 git 引用：refs/worktree/x").await;
    sh(&dir, &["update-ref", "-d", "refs/worktree/x"]);
    sh(&dir, &["update-ref", "refs/worktree/y", "HEAD"]);
    stays(&dir, "refs/worktree/y").await;
    sh(&dir, &["update-ref", "-d", "refs/worktree/y"]);
    sh(&dir, &["update-ref", "refs/bisect/bad", "HEAD"]);
    stays(&dir, "refs/bisect/bad").await;

    // A `.git` that leads to another member's.
    let (dir, other) = (place.member("t1").await, place.member("t2").await);
    let own = fs::read(dir.join(".git")).unwrap();
    fs::copy(other.join(".git"), dir.join(".git")).unwrap();
    stays(&dir, "登记属于别的文件夹").await;
    fs::write(dir.join(".git"), own).unwrap();
    assert_eq!(take_away(&dir).await, Ok(()));
    assert!(git(&other, &["status"]).await.ok, "the other one is still registered");

    // Registered by a relative path.
    sh(&place.ws, &["config", "worktree.useRelativePaths", "true"]);
    let dir = place.member("relative").await;
    assert_eq!(take_away(&dir).await, Ok(()));
}

#[tokio::test]
async fn a_walk_that_does_not_end_is_no_answer() {
    let place = Place::new("wd-late").await;
    let dir = place.member("t1").await;
    let late = walk_within(&dir, Duration::ZERO).unwrap_err();
    assert!(late.contains("逐个查看文件超时"), "{late}");
    assert!(walk(&dir.join("missing")).unwrap_err().contains("读不了"));
    let before = walk(&dir).unwrap();
    assert_eq!(difference(&before, &before), None);
    fs::write(dir.join("new.txt"), "x").unwrap();
    assert_eq!(difference(&before, &walk(&dir).unwrap()), Some("new.txt"));
    assert_eq!(difference(&walk(&dir).unwrap(), &before), Some("new.txt"));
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
    let looked = super::super::leftovers::look(&dir).await.unwrap();
    println!("LARGE looked for {:?}: {:?}", began.elapsed(), looked.found);
    let began = Instant::now();
    walk(&dir).unwrap();
    println!("LARGE one walk {:?}", began.elapsed());
    let began = Instant::now();
    assert_eq!(take_away(&dir).await, Ok(()));
    println!("LARGE looked and removed {:?}", began.elapsed());
}
