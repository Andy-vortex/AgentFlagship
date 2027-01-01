//! What positions say about the batch review (P1, P2, G2): a finished run with a real repository, a
//! candidate and a trusted check, led by a member of a provider whose answers and calls are the test's.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use regex::Regex;
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::ask_again_tests::{HANG_GUARD, in_line};
use super::super::git_run::RunIntegration;
use super::super::local_run_tests::files;
use super::super::managed::{Run, TaskState};
use super::super::position_limits;
use super::super::recovery_matrix_tests::last_look::{DRAFT_IN_CANDIDATE, DRAFT_IN_PROJECT};
use super::super::still_allowed::Leave;
use super::super::stopping::Phase;
use super::super::{exit_confirm, finish, runs, store};
use super::{Outcome, merge, org_refusal, review_candidate};
use crate::consent::{self, Command, CommandSet};
use crate::local::mirror::{self, Area};
use crate::local::registry::{self, Consent, Status};
use crate::local::scan::{Native, ScanOptions};
use crate::local::work::{self, LOCAL_FOLDER};
use crate::org::effective::{Company, stamp};
use crate::org::{model::Draft, store as org_store};
use crate::repo;
use crate::server::Shared;
use crate::util::{TestDir, seed::Seed, test_dir};

const RUN: &str = "run_gate";
const BOSS: &str = "api_boss";

/// Done to the database while the reviewer is being asked.
type Change = Box<dyn FnOnce(&mut Connection) + Send>;

/// Every file of a folder: path, bytes and modification time.
type Files = Vec<(PathBuf, Vec<u8>, std::time::SystemTime)>;

struct Gate {
    dir: TestDir,
    state: Shared,
    /// Where the run's commits go: the project, or the copy kept of the user's folder.
    repo: PathBuf,
    /// The user's folder of a local folder project.
    user: Option<TestDir>,
    /// Where the provider answers.
    address: String,
    session: String,
    thread: String,
    base: String,
    sha: String,
    run: Run,
    /// Requests the reviewer got.
    asked: Arc<Mutex<Vec<String>>>,
    during: Arc<Mutex<Option<Change>>>,
    answer: Arc<Mutex<String>>,
    events: UnboundedReceiver<Value>,
    server: tokio::task::JoinHandle<()>,
    _abort: tokio::sync::watch::Sender<bool>,
}

async fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::worktree::git(dir, args).await;
    assert!(out.ok, "git {args:?}: {}\n{}", out.stderr, crate::process::git::tests::how_it_ended());
    out.stdout.trim_end().to_string()
}

fn commands() -> Vec<Command> {
    vec![Command { name: "test".into(), command: "node check.cjs".into() }]
}

fn project_files(folder: &Path) {
    std::fs::write(folder.join("package.json"), "{\"name\":\"gate\",\"scripts\":{\"test\":\"node check.cjs\"}}\n").unwrap();
    std::fs::write(folder.join("check.cjs"), "process.exit(require('node:fs').existsSync('new.txt') ? 0 : 1);\n").unwrap();
}

/// Makes `user` a local folder project and gives the copy that is kept of it.
async fn imported(state: &Shared, user: &Path) -> PathBuf {
    let (data, root) = (state.data_dir.clone(), user.to_path_buf());
    let project =
        state.db.call(move |conn| Ok(registry::register(conn, &data, &root, Consent { at: 1, text_hash: "h" }).unwrap())).await.unwrap();
    let area = Area::new(project.mirror_path.parent().unwrap(), user).unwrap();
    let never = std::sync::atomic::AtomicBool::new(false);
    mirror::import(&area, &ScanOptions::v1(), &Native, None, &never, &mut |_, _, _| {}).await.unwrap();
    let id = project.id.clone();
    state.db.call(move |conn| Ok(registry::set_status(conn, &id, Status::Ready, "")?)).await.unwrap();
    registry::normalize(&project.mirror_path)
}

/// An answer of the reviewer's about the only criterion.
fn verdict(verdict: &str, sha: &str) -> String {
    json!({"verdict": verdict, "candidateSha": sha,
        "reasons": [{"message": "核对过差异和检查", "evidenceIds": ["diff", "check:test"], "taskIds": ["t1"], "criterionIds": ["t1:1"]}]})
    .to_string()
}

/// `agent`'s attempt at the task: one that failed, or the one that delivered.
fn attempt(agent: &str, delivered: Option<(&str, &str, &str)>) -> Value {
    match delivered {
        Some((thread, base, sha)) => {
            json!({"id": "second", "taskId": "t1", "threadId": thread, "agentId": agent, "input": base, "dependencies": {}, "startedAt": 3,
            "exitedAt": 4, "exitCode": 0, "receipt": "PASSED", "before": base, "after": sha, "files": ["new.txt"]})
        }
        None => json!({"id": "first", "taskId": "t1", "threadId": "thr_old", "agentId": agent, "startedAt": 1, "exitedAt": 2,
            "exitCode": 1, "receipt": "FAILED"}),
    }
}

impl Gate {
    /// A run of `supervisor`'s that `codex` delivered after `gemini` failed at it; everything it needs to
    /// be merged is granted.
    async fn new(supervisor: &str) -> Gate {
        Self::of(supervisor, None).await
    }

    /// The same on a registered local folder, by a plan the user approved: a pass is written into it.
    async fn local(supervisor: &str) -> Gate {
        Self::of(supervisor, Some(test_dir("review-gate-user"))).await
    }

