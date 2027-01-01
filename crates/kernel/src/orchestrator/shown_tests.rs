//! A yes counts for what the user was shown (`shown.rs`), and for nothing else.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::approve::{self, Refusal};
use super::local_publish_tests::{RUN, contents, three};
use super::local_run_tests::{Fixture, files, task};
use super::{recovery_ops, runs, shown, store};
use crate::local::volume::{Volume, WriteBack};

impl Fixture {
    async fn card_shown(&self) -> Value {
        shown::plan_card(&self.state, &self.session, "plan_a", Some("msg_plan_a"), &json!({})).await.unwrap()
    }

    /// The button of `plan_a`, pressed on a card that showed `digest`.
    async fn press(&self, digest: &Value) -> Result<(), Refusal> {
        let request = json!({"planId": "plan_a", "messageId": "msg_plan_a", "revisionCount": 0, "shown": digest});
        approve::approve(&self.state, &self.session, &request).await
    }

    async fn policy(&self, patch: Value) {
        self.state.db.call(move |conn| store::save_policy(conn, &patch)).await.unwrap();
    }

    async fn nothing_began(&self, head: &str) {
        assert_eq!(self.plan("plan_a").await["status"], "PENDING");
        assert!(self.run(RUN).await.is_none() && self.state.orchestrator.registry().all().is_empty(), "started");
        assert_eq!(self.head().await, head, "the copy was synced for a yes that did not count");
    }
}

