//! What the position of a member says of an attempt: its files, its time, and whether there is another one (R7). The
//! executor is a closure, all else is the real way of an attempt.

use super::*;
use crate::orchestrator::{position_limits, runs, store};
use crate::org;

fn done() -> RunOutcome {
    RunOutcome {
        exit: Exit { code: Some(0), timed_out: false, started: true },
        abandoned: None,
        setup_failed: None,
        prompt_chars: 0,
        too_long: None,
    }
}

/// Gives each of `members` a position of its own, which allows everything but what `change` says.
async fn organize(state: &Shared, enforced: bool, members: &[(&str, Value)]) {
    let position = |(i, (_, change)): (usize, &(&str, Value))| {
        let mut grants = json!({"canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
            "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
            "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null});
        grants.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        json!({"id": format!("pos_{i:016}"), "name": (["员工", "顾问"][i]), "rank": 5, "badge": "teal", "grants": grants,
            "duties": {"summary": "职责", "items": [], "focusRoles": [], "tags": []}, "payMultiplierPct": 100, "sortOrder": i})
    };
    let seat = |(i, (id, _)): (usize, &(&str, Value))| json!({"agentId": id, "positionId": format!("pos_{i:016}"), "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {}});
    let draft: org::model::Draft = serde_json::from_value(json!({"enforced": enforced,
        "rules": {"subtreeDispatch": false, "reviewerOutranks": false}, "departments": [],
        "positions": members.iter().enumerate().map(position).collect::<Vec<_>>(),
        "members": members.iter().enumerate().map(seat).collect::<Vec<_>>()}))
    .unwrap();
    let save = move |conn: &mut rusqlite::Connection| {
        let revision = org::store::load(conn)?.revision;
        assert!(org::store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
        Ok(())
    };
    state.db.call(save).await.unwrap();
}

async fn sql(state: &Shared, text: impl Into<String>) {
    let text = text.into();
    state.db.call(move |conn| Ok(conn.execute_batch(&text)?)).await.unwrap();
}

async fn stored(state: &Shared, run_id: &str) -> Value {
    let id = run_id.to_string();
    state.db.call(move |conn| runs::get_run(conn, &id)).await.unwrap().unwrap()
}

/// Rows a write would refuse: what a position allows is not known.
const SPOIL: &str = "UPDATE org_positions SET grants_json = json_object('was', json(grants_json));";

async fn show(ws: &std::path::Path, args: &[&str]) -> String {
    let out = crate::worktree::git_limited(ws, args, Duration::from_secs(10)).await;
    assert!(out.ok, "{args:?}: {out:?}");
    out.stdout
}

struct Fix {
    ws: util::TestDir,
    _data: util::TestDir,
    state: Shared,
    run: RunRef,
    job: Job,
    run_id: String,
    tid: String,
    head: String,
}

impl Fix {
    async fn new(tag: &str) -> Fix {
        let (ws, _data, state, run, job, run_id, tid) = setup_lifecycle_fixture(tag).await;
        let head = show(&ws, &["rev-parse", "HEAD"]).await;
        Fix { ws, _data, state, run, job, run_id, tid, head }
    }

    /// The files the task names; `None`: it names none.
    async fn scope(&mut self, scope: Option<Value>) {
        let mut task = json!({"id": "task1", "title": "task-1"});
        if let Some(scope) = scope {
            task["writeScope"] = scope;
        }
        self.job.task = task.clone();
        self.run.lock().await.tasks[0] = task;
    }

    fn job(&self) -> Job {
        Job {
            thread_id: self.job.thread_id.clone(),
            task: self.job.task.clone(),
            agent: self.job.agent.clone(),
            pinned: self.job.pinned.clone(),
            base: self.job.base.clone(),
            level: self.job.level,
        }
    }

    async fn thread(&self) -> Value {
        get_thread(&self.state, &self.tid).await.unwrap()
    }

    /// Runs the task; `work` is what the member does in attempt n. Gives the time limits its attempts got.
    async fn play<F, Fut>(&self, work: F) -> Vec<i64>
    where
        F: Fn(i64, Shared, std::path::PathBuf) -> Fut + Clone,
        Fut: std::future::Future<Output = ()>,
    {
        let limits: Arc<StdMutex<Vec<i64>>> = Arc::default();
        let seen = limits.clone();
        lifecycle_with(&self.state, self.run.clone(), self.job(), move |state, _rt, _job, _thread, ctx, timeout_s, _prompt| {
            let (seen, work) = (seen.clone(), work.clone());
            async move {
                let n = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(timeout_s);
                    seen.len() as i64
                };
                work(n, state, ctx.execution_path).await;
                done()
            }
        })
        .await;
        limits.lock().unwrap().clone()
    }

    /// Nothing of a delivery came further than the folder of its member.
    async fn nothing_came_in(&self, scene: &str) {
        let run = self.run.lock().await;
        let candidate = run.integration.as_ref().unwrap();
        assert_eq!(candidate.source_ref().await, self.head.trim(), "{scene}: the candidate");
        assert_eq!(show(&candidate.execution_path, &["status", "--porcelain"]).await, "", "{scene}: its folder");
        assert_eq!(show(&self.ws, &["rev-parse", "HEAD"]).await, self.head, "{scene}: the project");
        assert_eq!(show(&self.ws, &["status", "--porcelain"]).await, "", "{scene}: its files");
        assert_eq!(std::fs::read_to_string(self.ws.join("a.txt")).unwrap().trim(), "a", "{scene}");
        assert!(!run.commits.contains_key("task1"), "{scene}");
        assert!(run.attempts().last().unwrap()["after"].is_null(), "{scene}");
    }
}

fn put(root: &std::path::Path, files: &[&str]) {
    for file in files {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "mine\n").unwrap();
    }
}

// P11: the stricter of the two, where 0 of the global one is no limit at all.
#[tokio::test(flavor = "multi_thread")]
async fn an_attempt_gets_the_stricter_time_limit() {
    let cases = [(true, 0, 90, 90), (true, 600, 90, 90), (true, 60, 90, 60), (false, 0, 90, 0), (false, 600, 90, 600)];
    for (enforced, global, own, given) in cases {
        let f = Fix::new("limits-time").await;
        f.state.db.call(move |c| store::save_policy(c, &json!({"workerTimeoutSeconds": global}))).await.unwrap();
        organize(&f.state, enforced, &[("codex", json!({"timeLimitSecs": own}))]).await;
        let limits = f.play(|_, _, root| async move { put(&root, &["b.txt"]) }).await;
        assert_eq!(limits, [given], "{enforced} {global} {own}");
        assert_eq!(f.thread().await["status"], "DONE");
        exit_confirm::clear_for_test(&f.state);
    }
}

// P10 and P3 at the place where a delivery is collected. Whatever way a file outside came about, all of it stays out.
#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_outside_of_the_position_stays_out_of_the_project() {
    let src = json!({"writeScope": ["src/"]});
    let none = json!({"canWrite": false});
    let cases: [(&str, &Value, &str); 7] = [
        ("beside", &src, "docs/x.txt"),
        ("another case", &src, "SRC/x.txt"),
        ("like a prefix", &src, "src2/x.txt"),
        ("through ..", &src, "docs/y.txt"),
        ("renamed into it", &src, "a.txt"),
        ("committed by the member", &src, "docs/z.txt"),
        ("may not write", &none, "src/one.txt"),
    ];
    for (scene, grants, outside) in cases {
        let mut f = Fix::new("limits-scope").await;
        f.scope(None).await;
        organize(&f.state, true, &[("codex", grants.clone())]).await;
        let tid = f.tid.clone();
        let starts = f
            .play(move |_, _, root| {
                let tid = tid.clone();
                async move {
                    match scene {
                        "another case" => put(&root, &["SRC/x.txt"]),
                        "through .." => {
                            std::fs::create_dir_all(root.join("src")).unwrap();
                            put(&root, &["docs/y.txt"]);
                            std::fs::write(root.join("src/../docs/y.txt"), "again\n").unwrap();
                        }
                        "renamed into it" => {
                            std::fs::create_dir_all(root.join("src")).unwrap();
                            show(&root, &["mv", "a.txt", "src/a.txt"]).await;
                        }
                        "committed by the member" => {
                            // It has nothing left that is not committed, so it answers with a text.
                            crate::orchestrator::live::set_assistant_text(&tid, "看过并整理完了，结果都在我自己的提交里。");
                            put(&root, &["src/ok.txt", "docs/z.txt"]);
                            show(&root, &["add", "."]).await;
                            show(&root, &["commit", "-qm", "mine"]).await;
                            show(&root, &["rm", "-q", "docs/z.txt"]).await;
                            show(&root, &["commit", "-qm", "gone again"]).await;
                        }
                        "may not write" => put(&root, &["src/one.txt"]),
                        _ => put(&root, &["src/ok.txt", outside]),
                    }
                }
            })
            .await;
        // Not done again: that would cost the user a second time for the same.
        let thread = f.thread().await;
        assert_eq!(starts.len(), 1, "{scene}: {thread}");
        let line = thread["latestLine"].as_str().unwrap();
        assert_eq!(thread["status"], "FAILED", "{scene}: {line}");
        let why = if grants == &none {
            "的职位“员工”不允许改文件"
        } else {
            "的职位“员工”或个人限制只允许改 src/"
        };
        assert!(line.starts_with(position_limits::HELD) && line.contains(outside) && line.contains(why), "{scene}: {line}");
        assert!(line.contains("“Codex CLI”") && line.contains("项目没有因此改动") && !line.contains("ok.txt"), "{scene}: {line}");
        assert_eq!((&thread["receipt"]["status"], &thread["receipt"]["summary"]), (&json!("FAILED"), &thread["latestLine"]), "{scene}");
        assert_eq!(f.run.lock().await.attempts()[0]["receipt"], "FAILED", "{scene}");
        f.nothing_came_in(scene).await;
        // The work is not lost.
        let left = match scene {
            "renamed into it" => "src/a.txt",
            "committed by the member" => "src/ok.txt",
            _ => outside,
        };
        assert!(std::path::Path::new(thread["worktreePath"].as_str().unwrap()).join(left).is_file(), "{scene}: {left}");
        exit_confirm::clear_for_test(&f.state);
    }
}

// Within the position it is collected as before; and so is anything while nothing is enforced.
#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_within_the_position_is_collected() {
    let src = json!({"writeScope": ["src/"]});
    let cases: [(bool, Value, &[&str]); 4] = [
        (true, src.clone(), &["src/deep/ok.txt"]),
        (false, src, &["docs/x.txt", "src/ok.txt"]),
        (false, json!({"canWrite": false}), &["docs/x.txt"]),
        (true, json!({"canWrite": false}), &[]),
    ];
    for (enforced, grants, files) in cases {
        let mut f = Fix::new("limits-within").await;
        f.scope(None).await;
        organize(&f.state, enforced, &[("codex", grants)]).await;
        let tid = f.tid.clone();
        f.play(move |_, _, root| {
            if files.is_empty() {
                crate::orchestrator::live::set_assistant_text(&tid, "看过了，没有要改的。");
            }
            async move { put(&root, files) }
        })
        .await;
        let thread = f.thread().await;
        assert_eq!(thread["status"], "DONE", "{enforced} {files:?}: {thread}");
        let run = f.run.lock().await;
        let at = run.integration.as_ref().unwrap().source_ref().await;
        let names = show(&f.ws, &["diff", "--name-only", f.head.trim(), &at]).await;
        assert_eq!(names.lines().collect::<Vec<_>>(), files, "{enforced}");
        assert!(run.evidence.get(position_limits::KEY).is_none() && stored(&f.state, &f.run_id).await[position_limits::KEY].is_null());
        assert_eq!(thread["maxAttempts"], 2);
        drop(run);
        exit_confirm::clear_for_test(&f.state);
    }
}

// Outside of what the task itself names is found by the read-back and told as before, whatever the position says besides.
#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_outside_of_its_task_is_refused_in_the_same_words() {
    let mut told = Vec::new();
    for enforced in [false, true] {
        let mut f = Fix::new("limits-task").await;
        f.scope(Some(json!(["src/a"]))).await;
        organize(&f.state, enforced, &[("codex", json!({"writeScope": ["src/"]}))]).await;
        f.play(|_, _, root| async move { put(&root, &["src/b.txt"]) }).await;
        let thread = f.thread().await;
        told.push(thread["latestLine"].clone());
        f.nothing_came_in("the task").await;
        exit_confirm::clear_for_test(&f.state);
    }
    let text = json!(
        "交付核验未通过：强制回读：「src/b.txt」文件超出本次授权写入范围。请只写授权范围内的文件；范围外新生成的文件（包括工具自动生成的）请在结束前删掉，改动过的原有文件请恢复原样"
    );
    assert_eq!(told, [text.clone(), text]);
}

