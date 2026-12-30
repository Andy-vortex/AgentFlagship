//! What the user is told of a copy git says nothing of, and of a project whose removal stopped on its way.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::cleanup::moment::{self, Stage};
use super::removal_tests::{LIST, One, put, text};
use super::routes::tests::code;
use super::{notes, work};
use crate::orchestrator::local_run_tests::git as g;

const NAMES: [&str; 3] = ["草稿.txt", "说明.txt", "sub/b.txt"];

fn found<'a>(check: &'a Value, kind: &str) -> Vec<&'a Value> {
    check["found"].as_array().unwrap().iter().filter(|one| one["kind"] == kind).collect()
}

/// Something is unknown, and that is said as that and never as "nothing".
fn is_unknown(check: &Value, label: &str) {
    let unknown = found(check, "unknown");
    assert!(!unknown.is_empty(), "{label}: {check}");
    for one in unknown {
        let said = one["text"].as_str().unwrap();
        assert!(said.contains("没能查清") && said.contains("只能当作里面有东西"), "{label}: {said}");
    }
    assert!(!check.to_string().contains("没有查到"), "{label}: {check}");
}

async fn break_it(mirror: &Path, how: &str) {
    let git = mirror.join(".git");
    match how {
        "HEAD is empty" => fs::write(git.join("HEAD"), "").unwrap(),
        "no objects" => fs::remove_dir_all(git.join("objects")).unwrap(),
        "no .git" => fs::remove_dir_all(&git).unwrap(),
        ".git is a file" => {
            fs::remove_dir_all(&git).unwrap();
            fs::write(&git, "x").unwrap();
        }
        "no main" => {
            g(mirror, &["update-ref", "-d", "refs/heads/main"]).await;
        }
        "a config of nonsense" => fs::write(git.join("config"), "[[[nonsense").unwrap(),
        "the index is cut" => fs::write(git.join("index"), "DIRC").unwrap(),
        "a branch without its commit" => put(mirror, ".git/refs/heads/x", &format!("{}\n", "12".repeat(20))),
        other => panic!("{other}"),
    }
}

// N1, N3: without an answer of git the user still reads which files are there, and that it could not be found out.
#[tokio::test]
async fn the_files_are_named_when_git_does_not_answer() {
    // Whether what is on `main` can still be told.
    let ways = [
        ("HEAD is empty", false),
        ("no objects", false),
        ("no .git", false),
        (".git is a file", false),
        ("no main", false),
        ("a config of nonsense", false),
        ("the index is cut", true),
        ("a branch without its commit", true),
    ];
    for (how, known) in ways {
        for one in [One::new("no-answer").await, One::left_over("no-answer-left").await] {
            put(&one.mirror(), "草稿.txt", "只在这里");
            break_it(&one.mirror(), how).await;
            let check = one.told().await;
            is_unknown(&check, how);
            let files = found(&check, "files");
            assert_eq!(files.len(), 1, "{how}: {check}");
            let said = files[0]["text"].as_str().unwrap();
            if known {
                assert!(said.contains("和主线上记录的不一样") && said.contains("草稿.txt"), "{how}: {said}");
                continue;
            }
            assert!(said.starts_with("没法和主线比，里面现在有这些文件："), "{how}: {said}");
            for name in NAMES {
                assert!(said.contains(name), "{how}: {name} is not in: {said}");
                assert!(files[0]["detail"].as_str().unwrap().lines().any(|line| line == name), "{how}: {name}");
            }
        }
    }
}