    async fn of(supervisor: &str, user: Option<TestDir>) -> Gate {
        let (dir, state) = exit_confirm::test_state("review-gate");
        let cli = |id: &str, name: &str| json!({"id": id, "name": id, "displayName": name, "installed": true, "executablePath": dir.join("absent").join(id)});
        *state.cli_store.write().unwrap() = vec![cli("claude", "克劳德"), cli("codex", "小码"), cli("gemini", "小双")];
        let folder = match &user {
            Some(user) => {
                project_files(user);
                imported(&state, user).await
            }
            None => {
                static SEED: Seed = Seed::new();
                let make = async |folder: &Path| {
                    for args in [
                        &["init", "-q", "-b", "main"][..],
                        &["config", "core.autocrlf", "false"],
                        &["config", "core.eol", "lf"],
                        &["config", "user.name", "T"],
                        &["config", "user.email", "t@example.invalid"],
                        &["config", "commit.gpgsign", "false"],
                    ] {
                        git(folder, args).await;
                    }
                    project_files(folder);
                    git(folder, &["add", "."]).await;
                    git(folder, &["commit", "-q", "-m", "first"]).await;
                };
                let folder = dir.join("project");
                SEED.copy_to(&folder, make).await;
                folder
            }
        };
        let base = git(&folder, &["rev-parse", "HEAD"]).await;
        let integration = RunIntegration::open(&folder, RUN).await.unwrap();
        let child = dir.join("child");
        git(&folder, &["worktree", "add", "-q", "-b", "agentoffice/child", &child.to_string_lossy(), &base]).await;
        std::fs::write(child.join("new.txt"), "delivered\n").unwrap();
        let context = crate::worktree::Context {
            is_git_worktree: true,
            workspace_path: folder.clone(),
            execution_path: child,
            branch_name: Some("agentoffice/child".into()),
            base_commit: Some(base.clone()),
            shared_links: vec![],
            setup_notes: vec![],
        };
        let sha = integration.stage(&context, &base, None, None).await.unwrap().sha;

        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let during: Arc<Mutex<Option<Change>>> = Arc::default();
        let answer = Arc::new(Mutex::new(verdict("PASS", &sha)));
        let app = {
            let (state, asked, during, answer) = (state.clone(), asked.clone(), during.clone(), answer.clone());
            axum::Router::new().fallback(move |body: String| {
                let (state, asked, during, answer) = (state.clone(), asked.clone(), during.clone(), answer.clone());
                async move {
                    asked.lock().unwrap().push(body);
                    let change = during.lock().unwrap().take();
                    if let Some(change) = change {
                        let done = state.db.call(move |conn| {
                            change(conn);
                            Ok(())
                        });
                        done.await.unwrap();
                    }
                    let content = answer.lock().unwrap().clone();
                    axum::Json(json!({"choices": [{"message": {"content": content}, "finish_reason": "stop"}]}))
                }
            })
        };
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let workspace = folder.to_string_lossy().into_owned();
        // A local folder's grants and records name the user's folder, not the copy.
        let key = user.as_ref().map_or_else(|| workspace.clone(), |user| registry::normalize(user).to_string_lossy().into_owned());
        let policy = json!({"approvedVerificationChecksByWorkspace": {&key: ["test"]}, "cliReviewByWorkspace": {&key: false}});
        let tasks = vec![json!({"id": "t1", "title": "写入", "executionSpec": "写 new.txt", "acceptanceCriteria": ["有 new.txt"]})];
        let facts = json!({"runId": RUN, "phase": "RUNNING", "workspace": workspace, "workspaceKey": key, "repository": integration.repository,
            "originalBranch": integration.original_branch, "originalSha": base, "supervisorId": supervisor, "allowAutoPublish": true,
            "goal": "写入文件", "tasks": tasks, "policy": policy});
        let (secrets, lead, folder_key, sha_tx, base_tx, provider_at) =
            (state.secrets.clone(), supervisor.to_string(), key.clone(), sha.clone(), base.clone(), address.clone());
        let (session, thread, attempts) = state
            .db
            .call(move |conn| {
                let provider = repo::ProviderInput {
                    id: Some("prov_stub".into()),
                    name: "桩".into(),
                    kind: "openai-compatible".into(),
                    base_url: provider_at,
                    api_key: "sk-stub".into(),
                    models: Some(vec!["stub-model".into()]),
                    selected_model: Some("stub-model".into()),
                    is_verified: None,
                };
                let provider = repo::upsert_provider(conn, &secrets, provider)?["id"].as_str().unwrap().to_string();
                let boss = repo::CustomAgentInput {
                    id: Some(BOSS.into()),
                    name: BOSS.into(),
                    display_name: "接口主控".into(),
                    provider_id: provider,
                    model_id: "stub-model".into(),
                    system_prompt: None,
                    role_tag: None,
                };
                repo::upsert_custom_agent(conn, boss)?;
                let new = repo::NewSession {
                    title: None,
                    workspace_path: Some(folder_key.clone()),
                    supervisor_agent_id: Some(lead),
                    require_plan_approval: Some(true),
                };
                let session = repo::create_session(conn, new, "", "claude")?["id"].as_str().unwrap().to_string();
                store::save_policy(conn, &facts["policy"])?;
                let set = CommandSet {
                    workspace_key: folder_key,
                    source: consent::PACKAGE_SCRIPTS_SOURCE.into(),
                    origin: consent::PACKAGE_SCRIPTS_ORIGIN.into(),
                    commands: commands(),
                };
                let request = consent::check_commands(conn, &set)?;
                consent::decide(conn, request["id"].as_str().unwrap(), true, request["contentHash"].as_str().unwrap())?;
                // Its attempts are used up, so a review that wants rework ends the run.
                let thread = json!({"sessionId": session, "title": "写入", "agentId": "codex", "agentName": "小码", "status": "DONE",
                    "progress": 100, "executionSpec": "写 new.txt", "targetFiles": [], "attachments": [], "latestLine": "已回传",
                    "logSnapshot": "", "attempt": 2, "maxAttempts": 2});
                let thread = runs::create_thread(conn, &thread)?["id"].as_str().unwrap().to_string();
                let attempts = json!([attempt("gemini", None), attempt("codex", Some((&thread, &base_tx, &sha_tx)))]);
                let mut record = facts;
                record["sessionId"] = json!(session);
                record["threadIds"] = json!([thread]);
                record["taskThreads"] = json!({"t1": thread});
                record["attempts"] = attempts.clone();
                runs::save_run(conn, RUN, &record)?;
                Ok((session, thread, attempts))
            })
            .await
            .unwrap();
        let (abort_tx, abort) = tokio::sync::watch::channel(false);
        let mut evidence = json!({"attempts": attempts, "calls": []});
        if user.is_some() {
            evidence["targetKind"] = json!(LOCAL_FOLDER);
            evidence["userApproved"] = json!(true);
        }
        let run = Run {
            run_id: RUN.into(),
            session_id: session.clone(),
            user_goal: "写入文件".into(),
            thread_ids: vec![thread.clone()],
            feedback_emitted: false,
            workspace,
            workspace_key: key,
            policy,
            supervisor_id: supervisor.into(),
            tasks,
            threads: vec![("t1".into(), thread.clone())],
            states: [("t1".to_string(), TaskState::Done)].into(),
            commits: Default::default(),
            locks: Map::new(),
            levels: Default::default(),
            cancelled: false,
            not_begun: None,
            unstarted: vec![],
            finalizing: false,
            evidence: evidence.as_object().cloned().unwrap(),
            integration: Some(Arc::new(integration)),
            allow_auto_publish: true,
            abort,
            candidate_sha: sha.clone(),
            disable_prerequisites: false,
            stops: Arc::default(),
        };
        let events = state.hub.tap_for_test();
        Gate {
            dir,
            state,
            repo: folder,
            user,
            address,
            session,
            thread,
            base,
            sha,
            run,
            asked,
            during,
            answer,
            events,
            server,
            _abort: abort_tx,
        }
    }

    async fn change(&self, change: Change) {
        let done = self.state.db.call(move |conn| {
            change(conn);
            Ok(())
        });
        done.await.unwrap();
    }

    fn during(&self, change: Change) {
        *self.during.lock().unwrap() = Some(change);
    }