// The position is narrowed while the member works: what counts is what it says when the work is collected.
#[tokio::test(flavor = "multi_thread")]
async fn a_position_that_is_narrowed_during_the_work_counts() {
    let f = Fix::new("limits-midway").await;
    organize(&f.state, true, &[("codex", json!({}))]).await;
    f.play(|_, state, root| async move {
        put(&root, &["b.txt"]);
        organize(&state, true, &[("codex", json!({"writeScope": ["docs/"]}))]).await;
    })
    .await;
    let line = f.thread().await["latestLine"].as_str().unwrap().to_string();
    assert!(line.contains("b.txt") && line.contains("只允许改 docs/"), "{line}");
    f.nothing_came_in("narrowed").await;
    exit_confirm::clear_for_test(&f.state);
}

// Not to be read is not "no limit": nobody is started, nothing is collected, nothing is tried again.
#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_read_is_no_permission() {
    // Before the start.
    let f = Fix::new("limits-unread-start").await;
    organize(&f.state, true, &[("codex", json!({}))]).await;
    sql(&f.state, SPOIL).await;
    assert!(f.play(|_, _, root| async move { put(&root, &["b.txt"]) }).await.is_empty(), "somebody was started");
    let line = f.thread().await["latestLine"].as_str().unwrap().to_string();
    assert!(line.starts_with(position_limits::HELD) && line.contains("组织架构的数据读不出来"), "{line}");
    exit_confirm::clear_for_test(&f.state);
    // Before a good delivery is collected.
    let f = Fix::new("limits-unread-stage").await;
    organize(&f.state, true, &[("codex", json!({}))]).await;
    f.play(|_, state, root| async move {
        put(&root, &["b.txt"]);
        sql(&state, SPOIL).await;
    })
    .await;
    let line = f.thread().await["latestLine"].as_str().unwrap().to_string();
    assert!(line.contains("组织架构的数据读不出来") && line.contains("没有收下"), "{line}");
    f.nothing_came_in("unreadable").await;
    exit_confirm::clear_for_test(&f.state);
    // Before another try.
    let f = Fix::new("limits-unread-again").await;
    organize(&f.state, true, &[("codex", json!({}))]).await;
    let starts = f.play(|_, state, _| async move { sql(&state, SPOIL).await }).await;
    assert_eq!(starts.len(), 1);
    let thread = f.thread().await;
    let told = thread["receipt"]["summary"].as_str().unwrap();
    assert!(thread["status"] == "FAILED" && told.contains("组织架构的数据读不出来") && told.contains("没有再重试"), "{thread}");
    // It ends with this attempt: no other one was begun and then refused.
    assert_eq!((&thread["latestLine"], &thread["attempt"]), (&thread["receipt"]["summary"], &json!(1)), "{thread}");
    exit_confirm::clear_for_test(&f.state);
    // Damaged rows are nobody's business while nothing is enforced.
    let f = Fix::new("limits-unread-off").await;
    organize(&f.state, false, &[("codex", json!({}))]).await;
    sql(&f.state, SPOIL).await;
    f.play(|_, _, root| async move { put(&root, &["b.txt"]) }).await;
    assert_eq!(f.thread().await["status"], "DONE");
    exit_confirm::clear_for_test(&f.state);
}

