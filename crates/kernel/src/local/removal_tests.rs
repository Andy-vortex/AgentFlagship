//! What the user is told before a copy goes, by both ways to delete one: a project's (`routes::delete`) and one
//! without a project (`leftovers`). All of it over HTTP, on copies a real import made.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::registry::{self, LocalProject};
use super::routes::tests::{World, code, world};
use super::work;
use super::{cleanup, lock, notes};
use crate::orchestrator::local_run_tests::git as g;
use crate::util::{TestDir, now_ms, test_dir};

pub(super) const LIST: &str = "/api/local-projects/leftovers";

pub(super) fn put(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Every name below `dir` with what the files say.
pub(super) fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let (mut out, mut open) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(next) = open.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            let kind = fs::symlink_metadata(&path).unwrap().file_type();
            out.push((path.strip_prefix(dir).unwrap().to_path_buf(), if kind.is_file() { fs::read(&path).unwrap() } else { vec![] }));
            if kind.is_dir() {
                open.push(path);
            }
        }
    }
    out.sort();
    out
}

/// One imported folder.
pub(super) struct One {
    pub w: World,
    pub user: TestDir,
    pub id: String,
    pub copy: PathBuf,
    /// What deletes it.
    pub url: String,
}

impl One {
    pub async fn new(label: &str) -> One {
        let mut w = world(&format!("removal-{label}")).await;
        let user = test_dir(&format!("removal-{label}-user"));
        put(&user, "说明.txt", "第一版");
        put(&user, "sub/b.txt", "b");
        let id = w.import(&user, Value::Null).await["id"].as_str().unwrap().to_string();
        let copy = w.data.join("local").join(&id);
        let url = format!("/api/local-projects/{id}");
        One { w, user, id, copy, url }
    }

    /// The same, after its database was lost.
    pub async fn left_over(label: &str) -> One {
        let mut one = One::new(label).await;
        one.sql("DELETE FROM local_projects").await;
        one.url = format!("{LIST}/{}", one.id);
        one
    }

    pub async fn sql(&self, sql: impl Into<String>) {
        let sql = sql.into();
        self.w.state.db.call(move |conn| Ok(conn.execute_batch(&sql)?)).await.map_err(|e| e.message).unwrap();
    }

    pub async fn project(&self) -> Option<LocalProject> {
        let id = self.id.clone();
        self.w.state.db.call(move |conn| Ok(registry::get(conn, &id)?)).await.map_err(|e| e.message).unwrap()
    }

    pub fn mirror(&self) -> PathBuf {
        self.copy.join("mirror")
    }

    pub async fn ask(&self, query: &str) -> (u16, Value) {
        self.w.send("DELETE", &format!("{}{query}", self.url), Value::Null).await
    }

    /// The first click: nothing goes, and this is what the user is told.
    pub async fn told(&self) -> Value {
        let before = tree(&self.copy);
        let answer = self.ask("").await;
        assert_eq!(code(&answer), (409, "LOCAL_PROJECT_UNMERGED"), "{answer:?}");
        assert!(tree(&self.copy) == before, "looking changed something");
        answer.1["check"].clone()
    }

    pub async fn agree(&self, check: &Value) -> (u16, Value) {
        self.ask(&format!("?seen={}", check["digest"].as_str().unwrap())).await
    }
}

/// The sentence of the finding `kind`.
pub(super) fn text<'a>(check: &'a Value, kind: &str) -> &'a str {
    let found = check["found"].as_array().unwrap();
    let one = found.iter().find(|one| one["kind"] == kind).unwrap_or_else(|| panic!("no {kind}: {check}"));
    one["text"].as_str().unwrap()
}

async fn commit(dir: &Path, message: &str) {
    g(dir, &["-c", "user.name=x", "-c", "user.email=x@localhost.invalid", "commit", "--quiet", "-am", message]).await;
}

