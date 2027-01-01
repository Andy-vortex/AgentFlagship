//! Local folder projects through approval and dispatch (L7a): the mirror is synced when a plan is
//! approved, the run works on the mirror, and the user's folder is only read.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Map, Value, json};

use super::budget::Planned;
use super::complexity::{Assessment, Level};
use super::dispatch::{DispatchOptions, dispatch};
use super::managed::{self, SlotGuard};
use super::plan_json::Draft;
use super::plans::{Proposal, Routing, propose};
use super::{approve, delivery, exit_confirm, recovery, runs};
use crate::local::mirror::{self, Area};
use crate::local::registry::{self, Consent, Status};
use crate::local::scan::{Native, ScanOptions};
use crate::local::work;
use crate::repo;
use crate::server::Shared;
use crate::util::{TestDir, seed::Seed, test_dir};

pub(crate) struct Fixture {
    pub(crate) data: TestDir,
    pub(crate) state: Shared,
    pub(crate) user: TestDir,
    pub(crate) session: String,
    pub(crate) mirror: PathBuf,
    /// Keeps the only installed member busy, so a dispatched task waits and starts no process.
    _busy: SlotGuard,
}

pub(crate) async fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?}: {out:?}");
    out.stdout.trim_end().to_string()
}

/// A Git project with one commit.
pub(super) async fn git_repo(label: &str) -> TestDir {
    static SEED: Seed = Seed::new();
    let dir = test_dir(label);
    let make = async |dir: &Path| {
        std::fs::write(dir.join("说明.txt"), "a\n").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "T"],
            &["config", "user.email", "t@example.invalid"],
            &["config", "commit.gpgsign", "false"],
            &["add", "."],
            &["commit", "-q", "-m", "first"],
        ] {
            git(dir, args).await;
        }
    };
    SEED.copy_to(&dir, make).await;
    dir
}

/// Every file under `dir`: path, bytes and modification time.
pub(crate) fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let modified = path.metadata().unwrap().modified().unwrap();
                out.push((path.clone(), std::fs::read(&path).unwrap(), modified));
            }
        }
    }
    out.sort();
    out
}

pub(crate) fn task() -> Value {
    json!({"id": "t1", "agentId": "codex", "title": "改说明", "executionSpec": "改 说明.txt", "targetFiles": ["说明.txt"]})
}

impl Fixture {
    pub(crate) async fn new(label: &str) -> Fixture {
        Self::of(label, test_dir(&format!("{label}-user"))).await
    }