// P13: the limit of the position is on the thread, in the log and in the receipt, and the reason with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_is_tried_as_often_as_the_position_says() {
    for (enforced, own, tries) in [(true, 1, 1), (true, 5, 2), (false, 1, 2)] {
        let f = Fix::new("limits-tries").await;
        organize(&f.state, enforced, &[("codex", json!({"maxAttempts": own}))]).await;
        // Nothing is delivered, which the check sends back.
        let starts = f.play(|_, _, _| async {}).await;
        let thread = f.thread().await;
        assert_eq!((starts.len(), &thread["attempt"], &thread["maxAttempts"]), (tries, &json!(tries), &json!(tries)), "{thread}");
        assert_eq!(thread["status"], "FAILED");
        let told = thread["receipt"]["summary"].as_str().unwrap();
        let log = thread["logSnapshot"].as_str().unwrap();
        assert!(log.contains(&format!("尝试轮次: {tries}/{tries}")), "{log}");
        let kept = stored(&f.state, &f.run_id).await;
        if enforced && own == 1 {
            assert!(told.starts_with("“Codex CLI”的职位“员工”规定每个任务最多做 1 次，这个任务已经做了 1 次。"), "{told}");
            assert!(told.contains("没有再重试。交付核验未通过："), "{told}");
            assert_eq!(kept[position_limits::KEY], json!({"task1": 2}), "the task's own limit is kept");
        } else {
            assert!(told.starts_with("交付核验未通过："), "{told}");
            assert_eq!(kept[position_limits::KEY], Value::Null, "nothing is written");
        }
        exit_confirm::clear_for_test(&f.state);
    }
}