/// Something in the copy that git does not say by itself.
async fn hide(one: &One, how: &str) {
    let mirror = one.mirror();
    let git = async |args: &[&str]| g(&mirror, args).await;
    let inner = async |at: &str| {
        let dir = mirror.join(at);
        fs::create_dir_all(&dir).unwrap();
        g(&dir, &["init", "--quiet", "--initial-branch=main", "."]).await;
        g(&dir, &["config", "core.autocrlf", "false"]).await;
        put(&dir, "z.txt", "z");
        g(&dir, &["add", "."]).await;
        commit(&dir, "one").await;
        put(&dir, "z.txt", "只在这个小仓库里");
        g(&dir, &["-c", "user.name=x", "-c", "user.email=x@localhost.invalid", "stash", "--quiet"]).await;
    };
    match how {
        "added in a work tree whose folder is gone" => {
            let at = test_dir("removal-gone-tree").join("tree");
            git(&["worktree", "add", "--quiet", "-b", "agentoffice/run-x", &at.to_string_lossy()]).await;
            put(&at, "说明.txt", "成员改好、已经 add、还没提交");
            g(&at, &["add", "-A"]).await;
            fs::remove_dir_all(&at).unwrap();
        }
        "a repository in a recorded folder" => inner("sub").await,
        "a recorded repository with a stash" => {
            inner("inner").await;
            git(&["-c", "advice.addEmbeddedRepo=false", "add", "inner"]).await;
            git(&["commit", "--quiet", "-m", "同步本地文件夹"]).await;
        }
        "assume-unchanged" | "skip-worktree" => {
            git(&["update-index", &format!("--{how}"), "说明.txt"]).await;
            put(&mirror, "说明.txt", "成员改过的内容");
        }
        "a tag on a content" => {
            let blob = git(&["hash-object", "-w", "说明.txt"]).await;
            git(&["tag", "draft", &blob]).await;
        }
        "added and taken back" => {
            put(&mirror, "n.txt", "加过又撤回");
            git(&["add", "n.txt"]).await;
            git(&["rm", "--quiet", "--cached", "n.txt"]).await;
            fs::remove_file(mirror.join("n.txt")).unwrap();
        }
        other => panic!("{other}"),
    }
}

// B1
#[tokio::test]
async fn what_git_does_not_say_by_itself_is_told_too() {
    for (how, kind, name) in [
        ("added in a work tree whose folder is gone", "staged", "说明.txt"),
        ("a repository in a recorded folder", "innerRepository", "sub"),
        ("a recorded repository with a stash", "innerRepository", "inner"),
        ("assume-unchanged", "files", "说明.txt"),
        ("skip-worktree", "files", "说明.txt"),
        ("a tag on a content", "refs", "draft"),
        ("added and taken back", "loose", "1 份"),
    ] {
        for one in [One::new("hidden").await, One::left_over("hidden-left").await] {
            hide(&one, how).await;
            let check = one.told().await;
            assert!(text(&check, kind).contains(name), "{how}: {check}");
        }
    }
}

// B2
#[tokio::test]
async fn a_project_goes_only_after_the_user_was_told_what_is_in_its_copy() {
    let one = One::new("project").await;
    let mirror = one.mirror();
    g(&mirror, &["checkout", "--quiet", "-b", "agentoffice/run-x"]).await;
    put(&mirror, "说明.txt", "成员写的，没并入");
    commit(&mirror, "member").await;
    g(&mirror, &["checkout", "--quiet", "main"]).await;
    let check = one.told().await;
    assert!(text(&check, "branches").contains("agentoffice/run-x"), "{check}");

    put(&one.copy, "replaced/wb-1/说明.txt", "用户自己的版本，写回时被换下来的");
    put(&one.copy, "history/wb-1/rescued/1", "用户自己的版本，写回时收起来的");
    assert!(text(&one.told().await, "kept").contains("说明.txt"));

    put(&mirror, "说明.txt", "存起来的");
    g(&mirror, &["stash", "--quiet"]).await;
    let check = one.told().await;
    assert!(text(&check, "stash").contains("1 份"), "{check}");
    // What was told before still is.
    text(&check, "branches");
    text(&check, "kept");
    assert_eq!(one.agree(&check).await, (200, json!({ "ok": true })));
    assert!(!one.copy.exists());
    assert_eq!(fs::read_to_string(one.user.join("说明.txt")).unwrap(), "第一版");
}