// N1: a deletion that stopped in the middle takes a part of git along.
#[tokio::test]
async fn the_rest_of_a_deletion_is_named_too() {
    for one in [One::new("rest").await, One::left_over("rest-left").await] {
        put(&one.mirror(), "草稿.txt", "只在这里");
        half(&one, "mirror/.git/objects");
        let url = if one.url.starts_with(LIST) { format!("{}.deleting", one.url) } else { one.url.clone() };
        let asked = one.w.send("DELETE", &url, Value::Null).await;
        assert_eq!(code(&asked), (409, "LOCAL_PROJECT_UNMERGED"), "{asked:?}");
        let check = &asked.1["check"];
        is_unknown(check, "half");
        for name in NAMES {
            assert!(text(check, "files").contains(name), "{check}");
        }
    }
}

// N1: more than a sentence can take.
#[tokio::test]
async fn a_long_list_says_how_many_are_missing() {
    let one = One::left_over("many").await;
    for n in 0..210 {
        put(&one.mirror(), &format!("草稿/{n:03}.txt"), "x");
    }
    break_it(&one.mirror(), "no main").await;
    let check = one.told().await;
    let files = found(&check, "files");
    assert!(files[0]["text"].as_str().unwrap().contains("212"), "{}", files[0]["text"]);
    let detail: Vec<&str> = files[0]["detail"].as_str().unwrap().lines().collect();
    assert_eq!((detail.len(), detail[200]), (201, "……还有 12 个没有列出"));
}

/// As a kernel leaves it that was killed while it deleted `gone`.
fn half(one: &One, gone: &str) {
    let going = one.copy.with_file_name(format!("{}.deleting", one.id));
    fs::rename(&one.copy, &going).unwrap();
    fs::remove_dir_all(going.join(gone)).unwrap();
    let project = !one.url.starts_with(LIST);
    let begun = notes::Cleared { id: one.id.clone(), path: "x".into(), bytes: None, why: "x".into(), at: 1, project, done: false };
    notes::change(&one.w.data, |notes| notes.begin(begun)).unwrap();
}

// N4: it could not be written down that the deletion begins, and the name does not come back either.
#[tokio::test]
async fn a_name_that_is_not_given_back_is_told_whatever_went_wrong_before() {
    for one in [One::new("no-note").await, One::left_over("no-note-left").await] {
        let check = one.told().await;
        let data = one.w.data.to_path_buf();
        let state = std::sync::Arc::new(std::sync::Mutex::new(None));
        let keep = state.clone();
        moment::at(&one.w.data, Stage::Told, move || {
            let before_notes = notes::read(&data).unwrap();
            let guard = notes::write_refusal::refuse(&data);
            *keep.lock().unwrap() = Some((before_notes, guard));
            false
        });
        moment::keep_the_name(&one.w.data);
        let refused = one.agree(&check).await;
        assert_eq!(code(&refused), (409, "LOCAL_PROJECT_IN_USE"), "{refused:?}");
        let going = one.copy.with_file_name(format!("{}.deleting", one.id));
        assert!(going.join("mirror/说明.txt").exists() && !one.copy.exists());
        let said = refused.1["error"].as_str().unwrap();
        assert!(said.contains(&format!("{}.deleting", one.id)) && said.contains(&*going.to_string_lossy()), "{said}");
        let (before_notes, _guard) = state.lock().unwrap().take().unwrap();
        assert_eq!(notes::read(&one.w.data).unwrap(), before_notes);
        assert!(!notes::has_temp_files(&one.w.data));
        moment::give_it_back(&one.w.data);
    }
}

async fn project(one: &One) -> Value {
    one.w.send("GET", &one.url, Value::Null).await.1["project"].clone()
}