// Tightened below what was done already there is no further try, and no "2/1" anywhere. Loosened, the smaller limit
// does not stay; switched off, the task has its own again.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_is_worked_out_anew_each_time() {
    // The change comes in attempt 2: from, to, enforced after it, attempts in all.
    let cases = [(None, Some(1), true, 2), (Some(2), Some(4), true, 4), (Some(3), None, true, 5), (Some(2), Some(2), false, 5)];
    for (from, to, on, all) in cases {
        let f = Fix::new("limits-anew").await;
        sql(&f.state, "UPDATE thread_nodes SET max_attempts = 5;").await;
        organize(&f.state, true, &[("codex", json!({"maxAttempts": from}))]).await;
        let starts = f
            .play(move |n, state, _| async move {
                if n == 2 {
                    organize(&state, on, &[("codex", json!({"maxAttempts": to}))]).await;
                }
            })
            .await;
        let thread = f.thread().await;
        assert_eq!((starts.len(), &thread["attempt"], &thread["maxAttempts"]), (all, &json!(all), &json!(all)), "{from:?} {to:?} {thread}");
        let told = thread["receipt"]["summary"].as_str().unwrap();
        assert_eq!(told.contains("规定每个任务最多做"), all != 5, "{told}");
        if to == Some(1) {
            assert!(told.contains("规定每个任务最多做 1 次，这个任务已经做了 2 次"), "{told}");
        }
        exit_confirm::clear_for_test(&f.state);
    }
}