// B2: the user's folder is away, so this may be the last of its files.
#[tokio::test]
async fn a_copy_that_may_be_the_last_one_is_told_as_that() {
    let one = One::new("last").await;
    let check = one.told().await;
    assert_eq!((check["folder"]["state"].as_str(), check["files"].as_u64()), (Some("there"), Some(2)), "{check}");
    assert_eq!(check["path"].as_str().unwrap(), one.copy.to_string_lossy());
    // Gone from the user's folder one by one counts as well.
    fs::remove_file(one.user.join("说明.txt")).unwrap();
    let missing = one.told().await;
    assert!(text(&missing, "notInFolder").contains("说明.txt"), "{missing}");
    fs::remove_dir_all(&*one.user).unwrap();
    let away = one.told().await;
    assert_eq!((away["folder"]["state"].as_str(), away["files"].as_u64()), (Some("notThere"), Some(2)), "{away}");
    // The user agreed to the deletion of a second copy, not of the last one.
    let refused = one.agree(&check).await;
    assert_eq!((code(&refused), &refused.1["check"]["changed"]), ((409, "LOCAL_PROJECT_UNMERGED"), &json!(true)));
    assert!(one.mirror().join("说明.txt").exists());
}

// B3
#[tokio::test]
async fn a_copy_that_is_being_read_is_not_deleted() {
    let one = One::new("reading").await;
    let check = one.told().await;
    let folder = one.user.to_string_lossy().into_owned();
    // As a supervisor who plans: he works in the copy long after it was brought up to date.
    let planning = work::planning(&one.w.state, &folder).await.unwrap();
    let before = tree(&one.copy);
    for query in [String::new(), format!("?seen={}", check["digest"].as_str().unwrap_or("x")), "?discardUnmerged=true".into()] {
        assert_eq!(code(&one.ask(&query).await), (409, "LOCAL_PROJECT_IN_USE"), "{query}");
        assert!(tree(&one.copy) == before, "{query}");
    }
    drop(planning);
    let check = one.told().await;
    assert_eq!(one.agree(&check).await.0, 200);
}

// B4: written while the copy is looked through, or right after it.
#[tokio::test]
async fn what_is_written_between_the_look_and_the_deletion_stays() {
    for one in [One::new("window").await, One::left_over("window-left").await] {
        let check = one.told().await;
        let late = one.mirror().join("刚写好的.txt");
        let at = late.clone();
        cleanup::moment::set(&one.w.data, move || fs::write(&at, "用户刚写的").unwrap());
        let refused = one.agree(&check).await;
        assert!(late.exists(), "{refused:?}");
        assert_eq!(code(&refused), (409, "LOCAL_PROJECT_UNMERGED"));
        assert!(text(&refused.1["check"], "files").contains("刚写好的.txt"), "{refused:?}");
        assert!(!one.w.data.join("local").join(format!("{}.deleting", one.id)).exists());
        // The new list is one the user can agree to, and the project is as it was.
        if one.url.starts_with("/api/local-projects/leftovers") {
            assert_eq!(one.agree(&refused.1["check"]).await.0, 200);
        } else {
            assert_eq!(one.w.send("GET", &one.url, Value::Null).await.1["project"]["status"], "READY");
            assert_eq!(one.agree(&refused.1["check"]).await.0, 200);
        }
        assert!(!one.copy.exists());
    }
}

