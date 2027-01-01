//! DLV2D, invariant U with nothing pretended: two rounds of one project, each approved on its card, done by a scripted
//! member, reviewed and merged (a Git project) or written back (a local folder). The candidate cannot take the first
//! one, as a commit hook turns it down. What is left of it and the second round do not touch each other, whichever is
//! over first.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::dlv2d_tests::{git_ok, pin_kept_ref, session_previews};
use super::kept_refs::tests::{SHELLS, commands, paste};
use super::local_run_tests::files;
use super::position_accept_tests::{Env, LIMIT};
use super::recovery_state::{RunDecision, decision_of};
use super::{approve, carry_on, dispatch, recovery, recovery_ops, runs, store};
use crate::consent::{self, Command, CommandSet};
use crate::local::mirror::{self, Area};
use crate::local::registry::{self, Consent, Status};
use crate::local::scan::{Native, ScanOptions};
use crate::repo;

struct Project {
    e: Env,
    /// The user's folder. `git`: where the commits are, the same for a Git project.
    folder: PathBuf,
    git: PathBuf,
    session: String,
    local: bool,
}

const NOTE: &str = "note.txt";

impl Project {
    async fn new(local: bool) -> Project {
        let e = Env::new().await;
        if !local {
            let ws = e.f.workspace.clone();
            std::fs::write(ws.join(NOTE), "base\n").unwrap();
            git_ok(&ws, &["add", "--", NOTE]).await;
            git_ok(&ws, &["commit", "-qm", "note"]).await;
            let session = e.f.session_id.clone();
            return Project { e, folder: ws.clone(), git: ws, session, local };
        }
        let folder = e.f.root.join("user-folder");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(NOTE), "base\n").unwrap();
        std::fs::write(folder.join("package.json"), json!({"name": "rounds", "scripts": {"test": "node check.cjs"}}).to_string()).unwrap();
        std::fs::write(folder.join("check.cjs"), "").unwrap();
        let (data, root) = (e.f.data_dir.clone(), folder.clone());
        let (project, session) = e
            .state
            .db
            .call(move |conn| {
                let project = registry::register(conn, &data, &root, Consent { at: 1, text_hash: "h" }).unwrap();
                let new =
                    repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: Some(true) };
                let key = root.to_string_lossy().into_owned();
                let session = repo::create_session(conn, new, &key, "claude")?;
                let policy = json!({"approvedVerificationChecksByWorkspace": {&key: ["test"]}, "cliReviewByWorkspace": {&key: true}});
                store::save_policy(conn, &policy)?;
                let set = CommandSet {
                    workspace_key: key,
                    source: consent::PACKAGE_SCRIPTS_SOURCE.into(),
                    origin: consent::PACKAGE_SCRIPTS_ORIGIN.into(),
                    commands: vec![Command { name: "test".into(), command: "node check.cjs".into() }],
                };
                let asked = consent::check_commands(conn, &set)?;
                consent::decide(conn, asked["id"].as_str().unwrap(), true, asked["contentHash"].as_str().unwrap())?;
                Ok((project, session["id"].as_str().unwrap().to_string()))
            })
            .await
            .unwrap();
        let area = Area::new(project.mirror_path.parent().unwrap(), &folder).unwrap();
        mirror::import(&area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap();
        let id = project.id.clone();
        e.state.db.call(move |conn| Ok(registry::set_status(conn, &id, Status::Ready, "")?)).await.unwrap();
        Project { e, folder, git: project.mirror_path, session, local }
    }

    /// What the member of the next round writes. It ends once `flag` is there.
    fn script(&self, text: &str, flag: &str) {
        let script = json!({"review": {"verdict": "PASS"}, "workers": [
            {"match": "[执行单] t1 ", "write": {NOTE: text}, "lines": ["已写入，完成。"], "lineDelayMs": 1, "waitForFile": flag}]});
        std::fs::write(self.e.f.root.join("script.json"), script.to_string()).unwrap();
    }

    async fn approve(&self, plan: &str) -> Result<(), String> {
        let task = json!({"id": "t1", "title": "改说明", "role": "implement", "agentId": "codex", "agentName": "codex",
            "executionSpec": "写文件", "targetFiles": [NOTE], "writeScope": [NOTE], "acceptanceCriteria": ["有文件"], "dependsOn": []});
        let payload = json!({"planId": plan, "status": "PENDING", "revisionCount": 0, "originMessageId": format!("u_{plan}"),
            "originalGoal": "写文件", "attachmentIds": [], "disablePrerequisites": true, "planMarkdown": "方案", "proposedTasks": [task],
            "graphVersion": 1, "thinkingLevel": "medium", "thinkingMode": "auto"});
        let (sid, id) = (self.session.clone(), plan.to_string());
        self.e
            .state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                     VALUES ('u_' || ?1, ?2, 'user', '用户', 'USER_TEXT', '写文件', '[]', 10)",
                    [&id, &sid],
                )?;
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                     VALUES ('m_' || ?1, ?2, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?3, 11)",
                    [&id, &sid, &payload.to_string()],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        approve::as_shown(&self.e.state, &self.session, &json!({"planId": plan, "messageId": format!("m_{plan}"), "revisionCount": 0}))
            .await
    }

    /// Until the member of a round has written its file and waits for `flag`.
    async fn member_waits(&self, flag: &str) {
        let log = self.e.f.root.join("stub-calls.log");
        let waits = || {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            text.lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .any(|v| v["event"] == "waiting-file" && v["file"].as_str().is_some_and(|f| f.ends_with(flag)))
        };
        let began = Instant::now();
        while !waits() {
            assert!(began.elapsed() < LIMIT, "the member of {flag} never came to its end");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    fn let_go(&self, flag: &str) {
        std::fs::write(self.e.f.root.join(flag), "").unwrap();
    }

    async fn run(&self, plan: &str) -> Value {
        let id = format!("run_{plan}");
        self.e.state.db.call(move |conn| runs::get_run(conn, &id)).await.unwrap().unwrap()
    }

    /// The run of `plan`, once it has reported its end and put everything away.
    async fn over(&self, plan: &str) -> Value {
        let id = format!("run_{plan}");
        let began = Instant::now();
        loop {
            match self.e.state.orchestrator.registry().run(&id) {
                None => return self.run(plan).await,
                Some((live, ctl)) if ctl.feedback.load(Ordering::SeqCst) => {
                    drop(live.lock().await);
                    return self.run(plan).await;
                }
                Some(_) => {}
            }
            assert!(began.elapsed() < LIMIT, "{plan} did not end: {}", self.run(plan).await);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Whether commits in this project are turned down.
    async fn turn_commits_down(&self, yes: bool) {
        let hooks = self.e.f.root.join("no-commit");
        if !yes {
            return drop(git_ok(&self.git, &["config", "core.hooksPath", &self.e.f.root.join("no-hooks").to_string_lossy()]).await);
        }
        std::fs::create_dir_all(&hooks).unwrap();
        let file = hooks.join("pre-commit");
        std::fs::write(&file, "#!/bin/sh\necho turned down by the test >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git_ok(&self.git, &["config", "core.hooksPath", &hooks.to_string_lossy()]).await;
    }

    /// The first round, up to its end: its member delivered, and the candidate could not take it.
    async fn refused_round(&self) -> Left {
        self.script("第一轮\n", "go-a");
        self.approve("a").await.unwrap();
        self.member_waits("go-a").await;
        let (live, _) = self.e.state.orchestrator.registry().run("run_a").unwrap();
        let base = live.lock().await.candidate_sha.clone();
        let (kept, tip) = pin_kept_ref(&self.git, &base, "run_a", "att-kept", NOTE, "kept before rework\n").await;
        live.lock().await.evidence.insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "ref": kept, "sha": tip}]));
        self.turn_commits_down(true).await;
        self.let_go("go-a");
        let run = self.over("a").await;
        self.turn_commits_down(false).await;
        assert_eq!(run["phase"], "BLOCKED", "{run}");
        assert_eq!((decision_of(&run), recovery::undecided(&run)), (RunDecision::ViewOrEndOnly, false), "{run}");
        let last = run["attempts"].as_array().unwrap().last().unwrap().clone();
        assert!(last["refused"].is_string(), "{run}");
        let path = |v: &Value| PathBuf::from(v.as_str().unwrap());
        let (candidate, member) = (path(&run["candidatePath"]), path(&last["path"]));
        assert_eq!(std::fs::read_to_string(member.join(NOTE)).unwrap(), "第一轮\n");
        let branches = [&run["candidateBranch"], &last["branch"]].map(|b| b.as_str().unwrap().to_string()).to_vec();
        let mut left = Left { candidate, member, kept, branches, was: vec![], card: Value::Null };
        left.was = self.look(&left).await;
        left.card = self.card(&left).await;
        left
    }

    /// Everything the first round has left: its two folders file by file, and where its branches and kept commit are.
    async fn look(&self, left: &Left) -> Vec<String> {
        let mut all: Vec<String> = [&left.candidate, &left.member].iter().flat_map(|dir| files(dir)).map(|f| format!("{f:?}")).collect();
        assert!(all.len() > 2);
        for name in left.branches.iter().map(|b| format!("refs/heads/{b}")).chain([left.kept.clone()]) {
            all.push(format!("{name} {}", git_ok(&self.git, &["rev-parse", &name]).await));
        }
        all
    }

    /// The card of the first round, which has to say everything that is there.
    async fn card(&self, left: &Left) -> Value {
        let all = session_previews(&self.e.state, &self.session).await;
        let card = all.iter().find(|p| p["runId"] == "run_a").expect("the first round is on no card").clone();
        assert_eq!(card["actions"], json!(["end"]), "{card}");
        let (row, reason) = (&card["tasks"][0], card["reason"].as_str().unwrap());
        assert_eq!((&row["status"], &row["files"]), (&json!("blocked"), &json!([NOTE])), "{card}");
        assert!(row["diff"].as_str().unwrap().contains("第一轮"), "{card}");
        for there in [left.member.to_string_lossy().as_ref(), left.kept.as_str(), "没能收进候选"] {
            assert!(reason.contains(there), "{there}: {card}");
        }
        card
    }

    async fn end_first(&self, left: &Left) {
        let card = self.card(left).await;
        let click = json!({"action": "end", "revision": card["revision"], "expectedSha": card["expectedSha"], "idempotencyKey": "end-a"});
        let said = recovery_ops::confirm(&self.e.state, &self.session, "run_a", &click).await.unwrap();
        assert_eq!(said["ok"], true, "{said}");
        assert_eq!(self.run("a").await["phase"], "ENDED");
        assert!(session_previews(&self.e.state, &self.session).await.iter().all(|p| p["runId"] != "run_a"));
        assert_eq!(self.look(left).await, left.was, "the end took something of what it says it keeps");
    }

    /// The second round, up to its member's wait. `left`: the first is still on its card then.
    async fn second_starts(&self, left: Option<&Left>) {
        self.script("第二轮\n", "go-b");
        self.approve("b").await.expect("the first round stands in the way of the next");
        dispatch::schedule(&self.e.state);
        self.member_waits("go-b").await;
        if let Some(left) = left {
            assert_eq!(self.card(left).await, left.card, "while the next round works");
        }
    }

    /// It had a rework too: its merge deletes what was kept of that, and takes back what was said of it, and of no other.
    async fn second_lands(&self) {
        let (live, _) = self.e.state.orchestrator.registry().run("run_b").unwrap();
        let base = live.lock().await.candidate_sha.clone();
        let (own, tip) = pin_kept_ref(&self.git, &base, "run_b", "att-own", NOTE, "kept of the second\n").await;
        live.lock().await.evidence.insert(carry_on::KEPT_REFS.into(), json!([{"attempt": 1, "ref": own, "sha": tip}]));
        drop(live);
        let (sid, told) = (self.session.clone(), format!("另存在引用 `{own}`"));
        let earlier = move |conn: &mut rusqlite::Connection| {
            conn.execute(
                "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                 VALUES ('told_own', ?1, 'system', '系统', 'SYSTEM_EVENT', ?2, '[]', 12)",
                [&sid, &told],
            )?;
            Ok(())
        };
        self.e.state.db.call(earlier).await.unwrap();
        let mut events = self.e.state.hub.tap_for_test();
        self.let_go("go-b");
        let run = self.over("b").await;
        let mut order = Vec::new();
        loop {
            let event = tokio::time::timeout(LIMIT, events.recv()).await.expect("nobody told of the end").unwrap();
            let id = &event["message"]["id"];
            if *id == "told_own" {
                assert!(event["message"]["content"].as_str().unwrap().contains("（已随合入清理"), "{event}");
                order.push("cleared");
            } else if event["type"] == "MESSAGE_ADDED" && *id == run["feedbackId"] {
                order.push("told");
                break;
            }
        }
        assert_eq!(order, ["cleared", "told"], "who hears of the merge looks at once: what it clears has to be cleared by then");
        assert_eq!(run["phase"], "PUBLISHED", "{run}");
        assert_eq!(std::fs::read_to_string(self.folder.join(NOTE)).unwrap().replace("\r\n", "\n"), "第二轮\n");
        assert_eq!(run["targetKind"] == "localFolder", self.local);
        assert_eq!(git_ok(&self.git, &["for-each-ref", &own]).await, "", "a merge deletes the refs of its run");
    }

    /// What was said of the kept commit of the first round, in the chat and on its card, still works as it is pasted.
    async fn kept_can_be_had(&self, left: &Left) {
        let id = self.run("a").await["feedbackId"].as_str().unwrap().to_string();
        let read = move |conn: &mut rusqlite::Connection| {
            Ok(conn.query_row("SELECT content FROM messages WHERE id = ?", [&id], |row| row.get::<_, String>(0))?)
        };
        let told = self.e.state.db.call(read).await.unwrap();
        assert!(told.contains(&left.kept) && !told.contains("已随合入清理"), "{told}");
        let card = self.card(left).await;
        let get = commands(card["reason"].as_str().unwrap(), "取回：");
        assert_eq!((get.len(), &get), (1, &commands(&told, "取回：")), "{told}\n{card}");
        let was = git_ok(&self.git, &["for-each-ref", "--format=%(refname)", "refs/heads"]).await;
        paste(SHELLS[0], &self.e.f.root, &get[0]).unwrap();
        let text = if self.local {
            let beside = self.folder.parent().unwrap().read_dir().unwrap().map(|entry| entry.unwrap().path());
            let new: Vec<PathBuf> = beside.filter(|path| path.to_string_lossy().contains("-取回-")).collect();
            assert_eq!(new.len(), 1, "{new:?}");
            std::fs::read_to_string(new[0].join(NOTE)).unwrap()
        } else {
            let now = git_ok(&self.git, &["for-each-ref", "--format=%(refname)", "refs/heads"]).await;
            let new: Vec<&str> = now.lines().filter(|name| !was.lines().any(|known| known == *name)).collect();
            assert_eq!(new.len(), 1, "{new:?}");
            git_ok(&self.git, &["show", &format!("{}:{NOTE}", new[0])]).await
        };
        assert_eq!(text.trim_end(), "kept before rework");
    }
}