// Another member has a limit of its own, worked out from the task's and not from that of the one before.
#[tokio::test(flavor = "multi_thread")]
async fn another_member_does_not_inherit_the_limit() {
    let mut f = Fix::new("limits-other").await;
    sql(&f.state, "UPDATE thread_nodes SET max_attempts = 5;").await;
    organize(&f.state, true, &[("codex", json!({"maxAttempts": 2})), ("opencode", json!({"maxAttempts": 4}))]).await;
    let mut seen = Vec::new();
    for member in ["codex", "opencode", "gemini", "codex"] {
        f.job.agent["id"] = json!(member);
        let thread = f.thread().await;
        let kept = position_limits::begin(&f.state, &f.run, &f.job, &thread).await.unwrap();
        let there = f.thread().await["maxAttempts"].clone();
        assert_eq!(kept.thread["maxAttempts"], there);
        seen.push(there);
    }
    assert_eq!(seen, [json!(2), json!(4), json!(5), json!(2)]);
    // The record is damaged: one more try is not taken for granted.
    let id = &f.run_id;
    sql(
        &f.state,
        format!("UPDATE app_settings SET value_json = json_set(value_json, '$.attemptLimits', 'x') WHERE key = 'orchestration_run:{id}';"),
    )
    .await;
    let thread = f.thread().await;
    let refused = position_limits::begin(&f.state, &f.run, &f.job, &thread).await.err().unwrap();
    assert!(refused.contains("这一轮记下的尝试次数读不出来"), "{refused}");
    exit_confirm::clear_for_test(&f.state);
}