// B5
#[tokio::test]
async fn the_user_agrees_to_what_they_saw_and_to_nothing_else() {
    for one in [One::new("seen").await, One::left_over("seen-left").await] {
        put(&one.mirror(), "草稿.txt", "x");
        let check = one.told().await;
        assert!(text(&check, "files").contains("草稿.txt"), "{check}");
        // Longer than any list that is shown: the digest is of all of it.
        for n in 0..30 {
            put(&one.mirror(), &format!("a/{n:02}.txt"), "x");
        }
        let many = one.told().await;
        put(&one.mirror(), "后来写的论文.txt", "全部");
        for query in ["?discardUnmerged=true".to_string(), "?seen=".into(), "?seen=x".into()] {
            assert_eq!(code(&one.ask(&query).await), (409, "LOCAL_PROJECT_UNMERGED"), "{query}");
        }
        for old in [&check, &many] {
            let refused = one.agree(old).await;
            assert_eq!((code(&refused), &refused.1["check"]["changed"]), ((409, "LOCAL_PROJECT_UNMERGED"), &json!(true)));
        }
        // The same names with something else in them.
        let last = one.told().await;
        put(&one.mirror(), "后来写的论文.txt", "全部重写了一遍");
        assert_eq!(one.agree(&last).await.0, 409);
        assert!(one.mirror().join("后来写的论文.txt").exists());
        assert_eq!(one.agree(&one.told().await).await.0, 200);
        assert!(!one.copy.exists());
    }
}

// M2: written down that it goes, then stopped before the first file; and the old database is back.
#[tokio::test]
async fn a_copy_that_is_still_there_is_not_among_the_deleted_ones() {
    let one = One::new("not-gone").await;
    one.sql("CREATE TABLE saved AS SELECT * FROM local_projects; DELETE FROM local_projects").await;
    let leftover = One { url: format!("{LIST}/{}", one.id), ..one };
    let check = leftover.told().await;
    cleanup::moment::fail_to_delete(&leftover.w.data);
    leftover.ask(&format!("?seen={}&discardUnmerged=true", check["digest"].as_str().unwrap_or("x"))).await;
    let half = leftover.w.data.join("local").join(format!("{}.deleting", leftover.id));
    assert!(half.join("mirror/说明.txt").exists());
    leftover.sql("INSERT INTO local_projects SELECT * FROM saved").await;
    let state = &leftover.w.state;
    cleanup::moment::works_again(&state.data_dir);
    cleanup::sweep(&state.data_dir, &state.db, now_ms()).await.unwrap();
    let (_, seen) = leftover.w.send("GET", LIST, Value::Null).await;
    assert_eq!(seen["cleared"], json!([]), "{seen}");
    assert_eq!(seen["copies"].as_array().unwrap().len(), 1, "{seen}");
    assert!(half.join("mirror/说明.txt").exists());
}

// M3
#[tokio::test]
async fn the_work_of_a_member_that_would_lose_its_repository_is_told() {
    for one in [One::new("member").await, One::left_over("member-left").await] {
        let temp = test_dir("removal-member-tree");
        let at = temp.join("agentoffice-run-0001").join("checkout");
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        g(&one.mirror(), &["worktree", "add", "--quiet", "-b", "agentoffice/run-x", &at.to_string_lossy()]).await;
        put(&at, "成员没提交的.txt", "x");
        let check = one.told().await;
        let said = text(&check, "workTree");
        assert!(said.contains("成员没提交的.txt") && said.contains("没提交"), "{check}");
        assert!(
            check["found"].as_array().unwrap().iter().any(|one| one["detail"].as_str().is_some_and(|d| d.contains("agentoffice-run-0001")))
        );
        put(&at, "又写了一份.txt", "x");
        assert_eq!(one.agree(&check).await.0, 409);
    }
}

