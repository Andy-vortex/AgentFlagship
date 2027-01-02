//! What becomes of a passed result when no plan stands behind the run (`@member`, the MCP tool), from the real
//! entries to the end with stand-in tools, and beside it a plan that started by itself and one the user approved.
//!
//! Nothing of it is written or merged, since nobody said yes to it, and nothing offers to. Its user is told so, and where
//! it is with a command that gets it from there; the recovery list shows it until they put it away.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::budget::Planned;
use super::complexity::{Assessment, Level};
use super::kept_refs::tests::{SHELLS, commands, paste};
use super::plan_json::Draft;
use super::plans::{Proposal, Routing, UserRequest, propose};
use super::position_accept_tests::{Env, LIMIT, has};
use super::recovery_state::{RunDecision, decision_of};
use super::{approve, chat, control, delivery, git_run, recovery, recovery_matrix_tests, recovery_ops, shown, store};
use crate::consent::{self, CommandSet};
use crate::local::mirror::{self, Area};
use crate::local::registry::{self, Consent, Status};
use crate::local::scan::{Native, ScanOptions};
use crate::repo;

const FILE: &str = "a1.txt";

/// A session without plan approval on a registered folder of the user's, checks and review allowed.
async fn on_a_local_folder() -> (Env, PathBuf, PathBuf) {
    let mut e = Env::new().await;
    let made = e.f.root.join("我的 资料");
    std::fs::create_dir(&made).unwrap();
    let user = git_run::realpath(&made).unwrap();
    std::fs::write(user.join("package.json"), json!({"name": "local", "scripts": {"test": "node check.cjs"}}).to_string()).unwrap();
    std::fs::write(user.join("check.cjs"), "").unwrap();
    std::fs::write(user.join("别的.txt"), "别的\n").unwrap();
    let (dir, root) = (e.f.data_dir.clone(), user.clone());
    let (project, session) = e
        .state
        .db
        .call(move |conn| {
            let key = root.to_string_lossy().into_owned();
            let project = registry::register(conn, &dir, &root, Consent { at: 1, text_hash: "h" }).unwrap();
            let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: Some(false) };
            let session = repo::create_session(conn, new, &key, "claude")?;
            let policy =
                json!({"enabled": false, "approvedVerificationChecksByWorkspace": {&key: ["test"]}, "cliReviewByWorkspace": {&key: true}});
            store::save_policy(conn, &policy)?;
            let set = CommandSet {
                workspace_key: key,
                source: consent::PACKAGE_SCRIPTS_SOURCE.into(),
                origin: consent::PACKAGE_SCRIPTS_ORIGIN.into(),
                commands: vec![consent::Command { name: "test".into(), command: "node check.cjs".into() }],
            };
            let asked = consent::check_commands(conn, &set)?;
            consent::decide(conn, asked["id"].as_str().unwrap(), true, asked["contentHash"].as_str().unwrap())?;
            let sid = session["id"].as_str().unwrap().to_string();
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                 VALUES ('m_user', ?1, 'user', '用户', 'USER_TEXT', '写 a1.txt', '[]', 1)",
                [&sid],
            )?;
            Ok((project, sid))
        })
        .await
        .unwrap();
    let area = Area::new(project.mirror_path.parent().unwrap(), &user).unwrap();
    mirror::import(&area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap();
    let id = project.id.clone();
    e.state.db.call(move |conn| Ok(registry::set_status(conn, &id, Status::Ready, "")?)).await.unwrap();
    e.f.session_id = session;
    (e, user, project.mirror_path)
}

async fn runs_of(e: &Env) -> Vec<Value> {
    let sid = e.f.session_id.clone();
    e.state.db.call(move |conn| repo::list_managed_runs(conn, Some(&sid))).await.unwrap()
}