struct Left {
    candidate: PathBuf,
    member: PathBuf,
    kept: String,
    branches: Vec<String>,
    was: Vec<String>,
    card: Value,
}

fn candidate_of(run: &Value) -> &Path {
    Path::new(run["candidatePath"].as_str().unwrap())
}

/// The next round is begun, done and landed while the first is still on its card; then the first is ended.
async fn next_round_first(local: bool) {
    let mut p = Project::new(local).await;
    let left = p.refused_round().await;
    p.second_starts(Some(&left)).await;
    p.second_lands().await;
    assert_eq!(p.look(&left).await, left.was, "the next round touched what the first has left");
    assert_eq!(p.card(&left).await, left.card, "the next round changed the card of the first");
    p.kept_can_be_had(&left).await;
    let head = git_ok(&p.git, &["rev-parse", "HEAD"]).await;
    p.end_first(&left).await;
    assert_eq!(git_ok(&p.git, &["rev-parse", "HEAD"]).await, head);
    assert_eq!(std::fs::read_to_string(p.folder.join(NOTE)).unwrap().replace("\r\n", "\n"), "第二轮\n");
    p.e.f.shutdown_current().await;
}

/// The first is ended while the next round works, which is not to notice; `before`: ended before that begins.
async fn first_round_ended_first(local: bool, before: bool) {
    let mut p = Project::new(local).await;
    let left = p.refused_round().await;
    if before {
        p.end_first(&left).await;
        p.second_starts(None).await;
    } else {
        p.second_starts(Some(&left)).await;
        let run = p.run("b").await;
        let was = files(candidate_of(&run));
        p.end_first(&left).await;
        assert_eq!(files(candidate_of(&run)), was, "the end of the first touched the candidate of the next");
    }
    p.second_lands().await;
    assert_eq!(p.look(&left).await, left.was, "the next round touched what the first has left");
    p.e.f.shutdown_current().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn git_the_next_round_lands_and_then_the_refused_one_is_ended() {
    next_round_first(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_the_next_round_lands_and_then_the_refused_one_is_ended() {
    next_round_first(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn git_the_refused_round_is_ended_and_then_the_next_lands() {
    first_round_ended_first(false, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_the_refused_round_is_ended_and_then_the_next_lands() {
    first_round_ended_first(true, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn git_the_refused_round_is_ended_while_the_next_works() {
    first_round_ended_first(false, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_the_refused_round_is_ended_while_the_next_works() {
    first_round_ended_first(true, false).await;
}