// N4: whoever is about to read, or reads, keeps a copy; and nobody begins to while it is looked through and deleted.
#[tokio::test]
async fn readers_and_a_deletion_keep_each_other_out() {
    let one = One::new("readers").await;
    let folder = one.user.to_string_lossy().into_owned();
    let state = &one.w.state;
    let check = one.told().await;
    // Two at a time, as a summary of a long conversation next to a code tool.
    let (copy, first) = work::reading_folder(state, &folder).await.unwrap();
    let (_, second) = work::reading_folder(state, &folder).await.unwrap();
    assert_eq!(Path::new(&copy), one.mirror());
    drop(first);
    assert_eq!(code(&one.agree(&check).await), (409, "LOCAL_PROJECT_IN_USE"));
    drop(second);
    // As the deletion has it, in this process or another.
    let alone = lock::no_readers(&state.data_dir, &one.id).unwrap().unwrap();
    assert!(work::reading_folder(state, &folder).await.unwrap_err().contains("正在被移除"));
    assert!(work::planning(state, &folder).await.is_err());
    drop(alone);
    assert_eq!(one.agree(&check).await.0, 200);
    assert!(!state.data_dir.join("local-locks").join(format!("{}.reading.lock", one.id)).exists());

    // A copy without a project can be read by one that had it before the database was lost.
    let left = One::left_over("readers-left").await;
    let reader = lock::reading(&left.w.data, &left.id).unwrap().unwrap();
    assert_eq!(code(&left.ask("").await), (409, "LOCAL_PROJECT_IN_USE"));
    drop(reader);
    left.told().await;
}

/// The right to read has to live as long as the reading: every caller gives it a name.
#[test]
fn every_way_into_a_copy_keeps_the_right_to_read_there() {
    let mut found = Vec::new();
    for (file, text) in super::routes::tests::sources() {
        if file.ends_with("tests.rs") {
            continue;
        }
        for name in [
            "planning_folder(state",
            "readable_root(state",
            "reading_folder(state",
            "work::reading_folder_as(state",
            "work::planning(state",
        ] {
            let calls = text.match_indices(name).filter(|(at, _)| !text[..*at].ends_with("fn ") && text[*at..].contains(".await"));
            for (at, _) in calls {
                let near: String = text[..at].lines().rev().take(3).chain(text[at..].lines().take(9)).collect::<Vec<_>>().join(" ");
                assert!(["_kept", "kept)", "reading)", "planning.reading"].iter().any(|word| near.contains(word)), "{file}: {near}");
                found.push(file.clone());
            }
        }
    }
    found.sort();
    let known = ["code_index/mod.rs", "mcp/tools.rs", "orchestrator/chat.rs", "orchestrator/compact.rs", "orchestrator/plan_revise.rs"];
    assert_eq!(found, [&known[..], &["orchestrator/plans.rs"]].concat());
}

// N1 and N3: with nothing in it that is not elsewhere, the first request does not delete either.
#[tokio::test]
async fn the_first_request_deletes_nothing_whatever_it_carries() {
    for one in [One::new("first").await, One::left_over("first-left").await] {
        let before = tree(&one.copy);
        for query in ["", "?seen=", "?seen=x", "?discardUnmerged=true", "?discardUnmerged=true&seen=x"] {
            let answer = one.ask(query).await;
            assert_eq!(code(&answer), (409, "LOCAL_PROJECT_UNMERGED"), "{query}");
            assert_eq!(answer.1["check"]["found"], json!([]), "{query}");
            let about = answer.1["check"]["about"].to_string();
            assert!(about.contains("没有查到只在这一份里才有的东西") && about.contains("旧版本"), "{about}");
            assert_eq!(answer.1["check"]["changed"], json!(query.contains("seen=x")), "{query}");
            assert!(tree(&one.copy) == before, "{query}");
        }
        // Not known to be somewhere else is said only of a folder that is there.
        let about = one.told().await["about"].to_string();
        assert_eq!(
            about.contains("这次删除不会动它"),
            one.url.starts_with("/api/local-projects/") && !one.url.contains("leftovers"),
            "{about}"
        );
        // A yes that is given twice is as good as once.
        let check = one.told().await;
        assert_eq!(one.agree(&check).await.0, 200);
        assert_eq!(one.agree(&check).await.0, 404);
    }
}