/// The run that is not one of `known`, once its end is stored and it is put away.
async fn ended(e: &Env, known: &[String]) -> Value {
    let began = Instant::now();
    loop {
        let new = runs_of(e).await.into_iter().find(|r| !known.iter().any(|k| r["runId"] == k.as_str()));
        if let Some(run) = &new
            && run["settled"] == true
            && e.state.orchestrator.registry().run(run["runId"].as_str().unwrap()).is_none_or(|(_, c)| c.feedback.load(Ordering::SeqCst))
        {
            return run.clone();
        }
        assert!(began.elapsed() < LIMIT, "the run did not end: {new:?}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// What `GET /api/sessions/{id}/recoveries` has of `run`.
async fn listed(e: &Env, run: &Value) -> Value {
    let sid = e.f.session_id.clone();
    let session = e.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let all = recovery::previews(&e.state, &session, &runs_of(e).await).await.unwrap();
    all.into_iter().find(|p| p["runId"] == run["runId"]).unwrap_or(Value::Null)
}

/// The message the end of `run` came with.
async fn told(e: &Env, run: &Value) -> String {
    let id = run["feedbackId"].as_str().unwrap().to_string();
    let message = e.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap();
    assert_eq!(message["type"], "EXECUTION_FEEDBACK", "{message}");
    message["content"].as_str().unwrap().to_string()
}

async fn click(e: &Env, run: &Value, seen: &Value, action: &str) -> Result<Value, crate::error::ApiError> {
    let id = run["runId"].as_str().unwrap();
    let mut request = json!({"action": action, "revision": seen["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": format!("{action}-{id}")});
    if seen["shown"].is_string() {
        request["shown"] = seen["shown"].clone();
    }
    if action == "overwrite" {
        request["decisions"] = json!([{"path": FILE, "choice": "keepMine"}]);
    }
    recovery_ops::confirm(&e.state, &e.f.session_id, id, &request).await
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum By {
    Mention,
    Mcp,
}

impl By {
    fn task(self) -> &'static str {
        match self {
            By::Mention => "direct",
            By::Mcp => "task_1",
        }
    }

    /// Gives the task to a member. What the stand-in does is in the script already.
    async fn start(self, e: &Env) {
        match self {
            By::Mention => {
                let request = UserRequest { content: "@codex 写 a1.txt".into(), disable_prerequisites: true, ..Default::default() };
                chat::orchestrate(&e.state, &e.f.session_id, request, vec![], "m_user").await.unwrap();
            }
            By::Mcp => {
                let args = json!({"agent_id": "codex", "task_title": "写文件", "execution_spec": "写 a1.txt", "target_files": [FILE]});
                crate::mcp::tools::dispatch_worker(&e.state, &args, &e.f.session_id).await.unwrap();
            }
        }
    }
}

async fn by_a_plan(e: &Env, asks: bool) {
    e.write_script(&[("t1", &[FILE], 0)], "PASS");
    let task = json!({"id": "t1", "agentId": "codex", "agentName": "codex", "title": "写文件", "executionSpec": "写 a1.txt", "targetFiles": [FILE],
        "writeScope": [FILE], "role": "implement", "acceptanceCriteria": ["有文件"], "dependsOn": []});
    let plan = Proposal {
        session_id: e.f.session_id.clone(),
        supervisor: "claude".into(),
        supervisor_name: "Claude".into(),
        planned: Planned {
            draft: Draft { plan_markdown: "方案".into(), proposed_tasks: vec![task], ..Draft::default() },
            diagnostics: vec![],
            info: json!({"stage": 1, "attempts": []}),
        },
        origin_message_id: "m_user".into(),
        original_goal: "写 a1.txt".into(),
        attachment_ids: vec![],
        disable_prerequisites: true,
        assessment: Assessment { mode: "auto".into(), level: Level::Low, score: 0, reasons: vec![] },
        routes: Routing { policy: Value::Null, supervisor_route: None, worker_preview: None },
        existing_message_id: None,
        require_approval: asks,
        attachments: vec![],
        skill_name: None,
        prerequisite_names: vec![],
    };
    propose(&e.state, plan).await.unwrap();
}

/// Every file below `dir` but those of Git, with what is in it.
fn files_in(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for one in std::fs::read_dir(dir).unwrap().map(|one| one.unwrap().path()) {
        match one.is_dir() {
            true if one.file_name().unwrap() == ".git" => {}
            true => found.extend(files_in(&one)),
            false => found.push((one.clone(), std::fs::read(&one).unwrap())),
        }
    }
    found.sort();
    found
}

async fn stored(e: &Env, run: &Value) -> Value {
    let id = run["runId"].as_str().unwrap().to_string();
    e.state.db.call(move |conn| super::runs::get_run(conn, &id)).await.unwrap().unwrap()
}

/// Its card is there to look at and to put away, says where the result is, and a click on anything else is refused with
/// just that.
async fn is_shown(e: &Env, run: &Value) -> String {
    let local = run["targetKind"] == "localFolder";
    let seen = listed(e, run).await;
    assert_eq!(seen["actions"], json!(["end"]), "{seen}");
    let why = seen["reason"].as_str().unwrap();
    assert!(why.starts_with("已通过复核。") && !why.contains("中断") && !why.contains("历史记录"), "{why}");
    assert!(why.contains(if local { "也不能写回" } else { "也不能合入" }) && why.contains("保留现场并结束"), "{why}");
    assert!(why.contains(run["candidateBranch"].as_str().unwrap()), "{why}");
    // The end of the run puts this folder away, if only a moment later.
    assert!(!why.contains(run["candidatePath"].as_str().unwrap()) && !why.contains("工作目录"), "{why}");
    assert_eq!(seen["tasks"][0]["title"].as_str().map(str::is_empty), Some(false), "{seen}");
    for action in ["publish", "overwrite", "resume", "prepare"] {
        let refused = click(e, run, &seen, action).await.unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code), (409, Some("RECOVERY_CONFLICT")), "{action}: {}", refused.message);
        assert_eq!(refused.message, why, "{action}");
    }
    why.to_string()
}

/// A passed run without a plan in the project `folder`, `copy` being where Git works. What its user is told.
async fn is_told_and_kept(e: &Env, run: &Value, folder: &Path, copy: &Path) -> String {
    let local = run["targetKind"] == "localFolder";
    assert_eq!((&run["review"]["passed"], &run["quality"]["state"]), (&json!(true), &json!("passed")), "{run}");
    let told = told(e, run).await;
    assert_eq!(run["phase"], "REVIEWED", "{told}\n{run}");
    // What the review was held against is on record, and no yes of the user is.
    assert_eq!(run["tasks"].as_array().map(Vec::len), Some(1), "{run}");
    let key = run["workspaceKey"].as_str().unwrap();
    assert_eq!(run["policy"]["approvedVerificationChecksByWorkspace"][key], json!(["test"]), "{run}");
    assert!(run["repository"].is_string() && run["originalBranch"].is_string(), "{run}");
    assert_eq!((&run["planId"], &run["userApproved"], &run["allowAutoPublish"]), (&Value::Null, &Value::Null, &json!(false)), "{run}");
    let (one, two) = (run.clone(), run.clone());
    assert!(e.state.db.call(move |conn| Ok(recovery::assert_approved(conn, &one))).await.unwrap().is_err(), "taken for approved");
    assert_eq!((decision_of(&two), recovery::undecided(&two)), (RunDecision::ViewOrEndOnly, false), "it holds the folder");

    let (not_done, lies) = match local {
        true => ("程序没有写回你的文件夹。", ["已写回", "点“写回文件夹”"]),
        false => ("程序没有合入。", ["已合入", "点“合入候选提交”"]),
    };
    assert!(told.starts_with("主控验收通过。") && told.contains(not_done) && told.contains("直接派给成员"), "{told}");
    assert!(!told.contains("中断") && lies.iter().all(|lie| !told.contains(lie)), "{told}");
    assert!(told.contains("恢复区里有这一轮"), "{told}");
    let (branch, sha) = (run["candidateBranch"].as_str().unwrap(), run["candidateSha"].as_str().unwrap());
    assert_eq!(told.matches(branch).count(), if local { 2 } else { 3 }, "{told}");
    assert!(told.contains(&sha[..12]) && told.contains(if local { "内部副本" } else { "这个项目的候选分支" }), "{told}");
    // It is there. Its folder is put away, and nobody says that it is in one.
    assert_eq!(recovery_matrix_tests::git(copy, &["rev-parse", branch]), sha);
    assert_ne!(sha, run["originalSha"].as_str().unwrap());
    let (live, _) = e.state.orchestrator.registry().run(run["runId"].as_str().unwrap()).unwrap();
    drop(live.lock().await);
    let path = run["candidatePath"].as_str().unwrap();
    assert!(!Path::new(path).exists() && !told.contains(path), "{told}");
    assert!(!folder.join(FILE).exists(), "written without the user");

    let receipt = delivery::live(run).await;
    let says = ["reason", "review", "integration", "execution"].map(|key| receipt[key].as_str().unwrap());
    assert_eq!(says, ["PASSED_NOT_MERGED", "passed", "none", "returned"], "{receipt}");
    assert_eq!((&receipt["canCheck"], &receipt["attention"]), (&json!(false), &json!(true)), "{receipt}");
    let why = is_shown(e, run).await;
    let place = &told[told.find("成果在").unwrap()..told.find("恢复区里有这一轮").unwrap()];
    assert!(why.contains(place), "the card says something else: {why}\n{told}");
    told
}

/// The two entries one after the other: the first keeps the folder from nobody, and the next round takes nothing from it.
async fn without_a_plan(e: &Env, folder: &Path, copy: &Path) -> Vec<(Value, String)> {
    let before = files_in(folder);
    let mut all: Vec<(Value, String)> = Vec::new();
    for by in [By::Mention, By::Mcp] {
        e.write_script(&[(by.task(), &[FILE], 0)], "PASS");
        by.start(e).await;
        let known: Vec<String> = all.iter().map(|(run, _)| run["runId"].as_str().unwrap().to_string()).collect();
        let run = ended(e, &known).await;
        assert_eq!(run["taskWays"][by.task()], if by == By::Mention { "mention" } else { "mcp" }, "{run}");
        let told = is_told_and_kept(e, &run, folder, copy).await;
        all.push((run, told));
    }
    assert_eq!(files_in(folder), before, "the project was touched");
    for (run, _) in &all {
        is_shown(e, run).await;
    }
    all
}

/// The user puts `run` away: it is out of the list, and the result is where it was.
async fn is_put_away(e: &Env, run: &Value, copy: &Path) {
    let seen = listed(e, run).await;
    click(e, run, &seen, "end").await.unwrap();
    let over = stored(e, run).await;
    assert_eq!((&over["phase"], listed(e, &over).await), (&json!("ENDED"), Value::Null), "{over}");
    assert_eq!(
        recovery_matrix_tests::git(copy, &["rev-parse", run["candidateBranch"].as_str().unwrap()]),
        run["candidateSha"].as_str().unwrap()
    );
    let refused = click(e, &over, &over, "publish").await.unwrap_err();
    assert_eq!(refused.status.as_u16(), 409, "{}", refused.message);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_without_a_plan_is_kept_beside_the_folder_and_said_to_be() {
    let (mut e, user, mirror) = on_a_local_folder().await;
    let all = without_a_plan(&e, &user, &mirror).await;
    // What is told is pasted as it is.
    let before = files_in(&user);
    for (run, told) in &all {
        let get = commands(told, "取回：").remove(0);
        paste(SHELLS[0], &e.f.root, &get).unwrap();
        let tag = run["candidateBranch"].as_str().unwrap().rsplit('-').next().unwrap();
        let beside = user.parent().unwrap().join(format!("我的 资料-取回-{tag}"));
        let task = run["tasks"][0]["id"].as_str().unwrap();
        assert_eq!(std::fs::read_to_string(beside.join(FILE)).unwrap(), format!("{task} PASS 0\n"));
        assert_eq!(std::fs::read(beside.join("别的.txt")).unwrap(), std::fs::read(user.join("别的.txt")).unwrap());
    }
    assert_eq!(files_in(&user), before, "taking it out touched the folder");

    // A plan nobody approved, in the same folder: it is told of the button, and the button is there and writes.
    let known: Vec<String> = all.iter().map(|(run, _)| run["runId"].as_str().unwrap().to_string()).collect();
    by_a_plan(&e, false).await;
    let auto = ended(&e, &known).await;
    assert_eq!(
        (&auto["phase"], &auto["userApproved"], &auto["allowAutoPublish"]),
        (&json!("REVIEWED"), &Value::Null, &json!(true)),
        "{auto}"
    );
    let told = told(&e, &auto).await;
    assert!(told.contains("这个方案没有经过你批准，写回要你点头。请在恢复区点“写回文件夹”确认。"), "{told}");
    assert!(!user.join(FILE).exists(), "written before the click");
    let seen = listed(&e, &auto).await;
    assert!(has(&seen, "publish") && has(&seen, "end"), "{seen}");
    assert_eq!(delivery::project(&auto)["reason"], "AWAITING_MERGE");
    click(&e, &auto, &seen, "publish").await.unwrap();
    assert_eq!(std::fs::read_to_string(user.join(FILE)).unwrap(), "t1 PASS 0\n");

    // The folder has moved on, and the program was closed: both are where they were said to be.
    e.restart().await;
    for (run, _) in &all {
        let run = stored(&e, run).await;
        is_shown(&e, &run).await;
        assert_eq!(delivery::live(&run).await["reason"], "PASSED_NOT_MERGED");
        is_put_away(&e, &run, &mirror).await;
    }
    e.f.shutdown_current().await;
}

/// The plan of the user: what was given to a member straight away changes nothing for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_plan_the_user_approved_is_written_back_as_ever() {
    let (mut e, user, _) = on_a_local_folder().await;
    by_a_plan(&e, true).await;
    let sid = e.f.session_id.clone();
    let messages = e.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    let card = messages.into_iter().find(|m| m["type"] == "PLAN_APPROVAL_CARD").unwrap();
    let (plan, id) = (card["planPayload"]["planId"].as_str().unwrap(), card["id"].as_str().unwrap());
    let seen = shown::plan_card(&e.state, &e.f.session_id, plan, Some(id), &json!({})).await.unwrap();
    let yes = json!({"planId": plan, "messageId": id, "revisionCount": 0, "shown": seen["digest"]});
    approve::approve(&e.state, &e.f.session_id, &yes).await.map_err(|refused| refused.message).unwrap();
    let run = ended(&e, &[]).await;
    let told = told(&e, &run).await;
    assert_eq!((&run["phase"], &run["userApproved"]), (&json!("PUBLISHED"), &json!(true)), "{told}");
    assert!(!told.contains("直接派给成员") && !told.contains("取回："), "{told}");
    assert_eq!(std::fs::read_to_string(user.join(FILE)).unwrap(), "t1 PASS 0\n");
    assert_eq!(delivery::project(&run)["reason"], "MERGED");
    e.f.shutdown_current().await;
}

async fn on_a_git_project() -> Env {
    let e = Env::new().await;
    let sid = e.f.session_id.clone();
    let prepare = move |conn: &mut rusqlite::Connection| {
        conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [&sid])?;
        Ok(())
    };
    e.state.db.call(prepare).await.unwrap();
    e
}

#[tokio::test(flavor = "multi_thread")]
async fn a_passed_result_without_a_plan_stays_on_its_branch_in_a_git_project() {
    let mut e = on_a_git_project().await;
    let (folder, head) = (e.f.workspace.clone(), e.f.head());
    let all = without_a_plan(&e, &folder, &folder).await;
    assert_eq!(e.f.head(), head, "merged by itself");
    // The user merges one of them, with what they were told.
    let (run, told) = &all[1];
    let change = paste(SHELLS[0], &e.f.root, &commands(told, "先看改动：")[0]).unwrap();
    assert!(change.contains("+task_1 PASS 0"), "{change}");
    paste(SHELLS[0], &e.f.root, &commands(told, "合进项目现在所在的分支：")[0]).unwrap();
    assert_eq!(std::fs::read_to_string(folder.join(FILE)).unwrap(), "task_1 PASS 0\n");
    for (run, _) in &all {
        is_shown(&e, run).await;
        assert_eq!(delivery::live(run).await["reason"], "PASSED_NOT_MERGED", "the project went on, and the result is as good as it was");
    }
    is_put_away(&e, run, &folder).await;
    // The branch of the other one is gone on with, and then deleted: no command for what is not there.
    let run = &all[0].0;
    let (branch, sha) = (run["candidateBranch"].as_str().unwrap(), run["candidateSha"].as_str().unwrap());
    recovery_matrix_tests::git(&folder, &["branch", "-f", branch, &head]);
    let moved = is_shown(&e, run).await;
    assert!(moved.contains("后来变过") && commands(&moved, "合进项目现在所在的分支：")[0].ends_with(sha), "{moved}");
    recovery_matrix_tests::git(&folder, &["branch", "-D", branch]);
    let gone = is_shown(&e, run).await;
    assert!(gone.contains("已经不在了") && gone.contains(sha) && !gone.contains("git -C"), "{gone}");
    e.f.shutdown_current().await;
}

/// What did not pass, was not finished, or was stopped is told as ever, and has no card of this kind.
#[tokio::test(flavor = "multi_thread")]
async fn what_did_not_pass_without_a_plan_is_told_as_ever() {
    for local in [true, false] {
        let (mut e, folder) = if local {
            let (e, user, _) = on_a_local_folder().await;
            (e, user)
        } else {
            let e = on_a_git_project().await;
            let folder = e.f.workspace.clone();
            (e, folder)
        };
        let before = files_in(&folder);
        let mut known = Vec::new();
        for (by, exit, verdict, phase, words) in [
            (By::Mention, 0, "BLOCKED", "BLOCKED", "证据检查未完成或主控无法确认，候选未合入。"),
            (By::Mcp, 0, "BLOCKED", "BLOCKED", "证据检查未完成或主控无法确认，候选未合入。"),
            (By::Mention, 1, "PASS", "BLOCKED", "本轮存在未完成或未交付任务，未合入。"),
            (By::Mcp, 1, "PASS", "BLOCKED", "本轮存在未完成或未交付任务，未合入。"),
            (By::Mention, 0, "stopped", "INTERRUPTED", "本轮已取消"),
            (By::Mcp, 0, "stopped", "INTERRUPTED", "本轮已取消"),
        ] {
            let what = format!("local={local} {by:?} {exit} {verdict}");
            e.write_script(&[(by.task(), &[FILE], exit)], verdict);
            if verdict == "stopped" {
                let hangs = json!({"workers": [{"match": format!("[执行单] {} ", by.task()), "hang": true}]});
                std::fs::write(e.f.root.join("script.json"), hangs.to_string()).unwrap();
            }
            by.start(&e).await;
            if verdict == "stopped" {
                let began = Instant::now();
                while !runs_of(&e)
                    .await
                    .iter()
                    .any(|r| r["phase"] == "RUNNING" && !known.contains(&r["runId"].as_str().unwrap().to_string()))
                {
                    assert!(began.elapsed() < LIMIT, "{what}: did not begin");
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                control::stop_session(&e.state, &e.f.session_id).await.map_err(|e| e.message).unwrap();
            }
            let run = ended(&e, &known).await;
            let told = told(&e, &run).await;
            assert_eq!(run["phase"], phase, "{what}: {told}");
            assert!(
                told.contains(words) && !told.contains("复核通过") && !told.contains("验收通过") && !told.contains("取回："),
                "{what}: {told}"
            );
            assert_ne!(delivery::project(&run)["reason"], "PASSED_NOT_MERGED", "{what}");
            let seen = listed(&e, &run).await;
            assert!(!seen["reason"].as_str().unwrap_or_default().contains("已通过复核") && !has_landing(&seen), "{what}: {seen}");
            known.push(run["runId"].as_str().unwrap().to_string());
        }
        assert_eq!(files_in(&folder), before);
        e.f.shutdown_current().await;
    }
}

fn has_landing(seen: &Value) -> bool {
    seen.is_object() && super::recovery_state::has_landing_action(seen)
}