    /// The project of the folder `user`.
    pub(crate) async fn of(label: &str, user: TestDir) -> Fixture {
        let (data, state) = exit_confirm::test_state(&format!("{label}-data"));
        std::fs::write(user.join("说明.txt"), "第一版\r\n").unwrap();
        std::fs::write(user.join("别的.txt"), "别的\n").unwrap();
        *state.cli_store.write().unwrap() =
            vec![json!({"id": "codex", "name": "codex", "displayName": "Codex", "installed": true, "executablePath": "/fixture/codex"})];
        let busy = state.orchestrator.registry().try_acquire("/elsewhere", "codex", 1, None).unwrap();
        let (dir, root) = (data.to_path_buf(), user.to_path_buf());
        let (project, session) = state
            .db
            .call(move |conn| {
                let project = registry::register(conn, &dir, &root, Consent { at: 1, text_hash: "h" }).unwrap();
                let session = repo::create_session(
                    conn,
                    repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: Some(true) },
                    &root.to_string_lossy(),
                    "claude",
                )?;
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                     VALUES ('m_user', ?1, 'user', '用户', 'USER_TEXT', '改说明', '[]', 1)",
                    [session["id"].as_str().unwrap()],
                )?;
                Ok((project, session["id"].as_str().unwrap().to_string()))
            })
            .await
            .unwrap();
        let area = Area::new(project.mirror_path.parent().unwrap(), &user).unwrap();
        mirror::import(&area, &ScanOptions::v1(), &Native, None, &AtomicBool::new(false), &mut |_, _, _| {}).await.unwrap();
        let id = project.id.clone();
        state.db.call(move |conn| Ok(registry::set_status(conn, &id, Status::Ready, "")?)).await.unwrap();
        Fixture { data, state, user, session, mirror: project.mirror_path, _busy: busy }
    }

    pub(crate) async fn head(&self) -> String {
        git(&self.mirror, &["rev-parse", "HEAD"]).await
    }

    pub(crate) async fn card(&self, plan: &str, more: Value) {
        let mut payload = json!({"planId": plan, "status": "PENDING", "revisionCount": 0, "originMessageId": "m_user", "originalGoal": "改说明",
            "attachmentIds": [], "disablePrerequisites": true, "planMarkdown": "方案", "proposedTasks": [task()]});
        for (k, v) in more.as_object().unwrap() {
            payload[k] = v.clone();
        }
        let (id, sid) = (format!("msg_{plan}"), self.session.clone());
        self.state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                     VALUES (?1, ?2, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?3, 10)",
                    rusqlite::params![id, sid, payload.to_string()],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    pub(crate) async fn approve(&self, plan: &str) -> Result<(), String> {
        approve::as_shown(&self.state, &self.session, &json!({"planId": plan, "revisionCount": 0})).await
    }

    pub(crate) async fn plan(&self, plan: &str) -> Value {
        let id = format!("msg_{plan}");
        self.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap()["planPayload"].clone()
    }

    pub(crate) async fn run(&self, run: &str) -> Option<Value> {
        let run = run.to_string();
        self.state.db.call(move |conn| runs::get_run(conn, &run)).await.unwrap()
    }

    /// Forgets the runs and removes their candidates (they live in the temporary folder).
    pub(crate) async fn end(self) {
        for (run, ctl) in self.state.orchestrator.registry().all() {
            let candidate = run.lock().await.integration.clone();
            if let Some(candidate) = candidate {
                candidate.close(false).await.unwrap();
            }
            self.state.orchestrator.registry().remove(&ctl.run_id);
        }
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || state.db.close()).await.unwrap();
        drop(self.data);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn approving_syncs_the_mirror_and_the_run_works_on_it() {
    let f = Fixture::new("l7-approve").await;
    let imported = f.head().await;
    std::fs::write(f.user.join("说明.txt"), "用户改过\r\n").unwrap();
    let before = files(&f.user);
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let head = f.head().await;
    assert_ne!(head, imported, "the user's edit was not synced");
    let run = f.run("run_plan_a").await.unwrap();
    assert_eq!(run["targetKind"], "localFolder");
    assert_eq!(run["workspaceKey"], json!(f.user.to_string_lossy()));
    assert_eq!(run["workspace"], json!(registry::normalize(&f.mirror).to_string_lossy()));
    assert_eq!((&run["originalSha"], &run["originalBranch"]), (&json!(head), &json!("refs/heads/main")));
    assert_eq!(run["phase"], "RUNNING", "{run}");
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    assert_eq!(std::fs::read(candidate.join("说明.txt")).unwrap(), "用户改过\r\n".as_bytes());
    assert_eq!(files(&f.user), before, "the user's folder was changed");
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_plan_waits_while_a_run_of_the_folder_works() {
    let f = Fixture::new("l7-busy").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let head = f.head().await;
    std::fs::write(f.user.join("别的.txt"), "又改了\n").unwrap();
    f.card("plan_b", json!({})).await;
    let refused = f.approve("plan_b").await.unwrap_err();
    assert!(refused.contains("还有一轮任务没结束"), "{refused}");
    assert_eq!(f.head().await, head, "main moved under a running run");
    assert_eq!(f.plan("plan_b").await["status"], "PENDING");
    assert!(f.run("run_plan_b").await.is_none());
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn approving_twice_at_once_starts_one_run() {
    let f = Fixture::new("l7-twice").await;
    f.card("plan_a", json!({})).await;
    let (a, b) = tokio::join!(f.approve("plan_a"), f.approve("plan_a"));
    assert_eq!((a, b), (Ok(()), Ok(())));
    assert_eq!(f.state.orchestrator.registry().all().len(), 1);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_stage_starts_from_the_delivery_plus_the_users_edits() {
    let f = Fixture::new("l7-stage").await;
    let delivered = f.head().await;
    f.card("plan_old", json!({"previousStageSha": "0".repeat(40)})).await;
    let refused = f.approve("plan_old").await.unwrap_err();
    assert!(refused.contains("上阶段交付提交不一致"), "{refused}");
    std::fs::write(f.user.join("别的.txt"), "两阶段之间改的\n").unwrap();
    f.card("plan_next", json!({"previousStageSha": delivered})).await;
    f.approve("plan_next").await.unwrap();
    let head = f.head().await;
    assert_ne!(head, delivered);
    let run = f.run("run_plan_next").await.unwrap();
    assert_eq!(run["originalSha"], json!(head));
    assert_eq!(f.plan("plan_next").await["previousStageSha"], json!(head));
    // A restart must still be able to continue this run.
    f.state.db.call(move |conn| Ok(recovery::assert_approved(conn, &run).map(|_| ()))).await.unwrap().unwrap();
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_approval_syncs_before_it_starts() {
    let f = Fixture::new("l7-direct").await;
    std::fs::write(f.user.join("说明.txt"), "点名前改的\n").unwrap();
    let options = DispatchOptions { run_id: "run_direct".into(), ..Default::default() };
    dispatch(&f.state, &f.session, &[task()], "改说明", options).await.unwrap();
    let run = f.run("run_direct").await.unwrap();
    assert_eq!((&run["targetKind"], &run["originalSha"]), (&json!("localFolder"), &json!(f.head().await)));
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    assert_eq!(std::fs::read(candidate.join("说明.txt")).unwrap(), "点名前改的\n".as_bytes());
    f.end().await;
}

pub(super) fn proposal(f: &Fixture) -> Proposal {
    Proposal {
        session_id: f.session.clone(),
        supervisor: "claude".into(),
        supervisor_name: "Claude".into(),
        planned: Planned {
            draft: Draft { plan_markdown: "方案".into(), proposed_tasks: vec![task()], ..Draft::default() },
            diagnostics: vec![],
            info: json!({"stage": 1, "attempts": []}),
        },
        origin_message_id: "m_user".into(),
        original_goal: "改说明".into(),
        attachment_ids: vec![],
        disable_prerequisites: true,
        assessment: Assessment { mode: "auto".into(), level: Level::Low, score: 0, reasons: vec![] },
        routes: Routing { policy: Value::Null, supervisor_route: None, worker_preview: None },
        existing_message_id: None,
        require_approval: false,
        attachments: vec![],
        skill_name: None,
        prerequisite_names: vec![],
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_that_cannot_start_now_is_kept_as_a_card() {
    let f = Fixture::new("l7-auto").await;
    let sid = f.session.clone();
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [sid])?)).await.unwrap();
    propose(&f.state, proposal(&f)).await.unwrap();
    assert_eq!(f.state.orchestrator.registry().all().len(), 1, "a plan that needs no approval starts by itself");
    propose(&f.state, proposal(&f)).await.unwrap();
    assert_eq!(f.state.orchestrator.registry().all().len(), 1, "the second plan started over a running run");
    let sid = f.session.clone();
    let messages = f.state.db.call(move |conn| repo::list_messages(conn, &sid)).await.unwrap();
    let kinds: Vec<(&Value, &Value)> =
        messages.iter().filter(|m| m["planPayload"].is_object()).map(|m| (&m["type"], &m["planPayload"]["status"])).collect();
    assert_eq!(kinds, [(&json!("SUPERVISOR_PLAN"), &json!("APPROVED")), (&json!("PLAN_APPROVAL_CARD"), &json!("PENDING"))]);
    f.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_not_ready_starts_nothing() {
    let f = Fixture::new("l7-ready").await;
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    f.card("plan_a", json!({})).await;
    for (status, text) in [(Status::Copying, "还没导入完"), (Status::Failed, "没有导入成功"), (Status::TooLarge, "没有导入成功")]
    {
        let id = project.id.clone();
        f.state.db.call(move |conn| Ok(registry::set_status(conn, &id, status, "")?)).await.unwrap();
        let refused = f.approve("plan_a").await.unwrap_err();
        assert!(refused.contains(text), "{status:?}: {refused}");
    }
    assert_eq!(f.plan("plan_a").await["status"], "PENDING");
    assert!(f.state.orchestrator.registry().all().is_empty());
    f.end().await;
}

// The proof that a Git project cannot reach the new code: `find` and `hold` answer without one
// database call, even when the folder is registered.
#[tokio::test(flavor = "multi_thread")]
async fn a_git_project_never_reaches_the_registry() {
    let f = Fixture::new("l7-git").await;
    git(&f.user, &["init", "-q", "-b", "main"]).await;
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
    git(&f.user, &[&who[..], &["commit", "-q", "--allow-empty", "-m", "first"]].concat()).await;
    let folder = f.user.to_string_lossy().into_owned();
    let state = f.state.clone();
    tokio::task::spawn_blocking(move || state.db.close()).await.unwrap();
    assert!(work::find(&f.state, &folder).await.unwrap().is_none());
    assert!(work::hold(&f.state, &folder).await.unwrap().is_none());
    assert!(work::approve_now(&f.state, &folder).await.unwrap().0.is_none());
    assert_eq!(f.state.db.closed_call_count(), 0, "a Git project asked the database");
    // The same call on a folder without `.git` does ask it.
    assert!(work::find(&f.state, &f.data.to_string_lossy()).await.is_err());
    assert_eq!(f.state.db.closed_call_count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_git_run_records_what_it_always_did() {
    let f = Fixture::new("l7-gitrun").await;
    let repo_dir = git_repo("l7-gitrun-repo").await;
    let (sid, folder) = (f.session.clone(), repo_dir.to_string_lossy().into_owned());
    f.state.db.call(move |conn| Ok(conn.execute("UPDATE sessions SET workspace_path = ?2 WHERE id = ?1", [sid, folder])?)).await.unwrap();
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let run = f.run("run_plan_a").await.unwrap();
    let facts: Map<String, Value> = managed::approval_workspace(&repo_dir.to_string_lossy()).await.unwrap();
    for key in ["workspace", "repository", "originalBranch", "originalSha"] {
        assert_eq!(run[key], facts[key], "{key}");
    }
    let keys: Vec<&str> = run.as_object().unwrap().keys().map(String::as_str).collect();
    assert!(!keys.contains(&"targetKind"), "{keys:?}");
    f.end().await;
}

#[tokio::test]
async fn one_mirror_has_one_turn() {
    let (a, b) = (work::turn(Path::new("/m/a")), work::turn(Path::new("/m/b")));
    let held = a.lock().await;
    assert!(work::turn(Path::new("/m/a")).try_lock().is_err());
    assert!(b.try_lock().is_ok());
    drop(held);
    assert!(Arc::ptr_eq(&a, &work::turn(Path::new("/m/a"))));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_approval_itself_names_the_target() {
    let f = Fixture::new("l7-facts").await;
    let (_hold, facts) = work::approve_now(&f.state, &f.user.to_string_lossy()).await.unwrap();
    assert_eq!((&facts["targetKind"], &facts["originalSha"]), (&json!("localFolder"), &json!(f.head().await)));
    f.end().await;
}

// L7b: a receipt that waits for the merge counts only while the user left the run's files alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_receipt_names_the_files_the_user_changed_since() {
    let f = Fixture::new("l7-drift").await;
    f.card("plan_a", json!({})).await;
    f.approve("plan_a").await.unwrap();
    let mut run = f.run("run_plan_a").await.unwrap();
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    std::fs::write(candidate.join("说明.txt"), "成员写的\r\n").unwrap();
    std::fs::create_dir(candidate.join("新")).unwrap();
    std::fs::write(candidate.join("新/a b.txt"), "成员新建\n").unwrap();
    git(&candidate, &["add", "--all"]).await;
    git(&candidate, &["commit", "-q", "-m", "work"]).await;
    let sha = git(&candidate, &["rev-parse", "HEAD"]).await;
    let folder = f.user.to_string_lossy().into_owned();
    let gone = f.user.join("没有这个文件夹").to_string_lossy().into_owned();
    run["phase"] = json!("REVIEWED");
    run["candidateSha"] = json!(sha);
    run["policy"] = json!({"approvedVerificationChecksByWorkspace": {&folder: ["test"], &gone: ["test"]}});
    run["attempts"] = json!([{"taskId": "t1", "threadId": run["taskThreads"]["t1"], "agentId": "codex", "exitedAt": 5, "exitCode": 0,
        "receipt": "PASSED", "after": sha}]);
    run["review"] = json!({"sha": sha, "checks": ["test"], "passed": true, "reasons": ["ok"]});
    run["qualityRequired"] = json!(false);

    let untouched = delivery::live(&run).await;
    assert_eq!(untouched["reason"], "AWAITING_MERGE", "{untouched}");
    assert!(untouched.get("userChanged").is_none());
    std::fs::write(f.user.join("别的.txt"), "用户改了别的文件\n").unwrap();
    assert_eq!(delivery::live(&run).await, untouched, "a file the run did not touch");

    std::fs::write(f.user.join("说明.txt"), "用户也改了\r\n").unwrap();
    std::fs::create_dir(f.user.join("新")).unwrap();
    std::fs::write(f.user.join("新/a b.txt"), "用户也建了\n").unwrap();
    let changed = delivery::live(&run).await;
    assert_eq!((&changed["reason"], &changed["integration"]), (&json!("TARGET_CHANGED"), &json!("none")));
    let mut files: Vec<&str> = changed["userChanged"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
    files.sort_unstable();
    assert_eq!(files, ["新/a b.txt", "说明.txt"]);

    // The same record without the local mark is a Git run: nobody looks at the folder.
    let mut git_run = run.clone();
    git_run.as_object_mut().unwrap().remove("targetKind");
    let mut git_receipt = untouched.clone();
    assert_eq!(git_receipt.as_object_mut().unwrap().remove("targetKind"), Some(json!("localFolder")));
    assert_eq!(delivery::live(&git_run).await, git_receipt);

    // Written back already (or the user made the same change): not the user's own version.
    std::fs::write(f.user.join("说明.txt"), "成员写的\r\n").unwrap();
    std::fs::write(f.user.join("新/a b.txt"), "成员新建\n").unwrap();
    assert_eq!(delivery::live(&run).await, untouched);

    run["workspaceKey"] = json!(gone);
    let lost = delivery::live(&run).await;
    assert_eq!(lost["reason"], "TARGET_CHANGED");
    assert!(lost.get("userChanged").is_none());
    // The candidate goes back to what the run knows, and a branch has the commit made by hand, so it can be closed.
    git(&candidate, &["branch", "by-hand", &sha]).await;
    git(&candidate, &["reset", "-q", "--hard", run["originalSha"].as_str().unwrap()]).await;
    f.end().await;
}