// N2: the project tells it for as long as it is so, whatever its row says, and so does everyone who cannot work for it.
#[tokio::test]
async fn a_project_tells_that_its_removal_stopped_and_where_to_go_on() {
    for (label, failed) in [("renamed", false), ("renamed", true), ("half", true), ("half", false), ("gone", true)] {
        let mut one = One::new("stopped").await;
        let name = format!("{}.deleting", one.id);
        let going = one.copy.with_file_name(&name);
        match label {
            "renamed" => {
                fs::rename(&one.copy, &going).unwrap();
                notes::change(&one.w.data, |notes| notes.moved.insert(one.id.clone())).unwrap();
            }
            "half" => half(&one, "mirror/.git"),
            _ => fs::remove_dir_all(&one.copy).unwrap(),
        }
        if failed {
            one.sql(
                r#"UPDATE local_projects SET status = 'FAILED', status_detail = '{"code":"LOCAL_PROJECT_DELETE_FAILED","message":"x"}'"#,
            )
            .await;
        }
        let now = project(&one).await;
        let expected = if label == "renamed" { "LOCAL_PROJECT_REMOVAL_STOPPED" } else { "LOCAL_PROJECT_DELETE_FAILED" };
        assert_eq!(now["problem"]["code"], expected, "{label}: {now}");
        let folder = one.user.to_string_lossy().into_owned();
        let state = &one.w.state;
        let all = [
            work::planning(state, &folder).await.err().unwrap(),
            work::hold(state, &folder).await.err().unwrap(),
            work::reading_folder(state, &folder).await.err().unwrap(),
            work::stopped_removal(state, &folder).await.unwrap(),
        ];
        assert!(all.iter().all(|said| *said == all[0]), "{label}: {all:?}");
        for word in ["上次移除这个项目", "所有项目", "查看导入情况", "重新读取文件夹", "移除这个项目"] {
            assert!(all[0].contains(word), "{label}: {word} is not in: {}", all[0]);
        }
        assert!(!all[0].contains("不见了") && !all[0].contains("没有导入成功"), "{label}: {}", all[0]);
        if label != "gone" {
            for said in [now["problem"]["message"].as_str().unwrap(), &all[0]] {
                assert!(said.contains(&name) && said.contains(&*going.to_string_lossy()), "{label}: {said}");
            }
        }
        assert_eq!(all[0].contains("里面的文件都还在"), label == "renamed", "{label}: {}", all[0]);
        // The way it names leads there; what is left of a half deleted copy stays until the user deletes it.
        assert_eq!(one.w.send("POST", &format!("{}/refresh", one.url), Value::Null).await.0, 202);
        let id = one.id.clone();
        one.w.until(&id, |p| p["progress"].is_null()).await;
        let now = project(&one).await;
        assert_eq!((&now["status"], &now["problem"]), (&json!("READY"), &Value::Null), "{now}");
        assert_eq!(work::stopped_removal(&one.w.state, &folder).await, None);
        assert!(work::planning(&one.w.state, &folder).await.is_ok());
        assert_eq!(going.exists(), label == "half", "{label}");
    }
}

// N2: whoever is removing it at this moment has not stopped.
#[tokio::test]
async fn a_removal_that_is_under_way_is_not_called_stopped() {
    let one = One::new("under-way").await;
    half(&one, "mirror/.git");
    one.sql(r#"UPDATE local_projects SET status = 'FAILED', status_detail = '{"code":"LOCAL_PROJECT_DELETE_FAILED","message":"x"}'"#).await;
    let held = super::lock::project(&one.w.data, &one.id).unwrap().unwrap();
    let said = work::hold(&one.w.state, &one.user.to_string_lossy()).await.err().unwrap();
    assert!(said.contains("正在被移除"), "{said}");
    drop(held);
}

// N2: once the copy is whole, only what was said of its removal is over; an import that failed stays failed.
#[tokio::test]
async fn a_whole_copy_ends_only_what_was_said_of_its_removal() {
    for (code, after) in [("LOCAL_PROJECT_DELETE_FAILED", "READY"), ("LOCAL_PROJECT_COPY_FAILED", "FAILED")] {
        let one = One::new("whole").await;
        one.sql(&format!(r#"UPDATE local_projects SET status = 'FAILED', status_detail = '{{"code":"{code}","message":"x"}}'"#)).await;
        one.told().await;
        assert_eq!(project(&one).await["status"], after, "{code}");
    }
}