/// `refused` names `code`, and the parts in its message are exactly `parts`.
fn says(refused: &Refusal, code: &str, parts: &str) {
    assert_eq!(refused.code, Some(code), "{}", refused.message);
    assert!(refused.message.contains(parts), "{}", refused.message);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_given_before_the_folder_became_the_users_own_does_not_count() {
    let f = Fixture::new("ap1-folder").await;
    f.card("plan_a", json!({})).await;
    // While the folder is a Git project the card says nothing about writing into it.
    std::fs::create_dir(f.user.join(".git")).unwrap();
    let was = f.card_shown().await;
    assert_eq!((&was["kind"], &was["project"]), (&json!("git"), &Value::Null), "{was}");
    std::fs::remove_dir(f.user.join(".git")).unwrap();
    let (head, before) = (f.head().await, files(&f.user));
    std::fs::write(f.user.join("新的.txt"), "还没同步\n").unwrap();
    says(&f.press(&was["digest"]).await.unwrap_err(), shown::CHANGED, "（文件夹和写回的说明）");
    f.nothing_began(&head).await;
    std::fs::remove_file(f.user.join("新的.txt")).unwrap();
    assert_eq!(files(&f.user), before);

    let now = f.card_shown().await;
    assert_eq!((&now["kind"], &now["project"]["path"]), (&json!("localFolder"), &json!(f.user.to_string_lossy())), "{now}");
    assert_eq!((&now["volume"]["writeBack"], &now["limits"]), (&json!("unknown"), &Value::Null));
    f.press(&now["digest"]).await.unwrap();
    assert_eq!(f.run(RUN).await.unwrap()["userApproved"], true);
    // A second press of the same button is the same yes: it starts nothing and is no error.
    f.press(&now["digest"]).await.unwrap();
    assert_eq!(f.state.orchestrator.registry().all().len(), 1);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_that_does_not_say_what_it_is_for_does_not_count() {
    let f = Fixture::new("ap1-missing").await;
    f.card("plan_a", json!({})).await;
    let head = f.head().await;
    for nothing in [Value::Null, json!(""), json!(1), json!({"digest": "x"})] {
        says(&f.press(&nothing).await.unwrap_err(), shown::MISSING, "没有带上卡片当时显示的内容");
    }
    f.nothing_began(&head).await;
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yes_is_for_the_cost_and_the_plan_the_card_told() {
    let f = Fixture::new("ap1-parts").await;
    f.card("plan_a", json!({})).await;
    let head = f.head().await;
    let manual = json!({"targetKind": "cli", "agentId": "gemini", "modelId": "gemini-2.5-pro"});
    for patch in [
        json!({"workerConcurrency": 7}),
        json!({"supervisorPreferredModel": "o3"}),
        json!({"preferFreeForWorkers": false}),
        json!({"fallbackToCheapForWorkers": false}),
        json!({"workerCliOnly": false}),
        json!({"exhaustedThresholdPercent": 50}),
        json!({"maxTokensPerModel": 90_000_000}),
        json!({"manualFallback": manual}),
        json!({"enabled": false}),
    ] {
        let was = f.card_shown().await["digest"].clone();
        f.policy(patch.clone()).await;
        let refused = f.press(&was).await.unwrap_err();
        says(&refused, shown::CHANGED, "派工的费用和并行设置");
        assert!(!refused.message.contains("方案和派给谁"), "{patch}: {}", refused.message);
    }
    // Another member, under the same version number: no code path does that today, and none may.
    let was = f.card_shown().await["digest"].clone();
    let set = async |sql: &'static str| {
        f.state.db.call(move |conn| Ok(conn.execute(sql, [])?)).await.unwrap();
    };
    set("UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.proposedTasks[0].targetAgentId', 'gemini') WHERE id = 'msg_plan_a'").await;
    says(&f.press(&was).await.unwrap_err(), shown::CHANGED, "（方案和派给谁）");
    // The words above the tasks, and who leads the session.
    let was = f.card_shown().await["digest"].clone();
    set("UPDATE messages SET content = '别的方案' WHERE id = 'msg_plan_a'").await;
    says(&f.press(&was).await.unwrap_err(), shown::CHANGED, "（方案和派给谁）");
    let was = f.card_shown().await["digest"].clone();
    set("UPDATE sessions SET supervisor_agent_id = 'opencode'").await;
    says(&f.press(&was).await.unwrap_err(), shown::CHANGED, "方案和派给谁");
    f.nothing_began(&head).await;
    // What the card does not tell does not take the yes back: the title of the session, a message after it.
    let was = f.card_shown().await["digest"].clone();
    set("UPDATE sessions SET title = '别的名字'").await;
    f.policy(json!({})).await;
    assert_eq!(f.card_shown().await["digest"], was);
    f.end().await;
}

// PA1-B's acceptance: advice was read again, the choice on the card was cleared, and a new Enter on the button
// that had never been off approved with the default members.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_with_chosen_members_is_none_without_them() {
    let f = Fixture::new("ap1-chosen").await;
    f.card("plan_a", json!({})).await;
    let head = f.head().await;
    let ask = async |chosen: &Value| shown::plan_card(&f.state, &f.session, "plan_a", None, chosen).await.unwrap()["digest"].clone();
    let press = async |digest: &Value, chosen: &Value| {
        let mut request = json!({"planId": "plan_a", "messageId": "msg_plan_a", "revisionCount": 0, "shown": digest});
        request.as_object_mut().unwrap().extend(chosen.as_object().unwrap().clone());
        approve::approve(&f.state, &f.session, &request).await
    };
    let one = |action: &str, member: &str| json!({"dispatchSelection": {"stamp": "s", "choices": [{"taskId": "a", "action": action, "member": member}]}});
    let (none, gemini) = (json!({}), one("change", "gemini"));
    let others = [
        none.clone(),
        one("change", "kimi"),
        one("accept", "gemini"),
        json!({"teamChoice": {"stamp": "s", "template": {}}}),
        json!({"editedTasks": [{"id": "a", "agentId": "gemini"}]}),
    ];
    for other in &others {
        for (seen, sent) in [(&gemini, other), (other, &gemini)] {
            // Another choice may change who takes over as well.
            says(&press(&ask(seen).await, sent).await.unwrap_err(), shown::CHANGED, "（你在卡片上选的成员");
        }
    }
    f.nothing_began(&head).await;
    // With what the card showed it goes on to the check of the choice itself: "s" is no stamp.
    assert_eq!(press(&ask(&gemini).await, &gemini).await.unwrap_err().code, None);
    press(&ask(&none).await, &none).await.unwrap();
    f.end().await;
}

// The approval waits for the folder's turn and brings the copy up to date after its first look. What
// changes meanwhile is found in the transaction that approves.
#[tokio::test(flavor = "multi_thread")]
async fn what_changes_while_an_approval_waits_is_found_when_it_is_taken() {
    let f = Fixture::new("ap1-within").await;
    f.card("plan_a", json!({})).await;
    let was = f.card_shown().await["digest"].as_str().unwrap().to_string();
    let sid = f.session.clone();
    let card = f.state.db.call(move |conn| store::plan_card(conn, &sid, "plan_a", None)).await.unwrap();
    let mut next = card["planPayload"].clone();
    next["status"] = json!("APPROVED");
    next["runId"] = json!(RUN);
    let looked = shown::disk(&f.state, &f.user.to_string_lossy()).await.unwrap();
    let on = async |sent: Option<String>, disk: Option<Volume>| {
        let tasks = Some(shown::Chosen { tasks: vec![task()], locked: Default::default(), ways: vec![] });
        let yes = shown::Yes { sent, picked: shown::picked(&json!({})), disk, tasks };
        approve::record_approval(&f.state, &f.session, &card, next.clone(), Default::default(), yes).await
    };
    let take = async |sent: Option<String>| on(sent, looked.clone()).await;
    let head = f.head().await;
    f.policy(json!({"workerConcurrency": 7})).await;
    says(&take(Some(was)).await.unwrap_err(), shown::CHANGED, "（派工的费用和并行设置）");
    says(&take(None).await.unwrap_err(), shown::MISSING, "");
    // The disk turns out to be one that results cannot be written back to.
    let now = f.card_shown().await["digest"].as_str().map(str::to_string);
    let bad = Volume { file_system: Some("FAT32".into()), write_back: WriteBack::No, free_bytes: None };
    says(&on(now, Some(bad)).await.unwrap_err(), shown::CHANGED, "（文件夹和写回的说明）");
    f.nothing_began(&head).await;
    let now = f.card_shown().await["digest"].as_str().map(str::to_string);
    assert!(take(now).await.unwrap().is_some());
    assert!(f.run(RUN).await.is_some());
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_nobody_can_approve_has_nothing_to_agree_to() {
    let f = Fixture::new("ap1-none").await;
    f.card("plan_a", json!({"status": "CANCELLED"})).await;
    let ask = async |session: &str, plan: &str| shown::plan_card(&f.state, session, plan, None, &json!({})).await.unwrap_err().status;
    assert_eq!(ask(&f.session, "plan_a").await, StatusCode::CONFLICT);
    assert_eq!(ask(&f.session, "plan_x").await, StatusCode::NOT_FOUND);
    assert_eq!(ask("s_x", "plan_a").await, StatusCode::NOT_FOUND);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_result_is_written_back_only_for_what_the_list_showed() {
    let f = Fixture::new("ap1-write").await;
    f.delivered(three).await;
    let click = async |action: &str, seen: &Value, digest: &Value| {
        let mut request = json!({"action": action, "revision": seen["revision"], "expectedSha": seen["expectedSha"],
            "idempotencyKey": format!("{action}{}{digest}", seen["revision"])});
        if !digest.is_null() {
            request["shown"] = digest.clone();
        }
        if action == "overwrite" {
            request["decisions"] = json!([{"path": "说明.txt", "choice": "keepMine"}]);
        }
        recovery_ops::confirm(&f.state, &f.session, RUN, &request).await
    };
    let first = f.preview().await;
    let (user, run) = (contents(&f.user), f.run(RUN).await.unwrap());
    let refused = click("publish", &first, &Value::Null).await.unwrap_err();
    assert_eq!((refused.status, refused.code), (StatusCode::CONFLICT, Some(shown::MISSING)), "{}", refused.message);
    // The current revision and the same commit, but what was shown is older than the last write-back.
    let mut other = run.clone();
    other["writeBack"] = json!({
        "state": "conflict",
        "canOverwrite": true,
        "message": "说明.txt 冲突",
        "conflicts": [{"path": "说明.txt", "text": "你也改了它", "canUseMember": true}]
    });
    let save = async |run: Value| f.state.db.call(move |conn| runs::save_run(conn, RUN, &run)).await.unwrap();
    save(other).await;
    let seen = f.preview().await;
    for action in ["publish", "overwrite"] {
        let request = json!({"revision": seen["revision"], "expectedSha": seen["expectedSha"]});
        let refused = click(action, &request, &first["shown"]).await.unwrap_err();
        assert_eq!(refused.code, Some(shown::CHANGED), "{}", refused.message);
        assert!(refused.message.contains("（上次写回的情况）"), "{}", refused.message);
    }
    assert_eq!((contents(&f.user), f.preview().await), (user, seen.clone()), "a refused click left something behind");
    // Another result, or another folder, under the same revision.
    let now = f.run(RUN).await.unwrap();
    let digest = seen["shown"].as_str().unwrap().to_string();
    for (key, value, part) in [
        ("goal", json!("别的目标"), "（要写回的成果）"),
        ("candidateSha", json!("0".repeat(40)), "（要写回的成果）"),
        ("candidateBranch", json!("别的"), "（要写回的成果）"),
        ("workspaceKey", json!(f.user.parent().unwrap().to_string_lossy()), "（写到哪个文件夹）"),
    ] {
        let (mut run, sent) = (now.clone(), digest.clone());
        run[key] = value;
        let refused = f.state.db.call(move |conn| shown::check_write_back(conn, &run, Some(&sent))).await.unwrap_err();
        assert_eq!(refused.code, Some(shown::CHANGED), "{key}");
        assert!(refused.message.contains(part), "{key}: {}", refused.message);
    }
    click("publish", &seen, &seen["shown"]).await.unwrap();
    // The same click again is the same yes, although what the list would show now is something else.
    let (written, sent) = (f.run(RUN).await.unwrap(), digest.clone());
    let other = f.state.db.call(move |conn| shown::check_write_back(conn, &written, Some(&sent))).await;
    assert_eq!(other.unwrap_err().code, Some(shown::CHANGED));
    assert_eq!(click("publish", &seen, &seen["shown"]).await.unwrap()["duplicate"], true);
    assert_eq!(f.run(RUN).await.unwrap()["phase"], "PUBLISHED");
    f.finished().await;
}

// A typed yes has no card in front of it: it counts with what the card showed, which the UI sends along.
#[tokio::test(flavor = "multi_thread")]
async fn typing_approves_nothing_without_what_the_card_showed() {
    let f = Fixture::new("ap1-typed").await;
    let _repo = f.on_git("ap1-typed-repo").await;
    f.card("plan_a", json!({})).await;
    let was = f.card_shown().await["digest"].clone();
    f.policy(json!({"workerConcurrency": 7})).await;
    for (sent, why) in [(None, "请在卡片上看过说明"), (Some(&was), "（派工的费用和并行设置）")] {
        let refused = f.type_in_shown("确认方案", sent.and_then(Value::as_str)).await.unwrap_err();
        assert!(refused.contains(why), "{refused}");
    }
    assert_eq!(f.plan("plan_a").await["status"], "PENDING");
    assert!(f.run(RUN).await.is_none());
    f.type_in_shown("确认方案", f.card_shown().await["digest"].as_str()).await.unwrap();
    assert!(f.run(RUN).await.is_some());
    f.end().await;
}