    /// Lets the Claude CLI review: it is granted for the project, and what stands in for it passes the
    /// question on to the provider, so that `asked`, `during` and `answer` hold for it as well.
    async fn claude_reviews(&mut self) {
        let script = self.dir.join("claude.cjs");
        let text = r#"
            let prompt = '';
            process.stdin.setEncoding('utf8').on('data', (part) => (prompt += part)).on('end', async () => {
              const answer = await (await fetch(ADDRESS, { method: 'POST', body: prompt })).json();
              console.log(JSON.stringify({ type: 'result', subtype: 'success', is_error: false, result: answer.choices[0].message.content }));
            });
        "#;
        std::fs::write(&script, text.replace("ADDRESS", &json!(self.address).to_string())).unwrap();
        #[cfg(windows)]
        let program = {
            let program = self.dir.join("claude.cmd");
            let shim = "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\claude.cjs\" %*\r\n";
            std::fs::write(&program, shim).unwrap();
            program
        };
        #[cfg(unix)]
        let program = {
            use std::os::unix::fs::PermissionsExt;
            let program = self.dir.join("claude");
            std::fs::write(&program, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display())).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            program
        };
        self.state.cli_store.write().unwrap()[0]["executablePath"] = json!(program);
        self.run.policy["cliReviewByWorkspace"][&self.run.workspace_key] = json!(true);
        let policy = self.run.policy.clone();
        self.change(Box::new(move |conn| {
            store::save_policy(conn, &policy).unwrap();
        }))
        .await;
    }

    /// Who has made the attempts of the run so far; the last one delivered.
    fn worked(&mut self, agents: &[&str]) {
        let last = agents.len() - 1;
        let delivered = (self.thread.as_str(), self.base.as_str(), self.sha.as_str());
        let attempts: Vec<Value> = agents.iter().enumerate().map(|(i, a)| attempt(a, (i == last).then_some(delivered))).collect();
        self.run.evidence.insert("attempts".into(), json!(attempts));
    }

    /// Marks this run as one whose review prepares the dependencies first. The run is called `id` from here on: what is
    /// to be prepared is kept by run for the whole program, and the other tests review `RUN` meanwhile.
    async fn prepares(&mut self, id: &'static str) {
        self.change(Box::new(move |conn| {
            let mut record = runs::get_run(conn, RUN).unwrap().unwrap();
            record["runId"] = json!(id);
            repo::write_setting(conn, &format!("orchestration_run:{id}"), &record).unwrap();
            conn.execute("DELETE FROM app_settings WHERE key = 'orchestration_run:run_gate'", []).unwrap();
        }))
        .await;
        self.run.run_id = id.into();
        // Not the lock of this project: the preparation ends before it installs anything.
        super::super::preflight::set_prepare_lock(id, "another lock");
    }

    /// Ends the run as the last member's exit does and gives how things then are.
    async fn finish(self) -> Ended {
        self.finish_while(async {}).await
    }

    /// The same, while somebody else has the user's folder; `meanwhile` is done, and the folder let go, once
    /// the write-back stands in line for it. By then the review and every question after it are over.
    async fn finish_in_line(self, meanwhile: impl std::future::Future<Output = ()>) -> Ended {
        let held = work::hold(&self.state, &self.run.workspace_key).await.unwrap().unwrap();
        self.finish_while(async move {
            in_line(&held).await;
            meanwhile.await;
            drop(held);
        })
        .await
    }

    async fn finish_while(self, meanwhile: impl std::future::Future<Output = ()>) -> Ended {
        let Gate { dir, state, repo, user, session, thread, base, sha, run, asked, mut events, server, _abort, .. } = self;
        let (integration, id) = (run.integration.clone().unwrap(), run.run_id.clone());
        tokio::join!(finish::finish(&state, Arc::new(tokio::sync::Mutex::new(run))), meanwhile);
        let sid = session.clone();
        let (record, messages) =
            state.db.call(move |conn| Ok((runs::get_run(conn, &id)?.unwrap(), repo::list_messages(conn, &sid)?))).await.unwrap();
        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            seen.push(event);
        }
        let head = git(&repo, &["rev-parse", "main"]).await;
        assert!(head == base || head == sha, "{head}");
        let kept = crate::worktree::git(&repo, &["rev-parse", "--verify", &format!("refs/heads/{}", integration.candidate_branch)]).await;
        let kept = kept.ok && kept.stdout.trim() == sha;
        let known = [
            (json!(integration.execution_path.to_string_lossy()), "<candidate>"),
            (json!(integration.candidate_branch), "<branch>"),
            (json!(integration.repository), "<repository>"),
            (json!(repo.to_string_lossy()), "<project>"),
            (json!(session), "<session>"),
            (json!(thread), "<thread>"),
            (json!(sha), "<sha>"),
            (json!(sha[..12]), "<sha12>"),
            (json!(base), "<base>"),
        ]
        .map(|(value, name)| (value.as_str().unwrap().to_string(), name));
        let asked = asked.lock().unwrap().clone();
        server.abort();
        let closing = state.clone();
        tokio::task::spawn_blocking(move || closing.db.close()).await.unwrap();
        drop(dir);
        let folder = user.as_ref().map(|user| files(user)).unwrap_or_default();
        Ended { record, messages, events: seen, asked, merged: head == sha, kept, folder, known }
    }
}

