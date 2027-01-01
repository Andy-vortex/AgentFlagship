use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::local::routes::tests::{code, world};
use crate::orchestrator::local_run_tests::git;
use crate::util;

const LIST: &str = "/api/local-projects/leftovers";
const ID: &str = "0123456789ab";

async fn copy(data: &Path) -> std::path::PathBuf {
    let mirror = data.join("local").join(ID).join("mirror");
    fs::create_dir_all(&mirror).unwrap();
    fs::write(mirror.join("a.txt"), "a").unwrap();
    let who = ["-c", "user.name=x", "-c", "user.email=x@localhost.invalid", "-c", "core.autocrlf=false"];
    git(&mirror, &["init", "--quiet", "--initial-branch=main", "."]).await;
    git(&mirror, &["config", "core.autocrlf", "false"]).await;
    git(&mirror, &[&who[..], &["add", "."]].concat()).await;
    git(&mirror, &[&who[..], &["commit", "--quiet", "-m", "one"]].concat()).await;
    git(&mirror, &["checkout", "--quiet", "-b", "agentoffice/run-x"]).await;
    fs::write(mirror.join("a.txt"), "b").unwrap();
    git(&mirror, &[&who[..], &["commit", "--quiet", "-am", "two"]].concat()).await;
    git(&mirror, &["checkout", "--quiet", "main"]).await;
    mirror
}

#[tokio::test]
async fn the_user_sees_what_is_left_over_and_decides() {
    let mut w = world("leftovers").await;
    let (status, none) = w.send("GET", LIST, Value::Null).await;
    assert_eq!(
        (status, &none["copies"], &none["cleared"], &none["checkedAt"], &none["problem"]),
        (200, &Value::Array(vec![]), &Value::Array(vec![]), &Value::Null, &Value::Null)
    );

    // A project of the user is not among them, and cannot be deleted here.
    let user = util::test_dir("local-routes-leftovers-user");
    fs::write(user.join("a.txt"), "a").unwrap();
    let project = w.import(&user, Value::Null).await;
    let mirror = copy(&w.data).await;
    let (_, seen) = w.send("GET", LIST, Value::Null).await;
    assert_eq!(seen["copies"].as_array().unwrap().len(), 1, "{seen}");
    let one = &seen["copies"][0];
    assert_eq!((one["name"].as_str(), one["state"].as_str()), (Some(ID), Some("unchecked")));
    assert_eq!(one["path"].as_str().unwrap(), w.data.join("local").join(ID).to_string_lossy());
    // Nobody has looked into it yet, and that is what is said: nothing about what is in it.
    let unknown = [&one["since"], &one["why"], &one["files"], &one["bytes"], &one["checkedAt"]];
    assert!(unknown.iter().all(|value| value.is_null()) && one["found"] == json!([]), "{one}");
    let mine = project["id"].as_str().unwrap();
    assert_eq!(code(&w.send("DELETE", &format!("{LIST}/{mine}?seen=x"), Value::Null).await), (409, "LOCAL_PROJECT_IN_USE"));
    assert!(w.data.join("local").join(mine).join("mirror/a.txt").exists());
    for name in ["ffffffffffff", "0123456789AB", "leftovers.json"] {
        assert_eq!(w.send("DELETE", &format!("{LIST}/{name}"), Value::Null).await.0, 404, "{name}");
    }

    // Told what is in it first; deleted only after that.
    for query in ["", "?discardUnmerged=true"] {
        let refused = w.send("DELETE", &format!("{LIST}/{ID}{query}"), Value::Null).await;
        assert_eq!(code(&refused), (409, "LOCAL_PROJECT_UNMERGED"));
        let check = &refused.1["check"];
        assert!(check["found"][0]["text"].as_str().unwrap().contains("agentoffice/run-x"), "{refused:?}");
        assert_eq!((&check["folder"], &check["changed"], check["files"].as_u64()), (&Value::Null, &json!(false), Some(1)));
        // Which folder it came from is not known: then nothing is promised about it.
        let about = check["about"].to_string();
        assert!(about.contains("可能是这些文件的最后一份") && about.contains("1 个文件") && !about.contains("不会动"), "{about}");
        assert!(mirror.join("a.txt").exists());
    }
    let (_, seen) = w.send("GET", LIST, Value::Null).await;
    let one = &seen["copies"][0];
    assert_eq!((one["state"].as_str(), one["files"].as_u64()), (Some("checked"), Some(1)));
    assert!(one["found"].to_string().contains("agentoffice/run-x") && one["bytes"].as_u64().unwrap() > 0);
    assert!(one["since"].as_i64().unwrap() <= one["checkedAt"].as_i64().unwrap(), "{one}");
    let refused = w.send("DELETE", &format!("{LIST}/{ID}"), Value::Null).await;
    let agreed = format!("{LIST}/{ID}?seen={}", refused.1["check"]["digest"].as_str().unwrap());
    assert_eq!(w.send("DELETE", &agreed, Value::Null).await, (200, json!({ "ok": true })));
    assert!(!w.data.join("local").join(ID).exists());
    let (_, seen) = w.send("GET", LIST, Value::Null).await;
    assert_eq!(seen["copies"].as_array().unwrap().len(), 0, "{seen}");
    let gone = &seen["cleared"][0];
    assert!(gone["why"].as_str().unwrap().contains("你在设置里删除的") && gone["path"].as_str().unwrap().ends_with(ID), "{gone}");
    assert!(user.join("a.txt").exists());

    // Nobody can say which ones have a project: said, and nothing can be deleted.
    let mirror = copy(&w.data).await;
    w.state.db.call(|conn| Ok(conn.execute("UPDATE local_projects SET status = 'NONSENSE'", [])?)).await.map_err(|e| e.message).unwrap();
    let (_, seen) = w.send("GET", LIST, Value::Null).await;
    assert!(seen["problem"].as_str().unwrap().contains("登记读不完整"), "{seen}");
    assert_eq!(seen["copies"].as_array().unwrap().len(), 0, "{seen}");
    assert_eq!(code(&w.send("DELETE", &format!("{LIST}/{ID}?seen=x"), Value::Null).await), (409, "LOCAL_PROJECT_IN_USE"));
    assert!(mirror.join("a.txt").exists());
}

#[tokio::test]
async fn leftovers_delete_blocked_by_cli_shared_and_recovers() {
    let w = world("leftovers-cli").await;
    let mirror = copy(&w.data).await;
    let refused = w.send("DELETE", &format!("{LIST}/{ID}"), Value::Null).await;
    assert_eq!(code(&refused), (409, "LOCAL_PROJECT_UNMERGED"));
    let digest = refused.1["check"]["digest"].as_str().unwrap().to_string();

    let cli = crate::local::lock::cli_shared(&w.data, ID).unwrap();
    let blocked = w.send("DELETE", &format!("{LIST}/{ID}?seen={digest}"), Value::Null).await;
    assert_eq!(code(&blocked), (409, "LOCAL_PROJECT_IN_USE"));
    assert!(blocked.1["error"].as_str().unwrap().contains("主控命令行正在读它"), "{}", blocked.1);
    assert!(mirror.join("a.txt").exists());

    drop(cli);
    assert_eq!(w.send("DELETE", &format!("{LIST}/{ID}?seen={digest}"), Value::Null).await, (200, json!({ "ok": true })));
    assert!(!w.data.join("local").join(ID).exists());
}