// Of a project whose deletion was stopped: it tells that, also after the next start, and a click ends it, once the user was
// told what is left.
#[tokio::test]
async fn a_project_that_was_half_deleted_waits_for_another_yes() {
    for after_a_start in [false, true] {
        let one = One::new("half-project").await;
        let state = &one.w.state;
        put(&one.copy, "replaced/w1/说明.txt", "x");
        let check = one.told().await;
        cleanup::moment::fail_to_delete(&state.data_dir);
        let refused = one.agree(&check).await;
        assert_eq!(code(&refused), (409, "LOCAL_PROJECT_DELETE_FAILED"));
        assert!(refused.1["details"].is_string(), "{refused:?}");
        let half = one.w.data.join("local").join(format!("{}.deleting", one.id));
        assert!(half.join("mirror/说明.txt").exists() && !one.copy.exists());
        let project = one.w.send("GET", &one.url, Value::Null).await.1["project"].clone();
        assert_eq!(
            (project["status"].as_str(), project["problem"]["code"].as_str()),
            (Some("FAILED"), Some("LOCAL_PROJECT_DELETE_FAILED"))
        );
        cleanup::moment::works_again(&state.data_dir);
        let rest = tree(&half);
        if after_a_start {
            cleanup::sweep(&state.data_dir, &state.db, now_ms()).await.unwrap();
        }
        // It is the rest of a project, and goes with that one only.
        assert_eq!(one.w.send("GET", LIST, Value::Null).await.1["copies"], json!([]));
        let there = one.w.send("DELETE", &format!("{LIST}/{}.deleting", one.id), Value::Null).await;
        assert_eq!(code(&there), (409, "LOCAL_PROJECT_IN_USE"), "{there:?}");
        // The first yes is none to the rest.
        for query in [String::new(), format!("?seen={}", check["digest"].as_str().unwrap())] {
            let again = one.ask(&query).await;
            assert_eq!(code(&again), (409, "LOCAL_PROJECT_UNMERGED"), "{again:?}");
            assert_eq!(again.1["check"]["path"].as_str().unwrap(), half.to_string_lossy());
            assert!(again.1["check"]["about"][0].as_str().unwrap().contains("没删完就停下了"), "{again:?}");
            assert!(tree(&half) == rest);
        }
        let digest = one.ask("").await.1["check"]["digest"].as_str().unwrap().to_string();
        assert_eq!(one.ask(&format!("?seen={digest}")).await.0, 200);
        assert!(!half.exists());
        assert_eq!(one.w.send("GET", &one.url, Value::Null).await.0, 404);
        let (_, seen) = one.w.send("GET", LIST, Value::Null).await;
        assert!(seen["cleared"][0]["why"].as_str().unwrap().contains("你移除项目时删除的"), "{seen}");
        assert_eq!(fs::read_to_string(one.user.join("说明.txt")).unwrap(), "第一版");
    }
}

// Stopped between the rename and the last look: a click finds the copy, and not an empty place.
#[tokio::test]
async fn a_project_whose_copy_was_only_renamed_is_asked_about_as_a_whole() {
    let one = One::new("renamed-project").await;
    let half = one.w.data.join("local").join(format!("{}.deleting", one.id));
    fs::rename(&one.copy, &half).unwrap();
    notes::change(&one.w.data, |notes| notes.moved.insert(one.id.clone())).unwrap();
    let refused = one.ask("").await;
    assert_eq!((code(&refused), refused.1["check"]["files"].as_u64()), ((409, "LOCAL_PROJECT_UNMERGED"), Some(2)));
    assert!(one.mirror().join("说明.txt").exists() && !half.exists());
}