struct Ended {
    record: Value,
    messages: Vec<Value>,
    events: Vec<Value>,
    asked: Vec<String>,
    merged: bool,
    /// The candidate's branch is still there, at the delivered commit.
    kept: bool,
    /// The user's folder of a local folder project.
    folder: Files,
    known: [(String, &'static str); 9],
}

impl Ended {
    fn told(&self) -> &str {
        let feedback: Vec<&Value> = self.messages.iter().filter(|m| m["type"] == "EXECUTION_FEEDBACK").collect();
        assert_eq!(feedback.len(), 1, "{:?}", self.messages);
        feedback[0]["content"].as_str().unwrap()
    }

    /// Stopped for `reason` with `why` said, after `asked` calls of the reviewer; nothing merged or lost.
    fn assert_blocked(&self, reason: &str, why: &str, asked: usize) {
        assert_eq!((&self.record["phase"], &self.record["blockReason"]), (&json!("BLOCKED"), &json!(reason)), "{}", self.told());
        assert!(self.told().contains(why), "{}", self.told());
        assert_eq!(self.asked.len(), asked, "calls of the reviewer");
        assert!(!self.merged, "merged");
        assert!(self.kept, "the candidate is gone");
        let receipt = super::delivery::project(&self.record);
        assert_eq!(
            (&receipt["reason"], &receipt["review"], &receipt["integration"], &receipt["attention"]),
            (&json!(reason), &json!("blocked"), &json!("none"), &json!(true))
        );
        if asked == 0 {
            assert!(self.record.get("review").is_none() && self.record["preflight"].get("results").is_none(), "{}", self.record);
            assert!(!self.events.iter().any(|e| e["type"] == "BATCH_REVIEW_UPDATED"), "a review was announced");
            assert!(self.messages.iter().all(|m| m["senderId"] != BOSS), "said in the reviewer's name");
        }
    }

    fn assert_merged(&self) {
        assert_eq!(self.record["phase"], "PUBLISHED", "{}", self.told());
        assert_eq!(super::delivery::project(&self.record)["reason"], "MERGED");
        assert_eq!((self.asked.len(), self.merged), (1, true));
    }

    /// All of it without what differs from run to run.
    fn text(&self) -> String {
        let all = json!({"record": self.record, "messages": self.messages, "events": self.events, "asked": self.asked,
            "merged": self.merged, "kept": self.kept});
        let id = Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap();
        let message = Regex::new("msg_[0-9a-f-]{10}").unwrap();
        fn plain(value: Value, change: &dyn Fn(String) -> String) -> Value {
            match value {
                Value::String(s) => json!(change(s)),
                Value::Array(list) => list.into_iter().map(|v| plain(v, change)).collect(),
                Value::Object(map) => map
                    .into_iter()
                    .map(|(k, v)| {
                        let v = if k == "elapsedMs" && v.is_number() { json!("<ms>") } else { plain(v, change) };
                        (change(k), v)
                    })
                    .collect::<Map<_, _>>()
                    .into(),
                Value::Number(n) if n.as_i64().is_some_and(|n| n > 1_600_000_000_000) => json!("<time>"),
                other => other,
            }
        }
        let change = |mut s: String| {
            for (value, name) in &self.known {
                // Inside a JSON text (the reviewer's request) a path is escaped.
                s = s.replace(value, name);
            }
            message.replace_all(&id.replace_all(&s, "<id>"), "<message>").into_owned()
        };
        serde_json::to_string_pretty(&plain(all, &change)).unwrap()
    }
}

// ---- organizations ----

fn position(rank: i64, name: &str, change: Value) -> Value {
    let mut grants = json!({ "canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
        "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
        "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null });
    grants.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    json!({ "id": format!("pos_{:016}", name.len() * 100 + rank as usize), "name": name, "rank": rank, "badge": "teal", "grants": grants,
            "duties": { "summary": "职责", "items": [], "focusRoles": [], "tags": [] }, "payMultiplierPct": 100, "sortOrder": rank })
}

/// `members`: who holds the position with which index.
fn org(enforced: bool, outranks: bool, positions: &[Value], members: &[(&str, usize)]) -> Draft {
    let members: Vec<Value> = members
        .iter()
        .map(|(id, at)| json!({ "agentId": id, "positionId": positions[*at]["id"], "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {} }))
        .collect();
    serde_json::from_value(json!({ "enforced": enforced, "rules": { "subtreeDispatch": false, "reviewerOutranks": outranks },
        "positions": positions, "departments": [], "members": members }))
    .unwrap()
}

fn stored(draft: Draft) -> Change {
    Box::new(move |conn| {
        let revision = org_store::load(conn).unwrap().revision;
        assert!(org_store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
    })
}

/// Everybody has a position; the reviewer's is `change`d from one that allows everything.
fn led_by(change: Value) -> Draft {
    org(
        true,
        false,
        &[position(2, "经理", change), position(5, "员工", json!({}))],
        &[(BOSS, 0), ("claude", 1), ("codex", 1), ("gemini", 1)],
    )
}

/// Everybody has a position; that of `claude`, who leads, is `change`d from one that allows everything.
fn led_by_claude(change: Value) -> Draft {
    org(true, false, &[position(2, "经理", change), position(5, "员工", json!({}))], &[("claude", 0), ("codex", 1), ("gemini", 1)])
}

/// G2 is on; the ranks of the reviewer, of `codex` who delivered and of `gemini` who failed.
fn ranks(boss: i64, codex: i64, gemini: i64) -> Draft {
    let positions = [position(boss, "复核人", json!({})), position(codex, "写手", json!({})), position(gemini, "老前辈们", json!({}))];
    org(true, true, &positions, &[(BOSS, 0), ("codex", 1), ("gemini", 2)])
}

fn put(key: &'static str, value: Value) -> Change {
    Box::new(move |conn| {
        let mut record = runs::get_run(conn, RUN).unwrap().unwrap();
        record[key] = value;
        runs::save_run(conn, RUN, &record).unwrap();
    })
}

fn company(draft: &Draft) -> Value {
    let mut record = Map::new();
    stamp(&mut record, Company::of(draft).as_ref());
    record.remove("org").unwrap()
}

const P1: &str = "“接口主控”的职位“经理”不允许当主控。可以在“设置 → 团队 → 组织架构”里改。";
const P2: &str = "“接口主控”的职位“经理”不允许复核。可以在“设置 → 团队 → 组织架构”里改。";
const CLAUDE_P2: &str = "“克劳德”的职位“经理”不允许复核。可以在“设置 → 团队 → 组织架构”里改。";
const G2: &str = "“接口主控”职级没有高过这一轮所有干活的人，不能由他复核。可以在“设置 → 团队 → 组织架构”里改。";

// ---- before the review ----

#[tokio::test(flavor = "multi_thread")]
async fn a_member_whose_position_forbids_it_does_not_review() {
    for (change, reason, why) in [
        (json!({"canSupervise": false}), "REVIEW_NOT_PERMITTED", P1),
        (json!({"canReview": false}), "REVIEW_NOT_PERMITTED", P2),
        // P1 is what a review rests on, so it is the one named.
        (json!({"canSupervise": false, "canReview": false}), "REVIEW_NOT_PERMITTED", P1),
    ] {
        let g = Gate::new(BOSS).await;
        g.change(stored(led_by(change))).await;
        g.finish().await.assert_blocked(reason, &format!("候选已保留，未合入。{why}"), 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_has_to_rank_above_everybody_who_worked_on_the_run() {
    // The last of them is below the reviewer in each case but one; who failed earlier counts as well.
    for (boss, codex, gemini) in [(3, 5, 2), (3, 5, 3), (3, 2, 5), (3, 3, 5)] {
        let g = Gate::new(BOSS).await;
        g.change(stored(ranks(boss, codex, gemini))).await;
        g.finish().await.assert_blocked("REVIEW_RANK", G2, 0);
    }
    let g = Gate::new(BOSS).await;
    g.change(stored(ranks(3, 4, 5))).await;
    g.finish().await.assert_merged();
}

// Work a rework threw away was still that member's, and the attempt that replaced it is not the only one asked about.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_whose_work_was_thrown_away_counts_as_well() {
    for (gemini, allowed) in [(2, false), (5, true)] {
        let mut g = Gate::new(BOSS).await;
        // What `finish::requeue` leaves of an attempt that delivered.
        let mut first = attempt("gemini", Some((g.thread.as_str(), g.base.as_str(), g.base.as_str())));
        for (key, value) in [
            ("id", json!("first")),
            ("startedAt", json!(1)),
            ("exitedAt", json!(2)),
            ("rework", json!("direct")),
            ("invalidated", json!(true)),
        ] {
            first[key] = value;
        }
        g.run.evidence["attempts"][0] = first;
        g.change(stored(ranks(3, 5, gemini))).await;
        let ended = g.finish().await;
        if allowed {
            ended.assert_merged();
        } else {
            ended.assert_blocked("REVIEW_RANK", G2, 0);
        }
    }
}

// The installed Claude CLI is asked about like any other member. Everything else it needs is granted.
#[tokio::test(flavor = "multi_thread")]
async fn a_claude_whose_position_forbids_it_does_not_review() {
    for (change, allowed) in [(json!({"canReview": false}), false), (json!({}), true)] {
        let mut g = Gate::new("claude").await;
        g.claude_reviews().await;
        g.change(stored(led_by_claude(change))).await;
        let ended = g.finish().await;
        if allowed {
            ended.assert_merged();
        } else {
            ended.assert_blocked("REVIEW_NOT_PERMITTED", &format!("候选已保留，未合入。{CLAUDE_P2}"), 0);
        }
    }
}

// `delivery::independent` stops a run without attempts before positions are asked; were it not there, G2
// still would not take "above nobody" for "above everybody".
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_names_nobody_who_worked_on_it_is_not_reviewed() {
    let mut g = Gate::new(BOSS).await;
    g.change(stored(ranks(1, 5, 5))).await;
    assert_eq!(org_refusal(&g.state, &g.run, "接口主控").await, None);
    g.run.evidence.insert("attempts".into(), json!([]));
    assert_eq!(org_refusal(&g.state, &g.run, "接口主控").await, Some(("REVIEW_RANK", G2.into())));
    g.finish().await.assert_blocked("REVIEW_UNAVAILABLE", "主控参与过本轮执行，不能复核自己的交付。", 0);
}

// What the run began under holds as well, and is read from the stored record.
#[tokio::test(flavor = "multi_thread")]
async fn a_right_given_after_the_start_does_not_count() {
    let g = Gate::new(BOSS).await;
    g.change(put("org", company(&led_by(json!({"canReview": false}))))).await;
    g.change(stored(led_by(json!({})))).await;
    let why = "不允许复核。这一轮按开始时的规定算，在“设置 → 团队 → 组织架构”里改了之后，要重新发起才算数。";
    g.finish().await.assert_blocked("REVIEW_NOT_PERMITTED", why, 0);
}

// The member asked about is the one whose verdict it would be (`run.supervisor_id`), not who leads the
// session by now, and not who the record says approved it.
#[tokio::test(flavor = "multi_thread")]
async fn the_member_asked_about_is_the_one_who_reviews() {
    let hand_over = |g: &Gate| {
        let sid = g.session.clone();
        let change: Change = Box::new(move |conn| {
            conn.execute("UPDATE sessions SET supervisor_agent_id = 'claude' WHERE id = ?1", [&sid]).unwrap();
        });
        change
    };
    let positions = [position(2, "经理", json!({"canReview": false})), position(2, "总经理", json!({}))];
    let only = |barred: &str, free: &str| org(true, false, &positions, &[(barred, 0), (free, 1)]);
    let g = Gate::new(BOSS).await;
    g.change(hand_over(&g)).await;
    g.change(stored(only(BOSS, "claude"))).await;
    g.finish().await.assert_blocked("REVIEW_NOT_PERMITTED", P2, 0);

    let g = Gate::new(BOSS).await;
    g.change(hand_over(&g)).await;
    g.change(stored(only("claude", BOSS))).await;
    g.finish().await.assert_merged();

    // Approved while `claude` led, dispatched and reviewed by `api_boss`.
    let mut g = Gate::new("claude").await;
    g.run.supervisor_id = BOSS.into();
    g.change(stored(only(BOSS, "claude"))).await;
    g.finish().await.assert_blocked("REVIEW_NOT_PERMITTED", P2, 0);
}

// ---- after the review, before the merge ----

#[tokio::test(flavor = "multi_thread")]
async fn a_right_taken_away_during_the_review_stops_the_merge() {
    let after = "主控验收后又核对了一次组织架构，候选已保留，未合入。";
    for (change, reason, why) in [
        (led_by(json!({"canSupervise": false})), "REVIEW_NOT_PERMITTED", P1),
        (led_by(json!({"canReview": false})), "REVIEW_NOT_PERMITTED", P2),
        (ranks(3, 5, 2), "REVIEW_RANK", G2),
    ] {
        let g = Gate::new(BOSS).await;
        g.change(stored(led_by(json!({})))).await;
        g.during(stored(change));
        let ended = g.finish().await;
        ended.assert_blocked(reason, &format!("{after}{why}"), 1);
        assert_eq!(ended.record["review"]["passed"], true, "the review itself passed");
        assert!(ended.record.get("publishIntent").is_none(), "a merge was begun");
    }
    // Neither does it wait for the user to merge it with one click.
    let mut g = Gate::new(BOSS).await;
    g.run.allow_auto_publish = false;
    g.change(stored(led_by(json!({})))).await;
    g.during(stored(led_by(json!({"canReview": false}))));
    g.finish().await.assert_blocked("REVIEW_NOT_PERMITTED", P2, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_right_taken_from_claude_during_its_review_stops_the_merge() {
    let mut g = Gate::new("claude").await;
    g.claude_reviews().await;
    g.change(stored(led_by_claude(json!({})))).await;
    g.during(stored(led_by_claude(json!({"canReview": false}))));
    let ended = g.finish().await;
    ended.assert_blocked("REVIEW_NOT_PERMITTED", &format!("主控验收后又核对了一次组织架构，候选已保留，未合入。{CLAUDE_P2}"), 1);
    assert_eq!(ended.record["review"]["passed"], true, "the review itself passed");
    assert!(ended.record.get("publishIntent").is_none(), "a merge was begun");
}

// A local folder has no merge to stop: positions are asked before its write-back is begun. A right taken
// away later than that question, while the write-back waits for the project, is not looked at here.
#[tokio::test(flavor = "multi_thread")]
async fn a_right_taken_away_during_the_review_keeps_a_local_folder_as_it_was() {
    let g = Gate::local(BOSS).await;
    let before = files(g.user.as_ref().unwrap());
    g.change(stored(led_by(json!({})))).await;
    g.during(stored(led_by(json!({"canReview": false}))));
    let ended = g.finish().await;
    assert_eq!(ended.folder, before, "the user's folder was changed: {}", ended.told());
    ended.assert_blocked("REVIEW_NOT_PERMITTED", &format!("主控验收后又核对了一次组织架构，候选已保留，未合入。{P2}"), 1);
    assert_eq!(ended.record["review"]["passed"], true, "the review itself passed");
    assert!(ended.record.get("writeBack").is_none() && ended.record.get("publishIntent").is_none(), "a write-back was begun");

    // With the right left alone the same run does write: nothing else held it back above.
    let g = Gate::local(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    let ended = g.finish().await;
    assert_eq!((&ended.record["phase"], &ended.record["writeBack"]["state"]), (&json!("PUBLISHED"), &json!("written")), "{}", ended.told());
    let written: Vec<&[u8]> = ended.folder.iter().filter(|(path, ..)| path.ends_with("new.txt")).map(|(_, bytes, _)| &bytes[..]).collect();
    assert_eq!(written, [b"delivered\n"]);
}

// The record is read again too: here only what it says of the start changes.
#[tokio::test(flavor = "multi_thread")]
async fn the_second_question_is_put_to_the_record_of_that_moment() {
    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.during(put("org", company(&led_by(json!({"canReview": false})))));
    g.finish().await.assert_blocked("REVIEW_NOT_PERMITTED", "这一轮按开始时的规定算", 1);
}

// ---- while the write-back or the merge waits ----

/// Does `change` in the very statement that records a merge or a write-back as begun: after every question of
/// the review, and before the wait for the database is over.
fn as_it_is_recorded(change: &str) -> Change {
    let triggers: String = ["INSERT", "UPDATE"]
        .map(|on| {
            format!(
                "CREATE TRIGGER as_recorded_{on} AFTER {on} ON app_settings WHEN NEW.key = 'orchestration_run:{RUN}'
                 AND json_extract(NEW.value_json, '$.phase') = 'PUBLISHING' BEGIN {change}; END;"
            )
        })
        .concat();
    Box::new(move |conn| conn.execute_batch(&triggers).unwrap())
}

fn damaged_policy(conn: &mut Connection) {
    conn.execute("UPDATE app_settings SET value_json = '{' WHERE key = ?1", [super::super::routing::POLICY_KEY]).unwrap();
}

const NO_CHECKS: &str = "当前工作区对检查“test”的自动验证批准已经撤掉了。请先在「调度策略」的“自动验证批准”里重新勾上，再重新发起。";
const NO_COMMANDS: &str = "检查要运行的工作区命令已经不再允许了。请先在「调度策略」的“工作区命令”里重新允许，再重新发起。";
const NOT_READ: &str = "授权的记录现在读不出来，没法核对。请稍后重新发起。";
const AS_IT_WAS: &str = "主控验收通过，候选已保留。没有写回，你的文件夹保持原样。";
const NOT_MERGED: &str = "主控验收通过，但合入之前又核对了一次，没有合入，候选已保留。";

fn assert_not_begun(ended: &Ended) {
    assert_eq!(ended.record["review"]["passed"], true, "the review itself passed");
    assert_eq!(ended.record["publishIntent"], "", "a merge or a write-back is still intended");
    assert!(ended.record.get("writeBack").is_none(), "{}", ended.record);
    assert!(ended.record.get("cancelled").is_none(), "{}", ended.record);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_taken_back_while_a_write_back_waits_for_the_folder_counts() {
    let damaged: Change = Box::new(|conn| {
        conn.execute("UPDATE org_positions SET grants_json = '{}'", []).unwrap();
    });
    let changes: [(Change, &str, &str); 7] = [
        (Box::new(revoke_checks), "CHECK_PERMISSION", NO_CHECKS),
        (Box::new(revoke_commands), "CHECK_PERMISSION", NO_COMMANDS),
        (stored(led_by(json!({"canSupervise": false}))), "REVIEW_NOT_PERMITTED", P1),
        (stored(led_by(json!({"canReview": false}))), "REVIEW_NOT_PERMITTED", P2),
        (stored(ranks(3, 5, 2)), "REVIEW_RANK", G2),
        // Nobody took anything back here, and nobody is told so.
        (Box::new(damaged_policy), "INSUFFICIENT_EVIDENCE", NOT_READ),
        (
            damaged,
            "INSUFFICIENT_EVIDENCE",
            "组织架构的数据读不出来，所以没有放行。在“设置 → 团队 → 组织架构”里能看到坏在哪里，也能关掉限制。",
        ),
    ];
    for (change, reason, why) in changes {
        let g = Gate::local(BOSS).await;
        g.change(stored(led_by(json!({})))).await;
        let (before, state) = (files(g.user.as_ref().unwrap()), g.state.clone());
        let ended = g.finish_in_line(async move { change_in(&state, change).await }).await;
        assert_eq!(ended.folder, before, "the user's folder was changed: {}", ended.told());
        ended.assert_blocked(reason, &format!("{AS_IT_WAS}{why}"), 1);
        assert_not_begun(&ended);
    }
}

// Local auto write-back also re-checks delivery write-scope (`position_limits::before_merge`) under the lock.
#[tokio::test(flavor = "multi_thread")]
async fn scope_narrowed_while_write_back_waits_stops_with_scope_refused() {
    let g = Gate::local(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    let (before, state) = (files(g.user.as_ref().unwrap()), g.state.clone());
    let narrow_scope: Change = Box::new(|conn| {
        let org_store::Org { revision, mut draft, .. } = org_store::load(conn).unwrap();
        for p in &mut draft.positions {
            p.grants.write_scope = vec!["docs/".into()];
        }
        org_store::replace(conn, revision, draft, |_, _| Ok(())).unwrap();
    });
    let ended = g.finish_in_line(async move { change_in(&state, narrow_scope).await }).await;
    assert_eq!(ended.folder, before, "user folder touched despite narrowed scope: {}", ended.told());
    assert_eq!(ended.record["phase"], "INTERRUPTED", "{}", ended.told());
    assert_eq!(ended.record["blockReason"], position_limits::SCOPE_REFUSED, "{}", ended.record);
    assert!(ended.told().contains("职位写入范围"), "{}", ended.told());
}

async fn change_in(state: &Shared, change: Change) {
    let done = state.db.call(move |conn| {
        change(conn);
        Ok(())
    });
    done.await.unwrap();
}

// When enforcement is off, the position half is a no-op and the stored record is byte-identical to having no org.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_back_that_waited_goes_on_when_nothing_was_taken_back() {
    // Positions that would refuse everybody, and the switch off.
    let nobody = position(9, "旁听", json!({"canSupervise": false, "canReview": false, "writeScope": ["docs/"]}));
    let off = org(false, true, &[nobody], &[(BOSS, 0), ("claude", 0), ("codex", 0), ("gemini", 0)]);
    let g_plain = Gate::local(BOSS).await;
    let state_plain = g_plain.state.clone();
    let plain = g_plain.finish_in_line(async move { change_in(&state_plain, Box::new(|_: &mut Connection| ())).await }).await;

    let g_off = Gate::local(BOSS).await;
    let state_off = g_off.state.clone();
    let with_off = g_off.finish_in_line(async move { change_in(&state_off, stored(off)).await }).await;

    assert_eq!(
        (&with_off.record["phase"], &with_off.record["writeBack"]["state"]),
        (&json!("PUBLISHED"), &json!("written")),
        "{}",
        with_off.told()
    );
    assert!(with_off.folder.iter().any(|(path, bytes, _)| path.ends_with("new.txt") && bytes == b"delivered\n"));
    // Byte-for-byte parity of normalized stored record, messages, and events when enforcement is off.
    let norm = |e: &Ended| {
        let re_wb = Regex::new(r"wb-[0-9a-f]{24}").unwrap();
        let re_user = Regex::new(r"af-kernel-rs-review-gate-user-[0-9a-f]+").unwrap();
        let text = e.text();
        let s = re_wb.replace_all(&text, "<wb>");
        re_user.replace_all(&s, "<user>").into_owned()
    };
    assert_eq!(norm(&with_off), norm(&plain), "enforced=false must leave stored record and events byte-identical");

    let g_ok = Gate::local(BOSS).await;
    let state_ok = g_ok.state.clone();
    let ended = g_ok.finish_in_line(async move { change_in(&state_ok, stored(led_by(json!({})))).await }).await;
    assert_eq!((&ended.record["phase"], &ended.record["writeBack"]["state"]), (&json!("PUBLISHED"), &json!("written")), "{}", ended.told());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_leave_for_claude_to_review_counts_until_the_folder_is_had() {
    let mut g = Gate::local("claude").await;
    g.claude_reviews().await;
    let (before, state, key) = (files(g.user.as_ref().unwrap()), g.state.clone(), g.run.workspace_key.clone());
    let change: Change = Box::new(move |conn| {
        store::save_policy(conn, &json!({"cliReviewByWorkspace": {key: false}})).unwrap();
    });
    let ended = g.finish_in_line(async move { change_in(&state, change).await }).await;
    assert_eq!(ended.folder, before, "the user's folder was changed: {}", ended.told());
    let why = "当前工作区已经不允许 Claude CLI 主控复核了。请先在「调度策略」里重新允许，再重新发起。";
    ended.assert_blocked("CHECK_PERMISSION", &format!("{AS_IT_WAS}{why}"), 1);
    assert_not_begun(&ended);
}

// Both came while it waited: the user stopped the run, and that is what it is told as.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_is_stopped_as_well_is_told_as_stopped() {
    // The click on "stop", the same with the run already aborted, and an abort alone (the kernel shuts down).
    for (by_click, by_abort) in [(true, false), (true, true), (false, true)] {
        let mut g = Gate::local(BOSS).await;
        let (abort, watched) = tokio::sync::watch::channel(false);
        g.run.abort = watched;
        let (before, state, stops) = (files(g.user.as_ref().unwrap()), g.state.clone(), g.run.stops.clone());
        let ended = g
            .finish_in_line(async move {
                change_in(&state, Box::new(revoke_checks)).await;
                if by_click {
                    assert_eq!(stops.stop(), Phase::Stopped);
                }
                if by_abort {
                    abort.send(true).unwrap();
                }
            })
            .await;
        assert_eq!(ended.folder, before, "written after it was stopped");
        assert_eq!(ended.record["phase"], "INTERRUPTED", "{}", ended.told());
        assert!(!by_click || ended.record["cancelled"] == true, "{}", ended.record);
        assert!(ended.told().contains("本轮已取消") && !ended.told().contains("撤掉"), "{}", ended.told());
        assert_ne!(ended.record["blockReason"], "CHECK_PERMISSION", "{}", ended.record);
    }

    // Same for Git merge: abort alone (without clicking stop) while refused under candidate lock -> INTERRUPTED, not BLOCKED.
    let mut g = Gate::new(BOSS).await;
    let (abort, watched) = tokio::sync::watch::channel(false);
    g.run.abort = watched;
    let leave =
        Leave {
            workspace_key: g.run.workspace_key.clone(), checks: vec!["test".into()], reviewer: "接口主控".into(), ..Leave::default()
        };
    let (integration, stops, state, sha) = (g.run.integration.clone().unwrap(), g.run.stops.clone(), g.state.clone(), g.sha.clone());
    let steps = integration.steps().await;
    let meanwhile = async {
        let begun = async {
            while stops.phase() != (Phase::Landing { wanted: false }) {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(HANG_GUARD, begun).await.expect("the merge never began");
        change_in(&state, Box::new(revoke_checks)).await;
        abort.send(true).unwrap();
        drop(steps);
    };
    let ((phase, keep, told), ()) = tokio::join!(super::merge(&g.state, &mut g.run, &integration, &sha, &leave), meanwhile);
    assert_eq!((phase, keep), ("INTERRUPTED", true), "{told}");
    assert!(!g.run.cancelled, "abort alone must not set user-cancelled");
    assert!(told.contains("本轮已取消"), "{told}");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_taken_back_while_a_merge_is_recorded_counts() {
    let policy = super::super::routing::POLICY_KEY;
    let no_checks = format!(
        "UPDATE app_settings SET value_json = json_set(value_json, '$.approvedVerificationChecksByWorkspace', json('{{}}')) WHERE key = '{policy}'"
    );
    let no_review = "UPDATE org_positions SET grants_json = json_set(grants_json, '$.canReview', json('false'))";
    for (change, reason, why) in [(no_checks.as_str(), "CHECK_PERMISSION", NO_CHECKS), (no_review, "REVIEW_NOT_PERMITTED", P2)] {
        let g = Gate::new(BOSS).await;
        g.change(stored(led_by(json!({})))).await;
        g.change(as_it_is_recorded(change)).await;
        let ended = g.finish().await;
        ended.assert_blocked(reason, &format!("{NOT_MERGED}{why}"), 1);
        assert_not_begun(&ended);
    }
}

// The merge has begun and stands in line for the candidate.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_taken_back_while_a_merge_waits_for_the_candidate_counts() {
    let cases: [(Change, Option<(&str, &str)>); 3] = [
        (Box::new(revoke_checks), Some(("CHECK_PERMISSION", NO_CHECKS))),
        (stored(led_by(json!({"canReview": false}))), Some(("REVIEW_NOT_PERMITTED", P2))),
        (Box::new(|_| ()), None),
    ];
    for (change, refused) in cases {
        let mut g = Gate::new(BOSS).await;
        g.change(stored(led_by(json!({})))).await;
        let leave = Leave {
            workspace_key: g.run.workspace_key.clone(),
            checks: vec!["test".into()],
            reviewer: "接口主控".into(),
            ..Leave::default()
        };
        let (integration, stops, state, sha) = (g.run.integration.clone().unwrap(), g.run.stops.clone(), g.state.clone(), g.sha.clone());
        let steps = integration.steps().await;
        let meanwhile = async {
            let begun = async {
                while stops.phase() != (Phase::Landing { wanted: false }) {
                    tokio::task::yield_now().await;
                }
            };
            tokio::time::timeout(HANG_GUARD, begun).await.expect("the merge never began");
            change_in(&state, change).await;
            drop(steps);
        };
        let ((phase, keep, told), ()) = tokio::join!(merge(&state, &mut g.run, &integration, &sha, &leave), meanwhile);
        let merged = git(&g.repo, &["rev-parse", "main"]).await == sha;
        if let Some((reason, why)) = refused {
            assert_eq!((phase, keep, merged), ("BLOCKED", true, false), "{told}");
            assert_eq!(told, format!("{NOT_MERGED}{why}"));
            assert_eq!((&g.run.evidence["blockReason"], &g.run.evidence["publishIntent"]), (&json!(reason), &json!("")));
        } else {
            assert_eq!((phase, keep, merged), ("PUBLISHED", false, true), "{told}");
        }
        integration.close(false).await.unwrap();
        g.server.abort();
    }
}

// ---- what cannot be read ----

#[tokio::test(flavor = "multi_thread")]
async fn a_record_that_cannot_be_read_allows_no_review() {
    let damaged = "这一轮保存的组织架构规定读不出来，没有继续。请重新规划。";
    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.change(put("org", json!({"rules": "?"}))).await;
    g.finish().await.assert_blocked("INSUFFICIENT_EVIDENCE", damaged, 0);

    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.during(put("org", json!({"rules": "?"})));
    g.finish().await.assert_blocked("INSUFFICIENT_EVIDENCE", damaged, 1);

    // The organization itself, damaged by hand. Waiting does not mend it, so the way out is named; once the
    // user has taken it the same run is reviewed and merged.
    let spoil = || -> Change {
        Box::new(|conn| {
            conn.execute("UPDATE org_positions SET grants_json = '{}'", []).unwrap();
        })
    };
    let unreadable = "候选已保留，未合入。组织架构的数据读不出来，所以没有放行。在“设置 → 团队 → 组织架构”里能看到坏在哪里，也能关掉限制。";
    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.change(spoil()).await;
    g.finish().await.assert_blocked("INSUFFICIENT_EVIDENCE", unreadable, 0);

    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.change(spoil()).await;
    g.change(Box::new(|conn| crate::org::unreadable::switch_off(conn).unwrap())).await;
    let ended = g.finish().await;
    assert!(ended.merged, "{}", ended.told());

    // No record at all, or one without its number: `finish` writes both, so the review is asked directly.
    let edits: [Change; 2] = [
        Box::new(|conn| {
            conn.execute("DELETE FROM app_settings WHERE key = 'orchestration_run:run_gate'", []).unwrap();
        }),
        Box::new(|conn| {
            let mut record = runs::get_run(conn, RUN).unwrap().unwrap();
            record.as_object_mut().unwrap().remove("revision");
            repo::write_setting(conn, "orchestration_run:run_gate", &record).unwrap();
        }),
    ];
    for edit in edits {
        let mut g = Gate::new(BOSS).await;
        g.change(stored(led_by(json!({})))).await;
        g.change(edit).await;
        let sha = g.sha.clone();
        let outcome = review_candidate(&g.state, &mut g.run, &sha).await;
        let Ok(Outcome::Done { phase: "BLOCKED", result, reviewed: false, keep: true }) = outcome else { panic!("not blocked") };
        assert_eq!(result, "候选已保留，未合入。这一轮的记录不完整，核对不了开始时的组织架构规定，没有继续。请重新规划。");
        assert_eq!((&g.run.evidence["blockReason"], g.asked.lock().unwrap().len()), (&json!("INSUFFICIENT_EVIDENCE"), 0));
        g.run.integration.as_ref().unwrap().close(false).await.unwrap();
        g.server.abort();
    }
}

// ---- the ground after an offline preparation ----

// Preparing takes minutes: the project and the candidate are looked at again before anybody is asked for a
// verdict. Only a prepared review does so; every other merge asks `publish` itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_written_during_the_preparation_ends_the_review() {
    for (in_project, why) in [(true, DRAFT_IN_PROJECT), (false, DRAFT_IN_CANDIDATE)] {
        let mut g = Gate::new(BOSS).await;
        let (sha, integration) = (g.sha.clone(), g.run.integration.clone().unwrap());
        let draft = if in_project { &g.repo } else { &integration.execution_path }.join("draft.txt");
        g.prepares("run_gate_draft").await;
        std::fs::write(&draft, "mine\n").unwrap();
        let outcome = review_candidate(&g.state, &mut g.run, &sha).await;
        let Ok(Outcome::Done { phase, result, reviewed, keep }) = outcome else { panic!("{why}: no end that says why") };
        assert_eq!(result, ground_moved(why, "结果都还在候选分支里。"));
        assert_eq!((phase, reviewed, keep), ("BLOCKED", false, true), "{why}");
        assert_eq!(g.asked.lock().unwrap().len(), 0, "{why}: a reviewer was asked");
        assert_eq!(git(&g.repo, &["rev-parse", "main"]).await, g.base, "{why}: merged");
        assert!(!g.run.evidence.contains_key("review") && !g.run.evidence.contains_key("publishIntent"), "{why}");
        assert_eq!((integration.source_ref().await, std::fs::read_to_string(&draft).unwrap()), (sha, "mine\n".into()));
        std::fs::remove_file(&draft).unwrap();
        integration.close(false).await.unwrap();
        g.server.abort();
    }
}

fn ground_moved(why: &str, kept: &str) -> String {
    format!("动手前又看了一眼现场，没有通过核对，所以未合入。原因：{why}。{kept}")
}

// The user reads the same in the message that ends the run, not only that it ended.
#[tokio::test(flavor = "multi_thread")]
async fn the_user_is_told_why_the_ground_stopped_a_prepared_review() {
    for (local, in_project, why) in [(false, true, DRAFT_IN_PROJECT), (false, false, DRAFT_IN_CANDIDATE), (true, false, DRAFT_IN_CANDIDATE)]
    {
        let mut g = if local { Gate::local(BOSS).await } else { Gate::new(BOSS).await };
        let at = if in_project { g.repo.clone() } else { g.run.integration.as_ref().unwrap().execution_path.clone() };
        g.prepares("run_gate_told").await;
        std::fs::write(at.join("draft.txt"), "mine\n").unwrap();
        let ended = g.finish().await;
        let told = ended.told();
        let kept = if local { "结果都还保留着。" } else { "结果都还在候选分支里。" };
        assert!(told.starts_with(&ground_moved(why, kept)), "{local}: {told}");
        assert_eq!(told.contains("候选分支"), !local, "{told}");
        assert_eq!((&ended.record["phase"], ended.asked.len(), ended.merged, ended.kept), (&json!("BLOCKED"), 0, false, true), "{told}");
    }
}

// R9-R: a run that began while somebody's position was gone already. One who worked on it, or reviews it, stops
// it, and the sentence says who, why, and what helps: mending the position does not. Somebody who took no part
// does not matter.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_begun_with_a_position_gone_says_who_and_what_helps() {
    let began_without = |who: &str| {
        let mut record = company(&led_by(json!({})));
        record["members"].as_array_mut().unwrap().iter_mut().filter(|m| m["agentId"] == who).for_each(|m| m["positionId"] = json!("gone"));
        put("org", record)
    };
    for (who, name) in [("codex", "小码"), (BOSS, "接口主控")] {
        let g = Gate::new(BOSS).await;
        g.change(stored(led_by(json!({})))).await;
        g.change(began_without(who)).await;
        let why = format!(
            "候选已保留，未合入。这一轮开始时，“{name}”的职位就已经在组织架构里找不到了，不知道允许做什么，所以没有放行。这一轮只认开始时的规定，现在重新选职位也不会放开它。可以在“设置 → 团队 → 组织架构”里关掉职位限制；或者重新选好职位，再重新规划，开新的一轮。"
        );
        g.finish().await.assert_blocked("INSUFFICIENT_EVIDENCE", &why, 0);
        // What it says helps.
        let g = Gate::new(BOSS).await;
        g.change(stored(led_by(json!({})))).await;
        g.change(began_without(who)).await;
        g.change(Box::new(|conn| {
            conn.execute("UPDATE org_settings SET enforced = 0", []).unwrap();
        }))
        .await;
        g.finish().await.assert_merged();
    }
    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.change(began_without("claude")).await;
    g.finish().await.assert_merged();
}

// A session that spells its supervisor another way is held to the same position.
#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_spelled_another_way_has_the_same_position() {
    let mut g = Gate::new(BOSS).await;
    let mut barred = led_by(json!({}));
    for position in &mut barred.positions {
        position.grants.can_review = false;
    }
    g.change(stored(barred)).await;
    g.run.supervisor_id = "API_Boss".into();
    let ended = g.finish().await;
    assert_eq!(ended.record["phase"], "BLOCKED", "{}", ended.told());
    assert!(ended.told().contains("不允许复核") && ended.asked.is_empty() && !ended.merged, "{}", ended.told());
}

// The same position gone only now: with ranks that count, the one who worked is named.
#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_needs_a_rank_nobody_knows_names_whose() {
    let g = Gate::new(BOSS).await;
    g.change(stored(ranks(1, 5, 5))).await;
    g.change(put("org", company(&ranks(1, 5, 5)))).await;
    let lose = "PRAGMA foreign_keys = OFF; UPDATE org_members SET position_id = 'gone' WHERE agent_id = 'codex'; PRAGMA foreign_keys = ON;";
    g.change(Box::new(move |conn| conn.execute_batch(lose).unwrap())).await;
    g.finish().await.assert_blocked("REVIEW_RANK", "有人的职位在组织架构里找不到了（“小码”），比不出职级，不能由“接口主控”复核。", 0);
}

// ---- every gate that was there ----

type Prepare = fn(&mut Gate);

/// The ways a review ended before positions were asked, each with who leads the run.
const WAYS: [(&str, &str, Prepare); 9] = [
    ("merged", BOSS, |_| ()),
    ("waits for the user", BOSS, |g| g.run.allow_auto_publish = false),
    ("the reviewer worked on it", BOSS, |g| g.worked(&[BOSS, "codex"])),
    ("no check granted", BOSS, |g| g.run.policy = json!({})),
    ("no Claude CLI review granted", "claude", |_| ()),
    ("checks revoked during the review", BOSS, |g| g.during(Box::new(revoke_checks))),
    ("commands revoked during the review", BOSS, |g| g.during(Box::new(revoke_commands))),
    ("rework", BOSS, |g| *g.answer.lock().unwrap() = verdict("NEEDS_REWORK", &g.sha)),
    ("no usable answer", BOSS, |g| *g.answer.lock().unwrap() = "好的".into()),
];

fn revoke_checks(conn: &mut Connection) {
    let run = runs::get_run(conn, RUN).unwrap().unwrap();
    let key = run["workspaceKey"].as_str().unwrap();
    store::save_policy(conn, &json!({"approvedVerificationChecksByWorkspace": {key: []}})).unwrap();
}

fn revoke_commands(conn: &mut Connection) {
    let requests = consent::list_requests(conn, None).unwrap();
    assert_eq!(requests.len(), 1);
    assert!(consent::revoke(conn, requests[0]["id"].as_str().unwrap()).unwrap());
}

async fn every_way(draft: Option<Draft>) -> Vec<(&'static str, Ended)> {
    let mut all = Vec::new();
    for (name, supervisor, prepare) in WAYS {
        let mut g = Gate::new(supervisor).await;
        if let Some(draft) = draft.clone() {
            g.change(stored(draft)).await;
        }
        prepare(&mut g);
        all.push((name, g.finish().await));
    }
    all
}

fn assert_as_before(now: &[(&str, Ended)]) {
    // What the kernel of 9cdc7012 did, by this same test without `org_refusal`.
    let before: Vec<(String, String)> = serde_json::from_str(include_str!("review_gate_off.json")).unwrap();
    assert_eq!(now.len(), before.len());
    for ((name, now), (known, before)) in now.iter().zip(&before) {
        assert_eq!(name, known);
        assert_eq!(now.text(), *before, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn with_nothing_enforced_a_review_goes_as_it_did() {
    // Positions that would refuse everybody, and the switch off.
    let nobody = position(9, "旁听", json!({"canSupervise": false, "canReview": false}));
    let off = org(false, true, &[nobody], &[(BOSS, 0), ("claude", 0), ("codex", 0), ("gemini", 0)]);
    assert_as_before(&every_way(Some(off)).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_positions_a_review_goes_as_it_did() {
    assert_as_before(&every_way(Some(org(true, false, &[position(1, "空缺", json!({}))], &[]))).await);
}

// A position that allows the review stands in for no other gate. The rank rule is off, so that nothing in
// the organization stops a reviewer who worked on the run: only the gate that was there does.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_that_allows_everything_opens_no_other_gate() {
    let first = position(1, "董事长", json!({}));
    let all = org(true, false, &[first, position(5, "员工", json!({}))], &[(BOSS, 0), ("claude", 0), ("codex", 1), ("gemini", 1)]);
    let now = every_way(Some(all)).await;
    let ended: Vec<(&str, &str, &str, usize)> = now
        .iter()
        .map(|(name, e)| (*name, e.record["phase"].as_str().unwrap(), e.record["blockReason"].as_str().unwrap(), e.asked.len()))
        .collect();
    assert_eq!(
        ended[2..7],
        [
            ("the reviewer worked on it", "BLOCKED", "REVIEW_UNAVAILABLE", 0),
            ("no check granted", "BLOCKED", "CHECK_PERMISSION", 0),
            ("no Claude CLI review granted", "BLOCKED", "REVIEW_UNAVAILABLE", 0),
            ("checks revoked during the review", "BLOCKED", "CHECK_PERMISSION", 1),
            ("commands revoked during the review", "BLOCKED", "CHECK_PERMISSION", 1),
        ]
    );
    assert_as_before(&now);
}

// What the user wrote about the reviewer and those who worked is no part of what a review is asked.
#[tokio::test(flavor = "multi_thread")]
async fn the_reviewer_is_told_nobodys_duties() {
    let mut draft = led_by(json!({}));
    for position in &mut draft.positions {
        (position.name, position.duties.summary) = (format!("秘书{}", position.rank), "看管账本".into());
    }
    for member in &mut draft.members {
        member.personal_duty = "只写测试".into();
    }
    let g = Gate::new(BOSS).await;
    g.change(stored(draft)).await;
    let ended = g.finish().await;
    ended.assert_merged();
    for text in ["秘书", "看管账本", "只写测试", "岗位职责"] {
        assert!(!ended.asked[0].contains(text), "the review was told {text}");
    }
}

// Who worked on the run is told so, not to change a position; a consent withdrawn during the review is
// named before a position is.
#[tokio::test(flavor = "multi_thread")]
async fn the_reasons_that_were_there_come_first() {
    let mut g = Gate::new(BOSS).await;
    g.worked(&[BOSS, "codex"]);
    g.change(stored(led_by(json!({"canReview": false})))).await;
    g.finish().await.assert_blocked("REVIEW_UNAVAILABLE", "主控参与过本轮执行，不能复核自己的交付。", 0);

    let g = Gate::new(BOSS).await;
    g.change(stored(led_by(json!({})))).await;
    g.during(Box::new(|conn| {
        revoke_checks(conn);
        stored(led_by(json!({"canReview": false})))(conn);
    }));
    g.finish().await.assert_blocked("CHECK_PERMISSION", "主控验收后验证授权已变更，未合入。", 1);
}

#[path = "passed_then_blocked_tests.rs"]
mod passed_then_blocked;
