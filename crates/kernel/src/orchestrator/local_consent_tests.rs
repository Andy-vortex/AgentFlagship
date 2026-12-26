//! Approving a plan whose results go into the user's own folder: on its card, for the version it shows.

use serde_json::{Value, json};

use super::local_run_tests::{Fixture, files, git, proposal};
use super::plans::{UserRequest, propose};
use super::{approve, chat, shown, stages};
use crate::local::work;
use crate::repo;
use crate::util::{TestDir, test_dir};

impl Fixture {
    async fn type_in(&self, text: &str) -> Result<(), String> {
        self.type_in_shown(text, None).await
    }

    /// `shown`: the digest of the card in front of the user, which the UI sends along.
    pub(super) async fn type_in_shown(&self, text: &str, shown: Option<&str>) -> Result<(), String> {
        let request = UserRequest { content: text.into(), shown: shown.map(str::to_string), ..Default::default() };
        chat::orchestrate(&self.state, &self.session, request, vec![], "m_typed").await
    }

    async fn messages(&self) -> Vec<Value> {
        let sid = self.session.clone();
        self.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap()
    }

    async fn status(&self) -> Value {
        let sid = self.session.clone();
        self.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap()["planStatus"].clone()
    }

    /// The session is on a Git project from now on.
    pub(super) async fn on_git(&self, label: &str) -> TestDir {
        let dir = test_dir(label);
        std::fs::write(dir.join("说明.txt"), "a\n").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "T"],
            &["config", "user.email", "t@example.invalid"],
            &["config", "commit.gpgsign", "false"],
            &["add", "."],
            &["commit", "-q", "-m", "first"],
        ] {
            git(&dir, args).await;
        }
        let (sid, folder) = (self.session.clone(), dir.to_string_lossy().into_owned());
        self.state
            .db
            .call(move |conn| Ok(conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [sid, folder])?))
            .await
            .unwrap();
        dir
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_for_a_local_folder_is_not_approved_by_typing() {
    let f = Fixture::new("l6-typed").await;
    f.card("plan_a", json!({})).await;
    let (before, head, status) = (files(&f.user), f.head().await, f.status().await);
    for (n, text) in ["确认方案", "确认方案，立即派发。", "approve plan"].into_iter().enumerate() {
        f.type_in(text).await.unwrap();
        let all = f.messages().await;
        let last = all.last().unwrap();
        assert_eq!((&last["type"], &last["senderId"]), (&json!("SYSTEM_EVENT"), &json!("system")), "{text}: {last}");
        let told = last["content"].as_str().unwrap();
        assert!(told.contains("写回你的文件夹") && told.contains("在方案卡片上"), "{told}");
        assert_eq!(all.len(), 3 + n, "{text}: more than one answer");
    }
    let plan = f.plan("plan_a").await;
    assert_eq!((&plan["status"], plan.get("runId")), (&json!("PENDING"), None), "{plan}");
    assert!(f.run("run_plan_a").await.is_none() && f.state.orchestrator.registry().all().is_empty(), "started");
    assert_eq!((files(&f.user), f.head().await, f.status().await), (before, head, status));
    // The card still works.
    f.approve("plan_a").await.unwrap();
    assert_eq!(f.run("run_plan_a").await.unwrap()["userApproved"], true);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_for_a_git_project_is_still_approved_by_typing() {
    let f = Fixture::new("l6-typed-git").await;
    let _repo = f.on_git("l6-typed-git-repo").await;
    f.card("plan_a", json!({"revisionCount": 2})).await;
    let card = shown::plan_card(&f.state, &f.session, "plan_a", None, &json!({})).await.unwrap();
    f.type_in_shown("确认方案", card["digest"].as_str()).await.unwrap();
    assert_eq!(f.plan("plan_a").await["status"], "APPROVED");
    assert!(f.run("run_plan_a").await.is_some());
    assert!(!f.messages().await.iter().any(|m| m["type"] == "SYSTEM_EVENT" && m["senderName"] == "本地文件夹"));
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_for_a_local_folder_names_the_version_it_is_for() {
    let f = Fixture::new("l6-revision").await;
    f.card("plan_a", json!({"revisionCount": 1})).await;
    let approve = async |more: Value| {
        let mut request = json!({"planId": "plan_a"});
        for (k, v) in more.as_object().unwrap() {
            request[k] = v.clone();
        }
        approve::as_shown(&f.state, &f.session, &request).await
    };
    for missing in [json!({}), json!({"revisionCount": null})] {
        let refused = approve(missing).await.unwrap_err();
        assert!(refused.contains("没有说明批准的是哪一版方案"), "{refused}");
    }
    for other in [json!(0), json!(2), json!("1")] {
        let refused = approve(json!({"revisionCount": other})).await.unwrap_err();
        assert!(refused.contains("方案版本已变化"), "{refused}");
    }
    assert_eq!(f.plan("plan_a").await["status"], "PENDING");
    assert!(f.run("run_plan_a").await.is_none());
    approve(json!({"revisionCount": 1})).await.unwrap();
    assert!(f.run("run_plan_a").await.is_some());
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_git_approval_may_leave_the_version_out() {
    let f = Fixture::new("l6-revision-git").await;
    let _repo = f.on_git("l6-revision-git-repo").await;
    f.card("plan_a", json!({"revisionCount": 1})).await;
    approve::as_shown(&f.state, &f.session, &json!({"planId": "plan_a"})).await.unwrap();
    assert!(f.run("run_plan_a").await.is_some());
    f.end().await;
}

// When nobody can say what the folder is, it is taken for the user's own.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cannot_be_looked_up_counts_as_a_local_one() {
    let f = Fixture::new("l6-unknown").await;
    let (local, repo_dir) = (f.user.to_string_lossy().into_owned(), test_dir("l6-unknown-repo"));
    git(&repo_dir, &["init", "-q", "-b", "main"]).await;
    let git_folder = repo_dir.to_string_lossy().into_owned();
    assert!(work::needs_card(&f.state, &local).await && !work::needs_card(&f.state, &git_folder).await);
    let state = f.state.clone();
    tokio::task::spawn_blocking(move || state.db.close()).await.unwrap();
    assert!(work::needs_card(&f.state, &local).await, "taken for a Git project");
    assert_eq!(Value::Object(work::card_target(&f.state, &local).await), json!({"targetKind": "localFolder"}));
    assert!(!work::needs_card(&f.state, &git_folder).await);
    assert!(work::card_target(&f.state, &git_folder).await.is_empty());
}

// The card says whose files the approval is about.
#[tokio::test(flavor = "multi_thread")]
async fn a_card_names_the_folder_its_results_go_to() {
    let f = Fixture::new("l6-target").await;
    propose(&f.state, proposal(&f)).await.unwrap();
    let card =
        async |f: &Fixture| f.messages().await.into_iter().rfind(|m| m["type"] == "PLAN_APPROVAL_CARD").unwrap()["planPayload"].clone();
    let named = json!(["localFolder", f.user.file_name().unwrap().to_string_lossy(), f.user.to_string_lossy()]);
    let of = |plan: &Value| json!([plan["targetKind"], plan["targetName"], plan["targetPath"]]);
    assert_eq!(of(&card(&f).await), named);
    // The next stage's card as well.
    f.card("plan_s", json!({"status": "APPROVED", "runId": "run_plan_s", "planningInfo": {"stage": 1}, "remainingStages": [[super::local_run_tests::task()]]}))
        .await;
    stages::offer_next(&f.state, &f.session, "run_plan_s", &"a".repeat(40)).await;
    let next = card(&f).await;
    assert_eq!((&next["previousPlanId"], of(&next)), (&json!("plan_s"), named));
    // A Git project's card is what it always was.
    let _repo = f.on_git("l6-target-repo").await;
    propose(&f.state, proposal(&f)).await.unwrap();
    let plan = card(&f).await;
    assert!(["targetKind", "targetName", "targetPath"].iter().all(|key| plan.get(key).is_none()), "{plan}");
    f.end().await;
}
