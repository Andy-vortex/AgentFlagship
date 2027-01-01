//! Whoever starts a task was on the list the user said yes to, with the model on that list, whatever
//! changes in between: real approvals, dispatches, reworks, restarts and recoveries with stand-in tools,
//! judged by the command line each tool was really started with and by the request each service really got.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rusqlite::params;
use serde_json::{Value, json};

use super::complexity::Level;
use super::managed::Registry;
use super::recovery_matrix_tests::{Fixture, Point, find_on_path, git, write_stub};
use super::{approve, control, lineup, mention, recovery, recovery_ops, routing, runs, shown, store};
use crate::net::stub::{self, Reply, Stub};
use crate::repo;
use crate::server::Shared;

const MEMBERS: [&str; 5] = ["claude", "codex", "opencode", "codebuddy", "gemini"];
/// Free, cheap, standard and flagship ones.
const MODELS: [&str; 7] = ["x:free", "gpt-5-mini", "x-flash", "plain-one", "gpt-5-pro", "claude-opus-4", "o3"];
/// Members that are services, each with a provider of its own, and what that one offers.
const SERVICES: [&str; 2] = ["api_one", "api_two"];
const OFFERED: [&str; 6] = ["y:free", "gpt-4o-mini", "o3", "gpt-5", "claude-haiku", "claude-opus-4"];
/// One step of anything here: a member's work and the review after it take a second or two.
const LIMIT: Duration = Duration::from_secs(90);

/// Always the same for the same seed (SplitMix64).
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

/// How a tool is told its model, by its own manual and not by the kernel's code.
fn model_told(args: &[Value]) -> Option<String> {
    let at = args.iter().position(|a| a == "-m" || a == "--model")?;
    args[at + 1].as_str().map(str::to_string)
}

struct World {
    f: Fixture,
    state: Shared,
    away: Vec<&'static str>,
    /// What the user said yes to last, by task.
    agreed: HashMap<String, Vec<Value>>,
    judged: usize,
    seen: HashMap<&'static str, usize>,
    /// The service behind both providers, and how many of its requests were judged.
    service: Stub,
    asked: usize,
    /// The models the services offer.
    offered: Vec<&'static str>,
    /// Whether the tasks of this round only talk, so that a service can do them.
    talk: bool,
    /// Nothing changes and nobody else is at work, so it has to be the first place of the list.
    first: bool,
    /// Until all of these came up nothing changes by itself: a round made for them comes to them for certain.
    until: &'static [&'static str],
    /// Whether the user names a member on the card, where that is not left to the dice.
    names: Option<bool>,
    /// The model the user sets between the next card, or the next offer, and the click.
    between: Option<(&'static str, &'static str)>,
}

impl World {
    async fn new() -> World {
        let mut f = Fixture::setup(Point::ApprovedNotDispatched, true).await;
        let node = find_on_path("node");
        let stub = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/kernel-conformance/stubs/scripted-cli.mjs");
        let stub = super::git_run::realpath(&stub).unwrap();
        for member in MEMBERS {
            write_stub(&f.root.join("bin"), member, &node, &stub, &f.root.join("stub-calls.log"), &f.root.join("script.json"));
        }
        std::fs::write(f.workspace.join("check.cjs"), "").unwrap();
        git(&f.workspace, &["commit", "-qam", "nothing to check"]);
        let state = f.restart().await;
        // The run the fixture comes with is of no use here.
        state
            .db
            .call(|conn| {
                conn.execute("DELETE FROM app_settings WHERE key LIKE 'orchestration_run:%'", [])?;
                Ok(conn.execute("DELETE FROM messages", [])?)
            })
            .await
            .unwrap();
        let answer = r#"{"choices":[{"message":{"content":"看过了，结论如下：没有要改的。"},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#;
        let service = stub::start(vec![Reply { delay_ms: 40, ..Reply::json(200, answer) }]).await;
        let world = World {
            f,
            state,
            away: vec![],
            agreed: HashMap::new(),
            judged: 0,
            seen: HashMap::new(),
            service,
            asked: 0,
            offered: OFFERED.to_vec(),
            talk: false,
            first: false,
            until: &[],
            names: None,
            between: None,
        };
        world.show_up();
        for member in SERVICES {
            world.service_model(member, "gpt-4o-mini").await;
        }
        world
    }

    /// The model a user sets for the member that is a service.
    async fn service_model(&self, member: &'static str, model: &'static str) {
        let (secrets, base) = (self.state.secrets.clone(), format!("{}/{member}/v1", self.service.base));
        let offered: Vec<String> = self.offered.iter().map(|m| m.to_string()).collect();
        let set = move |conn: &mut rusqlite::Connection| {
            let provider = repo::ProviderInput {
                id: Some(format!("p_{member}")),
                name: member.into(),
                kind: "openai-compatible".into(),
                base_url: base,
                api_key: "sk-not-a-real-key".into(),
                models: Some(offered.clone()),
                selected_model: offered.first().cloned(),
                is_verified: Some(true),
            };
            repo::upsert_provider(conn, &secrets, provider)?;
            let member = repo::CustomAgentInput {
                id: Some(member.into()),
                name: member.into(),
                display_name: member.to_uppercase(),
                provider_id: format!("p_{member}"),
                model_id: model.into(),
                system_prompt: None,
                role_tag: None,
            };
            repo::upsert_custom_agent(conn, member)
        };
        self.state.db.call(set).await.unwrap();
    }

    fn note(&mut self, what: &'static str) {
        *self.seen.entry(what).or_default() += 1;
    }

    fn show_up(&self) {
        let ext = if cfg!(windows) { ".cmd" } else { "" };
        let one = |id: &&str| {
            json!({"id": id, "name": id, "displayName": id.to_uppercase(), "packageName": id, "installed": !self.away.contains(id),
                "executablePath": self.f.root.join("bin").join(format!("{id}{ext}")).to_string_lossy()})
        };
        *self.state.cli_store.write().unwrap() = MEMBERS.iter().map(one).collect();
    }

    async fn restart(&mut self) {
        self.state = self.f.restart().await;
        self.show_up();
    }

    async fn model(&self, member: &'static str, model: Option<&'static str>) {
        self.state.db.call(move |conn| repo::set_cli_model_override(conn, member, model)).await.unwrap();
    }

    async fn policy(&self, patch: Value) {
        self.state.db.call(move |conn| store::save_policy(conn, &patch)).await.unwrap();
    }

    /// Something the user or the world changes: a model, a member who comes or goes, usage.
    async fn change(&mut self, dice: &mut Dice) {
        if self.until.iter().any(|what| !self.seen.contains_key(what)) {
            return;
        }
        let member = dice.one(&MEMBERS);
        match dice.below(6) {
            5 => {
                let (member, model) = (dice.one(&SERVICES), dice.one(&OFFERED));
                self.service_model(member, model).await;
            }
            0..=2 => {
                let model = dice.one(&MODELS);
                self.model(member, Some(model)).await;
            }
            3 => {
                if !self.away.contains(&member) {
                    self.away.push(member);
                } else {
                    self.away.retain(|m| *m != member);
                }
                self.show_up();
            }
            _ => {
                self.state.quotas.record_prompt(member, &"用".repeat(5000), None);
            }
        }
    }

    fn script(&self, round: usize, exit: i64, verdict: &str) {
        let rule = |t: &str| {
            let mut rule = json!({"match": format!("[执行单] {t}{round} "), "exit": exit, "lines": ["已写入，完成。"], "lineDelayMs": 1});
            if !self.talk {
                rule["write"] = json!({format!("{t}{round}.txt"): format!("{t}{round}\n")});
            }
            rule
        };
        let script = json!({"review": {"verdict": verdict}, "workers": [rule("a"), rule("b")]});
        std::fs::write(self.f.root.join("script.json"), script.to_string()).unwrap();
    }

    async fn card(&self, round: usize) -> Vec<Value> {
        self.card_at(round, None).await
    }

    /// The card of a plan made with the thinking level `level`; with none each task has its own.
    async fn card_at(&self, round: usize, level: Option<Level>) -> Vec<Value> {
        let task = |id: &str, deps: &[String]| {
            let id = format!("{id}{round}");
            if self.talk {
                return json!({"id": id, "title": id, "agentId": "codex", "agentName": "codex", "executionSpec": "说说看", "targetFiles": [],
                    "writeScope": [], "role": "design", "acceptanceCriteria": ["有结论"], "dependsOn": deps});
            }
            json!({"id": id, "title": id, "agentId": "codex", "agentName": "codex", "executionSpec": "写文件", "targetFiles": [format!("{id}.txt")],
                "writeScope": [format!("{id}.txt")], "role": "implement", "acceptanceCriteria": ["有文件"], "dependsOn": deps})
        };
        let tasks = vec![task("a", &[]), task("b", &[format!("a{round}")])];
        let payload = json!({"planId": format!("p{round}"), "status": "PENDING", "revisionCount": 0, "originMessageId": format!("u{round}"),
            "originalGoal": "写文件", "attachmentIds": [], "disablePrerequisites": true, "planMarkdown": "方案", "proposedTasks": tasks, "graphVersion": 1,
            "thinkingLevel": level.unwrap_or(Level::Medium).as_str(), "thinkingMode": level.map_or("auto", Level::as_str)});
        let sid = self.f.session_id.clone();
        self.state
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, timestamp)
                     VALUES (?1, ?2, 'user', '用户', 'USER_TEXT', '写文件', '[]', ?3)",
                    params![format!("u{round}"), sid, round as i64 * 10],
                )?;
                Ok(conn.execute(
                    "INSERT INTO messages (id, session_id, sender_id, sender_name, type, content, attachments_json, plan_payload_json, timestamp)
                     VALUES (?1, ?2, 'claude', '主控', 'PLAN_APPROVAL_CARD', '方案', '[]', ?3, ?4)",
                    params![format!("m{round}"), sid, payload.to_string(), round as i64 * 10 + 1],
                )?)
            })
            .await
            .unwrap();
        tasks
    }

    async fn run(&self, round: usize) -> Value {
        let id = format!("run_p{round}");
        self.state.db.call(move |conn| runs::get_run(conn, &id)).await.unwrap().unwrap_or(Value::Null)
    }

    /// Every worker started so far had a yes for exactly this member and this model.
    fn judge(&mut self) -> usize {
        let starts: Vec<Value> = self.f.stub_calls().into_iter().filter(|c| c["event"] == "argv" && c["role"] == "worker").collect();
        for start in &starts[self.judged..] {
            let args = start["args"].as_array().unwrap();
            let (member, model) = (start["member"].as_str().unwrap(), model_told(args));
            let all = args.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
            let task = all.split("[执行单] ").nth(1).unwrap_or_else(|| panic!("{all}")).split(' ').next().unwrap();
            let list = &self.agreed[task];
            let place = list.iter().find(|e| {
                e["agentId"] == member && if e["ownDefault"] == true { model.is_none() } else { e["modelId"].as_str() == model.as_deref() }
            });
            let Some(place) = place else { panic!("{task} was started with {member} {model:?}; agreed to: {}", lineup::labels(list)) };
            if let Some(model) = &model {
                assert_eq!(place["tier"], routing::classify(model).0, "{model} was shown as something else");
            }
        }
        let new = starts.len() - self.judged;
        self.judged = starts.len();
        new + self.judge_service()
    }

    /// The same for every request a service got so far: its own provider, and the model on the list.
    fn judge_service(&mut self) -> usize {
        let requests = self.service.requests.lock().unwrap().clone();
        for request in &requests[self.asked..] {
            let member = request.strip_prefix("POST /").unwrap().split('/').next().unwrap();
            let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            let said = body["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join(" ");
            let task = said.split("[执行单] ").nth(1).unwrap_or_else(|| panic!("{said}")).split(' ').next().unwrap();
            let list = &self.agreed[task];
            let place = list.iter().find(|e| e["agentId"] == member && e["modelId"] == body["model"]);
            let Some(place) = place else {
                panic!("{task}: {member} was asked for {}; agreed to: {}", body["model"], lineup::labels(list))
            };
            assert_eq!(place["tier"], routing::classify(body["model"].as_str().unwrap()).0, "{place}");
            if self.first {
                assert_eq!(place, &list[0], "{task}: the first of the list was free");
                *self.seen.entry("kept at a high level").or_default() += 1;
            }
            *self.seen.entry(if place["insteadOf"].is_null() { "service" } else { "thinking level" }).or_default() += 1;
        }
        let new = requests.len() - self.asked;
        self.asked = requests.len();
        new
    }

    /// The model of the last request a service got.
    fn last_asked(&self) -> Value {
        let requests = self.service.requests.lock().unwrap();
        let body = requests.last().unwrap().split_once("\r\n\r\n").unwrap().1.to_string();
        serde_json::from_str::<Value>(&body).unwrap()["model"].clone()
    }

    /// Waits until somebody was started, and judges it.
    async fn started(&mut self) {
        let began = Instant::now();
        while self.judge() == 0 {
            assert!(began.elapsed() < LIMIT, "nobody is started: {:?}", self.f.stub_calls().len());
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Stops the session and waits until none of its runs is at work any more, and until their candidates are put away: a
    /// run is given back before that, and keeps its lock until it is done. So no command of Git is left for what comes next.
    async fn over(&self) {
        self.stop().await;
        let began = Instant::now();
        while self.registry().all().iter().any(|(_, c)| !c.feedback.load(Ordering::SeqCst)) {
            assert!(began.elapsed() < LIMIT, "a stopped run does not end");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        self.settled().await;
    }

    /// Names `member` in a message; what the run was started with is what it may do.
    async fn mention(&mut self, member: &str, level: Level) {
        let sid = self.f.session_id.clone();
        let session = self.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
        let directive = super::intent::Directive {
            target_agent_id: Some(member.into()),
            clean_content: "说说看".into(),
            explicit_skill_name: None,
            thinking_mode: level.as_str().into(),
            disable_prerequisites: true,
            plan_only: false,
            confirm_plan: false,
        };
        let known: Vec<String> = self.registry().runs_of_session(&self.f.session_id).iter().map(|(_, c)| c.run_id.clone()).collect();
        let level = super::complexity::Assessment { mode: level.as_str().into(), level, score: 0, reasons: vec![] };
        mention::dispatch(&self.state, &session, &directive, &level, vec![], "m").await.map_err(|_| "refused").unwrap();
        for (run, ctl) in self.registry().all() {
            if !known.contains(&ctl.run_id) {
                let list = run.lock().await.evidence["routes"]["direct"].as_array().cloned().unwrap_or_default();
                self.agreed.insert("direct".into(), list);
            }
        }
    }

    /// Shows the card, lets `between` change things, presses the button; again while the kernel refuses.
    /// `false`: the card says that nobody can do one of the tasks, and there is nothing to say yes to.
    async fn approve(&mut self, round: usize, dice: &mut Dice, mut between: usize) -> bool {
        let mut request = json!({"planId": format!("p{round}"), "messageId": format!("m{round}"), "revisionCount": 0});
        let named = dice.below(3) == 0;
        if self.names.unwrap_or(named) {
            let mut edited = self.tasks(round).await;
            let whom: &[&str] = if self.talk { &["opencode", "api_one", "api_two"] } else { &["opencode", "codebuddy", "gemini"] };
            edited[0]["agentId"] = json!(dice.one(whom));
            request["editedTasks"] = json!(edited);
            self.note("named");
        }
        let plan = format!("p{round}");
        loop {
            let (sid, mid) = (self.f.session_id.clone(), format!("m{round}"));
            let card = shown::plan_card(&self.state, &sid, &plan, Some(&mid), &request).await.unwrap();
            for _ in 0..between {
                self.change(dice).await;
            }
            between = 0;
            if let Some((member, model)) = self.between.take() {
                self.model(member, Some(model)).await;
            }
            request["shown"] = card["digest"].clone();
            let now = shown::plan_card(&self.state, &sid, &plan, Some(&mid), &request).await.unwrap();
            for (task, list) in card["routes"].as_object().unwrap() {
                self.agreed.insert(task.clone(), list.as_array().unwrap().clone());
            }
            let nobody = card["routes"].as_object().unwrap().values().any(|list| list.as_array().unwrap().is_empty());
            match approve::approve(&self.state, &sid, &request).await {
                Ok(()) => {
                    assert!(!nobody, "a yes to nobody was taken: {}", card["routes"]);
                    assert_eq!(now["routes"], card["routes"], "approved although the card would say something else");
                    let run = self.run(round).await;
                    assert_eq!(run["routes"], card["routes"], "the run keeps something else than was shown");
                    let mid = format!("m{round}");
                    let plan = self.state.db.call(move |conn| repo::get_message(conn, &mid)).await.unwrap().unwrap()["planPayload"].clone();
                    let asked = if plan["thinkingMode"] == "auto" { Value::Null } else { plan["thinkingLevel"].clone() };
                    assert_eq!(run["thinking"], asked, "the thinking level the lists were made with");
                    return true;
                }
                Err(refused) if refused.code.is_none() => {
                    assert!(nobody && refused.message.contains("现在没有能做"), "{}", refused.message);
                    assert_eq!(now["routes"], card["routes"]);
                    assert!(self.run(round).await.is_null());
                    self.note("nobody");
                    return false;
                }
                Err(refused) => {
                    assert_eq!(refused.code, Some(shown::CHANGED), "{}", refused.message);
                    assert_ne!(now["routes"], card["routes"], "refused although nothing changed: {}", refused.message);
                    assert!(refused.message.contains("谁来做、用什么模型和后备"), "{}", refused.message);
                    assert!(self.run(round).await.is_null());
                    self.note("refused");
                }
            }
        }
    }

    async fn tasks(&self, round: usize) -> Vec<Value> {
        let id = format!("m{round}");
        let card = self.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap();
        card["planPayload"]["proposedTasks"].as_array().unwrap().clone()
    }

    async fn preview(&self, run: &Value) -> Value {
        let roster = recovery::agents(&self.state, "claude").await;
        recovery::inspect(&self.state, run, &roster, run["phase"] == "RUNNING").await.map_err(|e| e.message).unwrap().preview
    }

    /// Whether the run waits for the user: nobody works, and a task without a start says why.
    async fn waits(&self, run: &Value) -> bool {
        if run["phase"] != "RUNNING" {
            return false;
        }
        let mut waiting = false;
        for id in run["taskThreads"].as_object().into_iter().flatten().filter_map(|(_, id)| id.as_str().map(str::to_string)) {
            let thread = self.state.db.call(move |conn| runs::get_thread(conn, &id)).await.unwrap().unwrap();
            match thread["status"].as_str().unwrap() {
                "DONE" | "FAILED" => {}
                "PENDING" => {
                    let line = thread["latestLine"].as_str().unwrap();
                    waiting |= line.starts_with("没有开始，等你确认") || line.starts_with("等待指定成员");
                }
                _ => return false,
            }
        }
        waiting
    }

    /// A click on the recovery card; `false` when it is refused because the card is an old one.
    async fn click(&mut self, run: &Value, preview: &Value, dice: &mut Dice) -> Option<bool> {
        let actions: Vec<&str> = preview["actions"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let mut request = json!({"revision": preview["revision"], "expectedSha": preview["expectedSha"], "idempotencyKey": format!("k{}", dice.below(usize::MAX))});
        let mut agreed: Vec<(String, Vec<Value>)> = Vec::new();
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        if actions.contains(&"reassign") {
            let suggestion = &preview["suggestion"];
            let offers = list(&suggestion["alternatives"]);
            let offer = &offers[dice.below(offers.len())];
            request["action"] = json!("reassign");
            request["taskId"] = suggestion["taskId"].clone();
            request["agentId"] = offer["id"].clone();
            request["shown"] = offer["shown"].clone();
            agreed.push((suggestion["taskId"].as_str().unwrap().into(), list(&offer["routes"])));
            self.note("reassign");
        } else if actions.contains(&"resume") {
            request["action"] = json!("resume");
            request["shown"] = preview["shown"].clone();
            agreed.extend(list(&preview["tasks"]).iter().map(|t| (t["id"].as_str().unwrap().into(), list(&t["routes"]))));
            self.note("resume");
        } else {
            return None;
        }
        if let Some((member, model)) = self.between.take() {
            self.model(member, Some(model)).await;
        }
        if dice.below(3) == 0 {
            self.change(dice).await;
        }
        let sid = self.f.session_id.clone();
        match recovery_ops::confirm(&self.state, &sid, run["runId"].as_str().unwrap(), &request).await {
            Ok(_) => {
                self.agreed.extend(agreed);
                Some(true)
            }
            Err(refused) => {
                self.note(if refused.code == Some(shown::CHANGED) { "refused again" } else { "gone" });
                Some(false)
            }
        }
    }

    /// A member named in a message, until it is done; what comes in between is left to the dice.
    async fn named_in_message(&mut self, round: usize, member: &str, level: Level, dice: &mut Dice) {
        self.mention(member, level).await;
        for _ in 0..if self.first { 0 } else { dice.below(2) } {
            self.change(dice).await;
        }
        let began = Instant::now();
        while self.registry().all().iter().any(|(_, c)| !c.feedback.load(Ordering::SeqCst)) {
            assert!(began.elapsed() < LIMIT, "round {round}: the named member does not end");
            self.judge();
            let sid = self.f.session_id.clone();
            let threads = self.state.db.call(move |conn| repo::list_threads(conn, &sid)).await.unwrap();
            if threads.iter().any(|t| t["status"] == "PENDING" && t["latestLine"].as_str().unwrap().starts_with("等待指定成员")) {
                self.over().await;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        self.judge();
        self.note("mention");
    }

    /// Round `round`, made so that it comes to each of `kinds` for certain, however fast the machine is: the test
    /// holds the members until everything is in place, and only then lets go. After that the dice go on with it.
    async fn round_for(&mut self, kinds: &'static [&'static str], round: usize, dice: &mut Dice) {
        self.over().await;
        let began = Instant::now();
        while MEMBERS.iter().chain(&SERVICES).any(|m| self.registry().busy(m)) {
            assert!(began.elapsed() < LIMIT, "somebody is still at work after a stop");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        self.judge();
        self.seen.clear();
        (self.until, self.names, self.talk) =
            (kinds, Some(kinds.contains(&"named")), kinds.contains(&"mention") || kinds.contains(&"service"));
        // Codex alone can do the tasks, or everybody is there.
        let alone = kinds.contains(&"waits") || kinds.contains(&"resume");
        self.away = if alone { MEMBERS.into_iter().filter(|m| *m != "codex").collect() } else { vec![] };
        self.show_up();
        self.model("codex", Some("gpt-5-mini")).await;
        for member in SERVICES {
            self.service_model(member, "gpt-4o-mini").await;
        }
        let by_cost = !kinds.contains(&"thinking level");
        self.policy(
            json!({"workerCliOnly": !self.talk, "enabled": by_cost, "preferFreeForWorkers": false, "fallbackToCheapForWorkers": true,
            "manualFallback": null, "maxTokensPerModel": 0}),
        )
        .await;
        if self.talk {
            self.first = kinds.contains(&"kept at a high level");
            self.named_in_message(round, "api_one", Level::High, dice).await;
            self.first = false;
            return;
        }
        self.card(round).await;
        self.script(round, 0, "PASS");
        if kinds.contains(&"refused") {
            // The model of somebody on the list, between the card and the click.
            self.between = Some(("codex", "gpt-5-pro"));
        }
        let busy = self.registry().try_acquire("/elsewhere", "codex", 9, None).unwrap();
        assert!(self.approve(round, dice, 0).await);
        self.settled().await;
        if kinds.contains(&"waits") {
            // The model they agreed to is gone, and there is another one; a third one by the time of the click.
            self.model("codex", Some("gpt-5-pro")).await;
            self.between = Some(("codex", "o3"));
        }
        if kinds.contains(&"restart") {
            // Nobody was started yet: with its card this run would not be gone on with, but the card would wait again.
            self.without_card(round).await;
            self.restart().await;
        }
        drop(busy);
        super::dispatch::schedule(&self.state);
        self.follow(round, dice, kinds.contains(&"restart")).await;
    }

    async fn stop(&self) {
        control::stop_session(&self.state, &self.f.session_id).await.unwrap();
    }

    /// Goes on until the run is over, changing things as it goes and answering what it asks.
    async fn follow(&mut self, round: usize, dice: &mut Dice, restart: bool) {
        let mut restart = restart;
        let mut answers = 0;
        let mut began = Instant::now();
        loop {
            let run = self.run(round).await;
            // First who was started, then what they were allowed: a start is judged by the yes before it.
            if self.judge() > 0 {
                began = Instant::now();
                if restart {
                    restart = false;
                    self.restart().await;
                    self.judge();
                    self.note("restart");
                } else if dice.below(2) == 0 {
                    self.change(dice).await;
                }
                continue;
            }
            let registered = self.registry().run(&format!("run_p{round}")).is_some_and(|(_, c)| !c.feedback.load(Ordering::SeqCst));
            let asks = self.waits(&run).await || (!registered && run["phase"] == "INTERRUPTED");
            if asks {
                let preview = self.preview(&run).await;
                answers += 1;
                if run["phase"] == "RUNNING" {
                    self.note("waits");
                }
                let clicked = if answers > 6 { None } else { self.click(&run, &preview, dice).await };
                began = Instant::now();
                match clicked {
                    Some(_) => continue,
                    None => {
                        self.stop().await;
                        self.judge();
                        return;
                    }
                }
            }
            if !registered && run["phase"] != "RUNNING" && run["phase"] != "PREPARING" {
                self.judge();
                return;
            }
            assert!(began.elapsed() < LIMIT, "round {round} hangs: {run}\n{:?}", self.seen);
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Whoever looked at the settings before now is done with it; whoever looks from now on sees them as they are.
    async fn settled(&self) {
        for (run, _) in self.registry().all() {
            drop(run.lock().await);
        }
    }

    fn registry(&self) -> Arc<Registry> {
        self.state.orchestrator.registry()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_changes_only_whom_the_user_agreed_to_is_started() {
    let seed = std::env::var("AF_LINEUP_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1225);
    // Without a number: until everything came up, eight rounds at least.
    let asked: Option<usize> = std::env::var("AF_LINEUP_ROUNDS").ok().and_then(|s| s.parse().ok());
    let kinds =
        ["refused", "waits", "reassign", "resume", "restart", "named", "service", "thinking level", "kept at a high level", "mention"];
    let mut dice = Dice(seed);
    let began = Instant::now();
    let mut w = World::new().await;
    for round in 1..=asked.unwrap_or(24) {
        if asked.is_none() && round > 8 && kinds.iter().all(|k| w.seen.contains_key(k)) {
            break;
        }
        println!("round {round} after {:?}: {} starts judged, {:?}", began.elapsed(), w.judged + w.asked, w.seen);
        w.away.clear();
        // Every other time only two or three are there, so that a list can come to its end.
        while round % 2 == 0 && w.away.len() < 2 + round / 2 % 2 {
            let member = dice.one(&MEMBERS);
            if !w.away.contains(&member) {
                w.away.push(member);
            }
        }
        w.show_up();
        for member in MEMBERS {
            let model = if dice.below(4) == 0 { None } else { Some(dice.one(&MODELS)) };
            w.model(member, model).await;
        }
        let used = w.state.quotas.quota("codex").and_then(|q| q["usedTokens"].as_i64()).unwrap_or(0);
        let fallback =
            if dice.below(2) == 0 { Value::Null } else { json!({"targetKind": "cli", "agentId": "gemini", "modelId": "gemini-2.5-pro"}) };
        // Every third time the tasks only talk, and mostly services may do them.
        w.talk = round % 3 == 0;
        // The first of these is certain to come to a model the thinking level put in.
        let deep = round == 3;
        // Here routing by cost chose the light model itself, so the level must not put another one in after the list.
        let kept = round == 6;
        let set = deep || kept;
        for member in SERVICES {
            let model = if set { "gpt-4o-mini" } else { dice.one(&OFFERED) };
            w.service_model(member, model).await;
        }
        w.policy(json!({"workerCliOnly": dice.below(4) == 0 && !set, "enabled": (dice.below(4) != 0 || kept) && !deep,
            "preferFreeForWorkers": dice.below(2) == 0 && !kept, "fallbackToCheapForWorkers": dice.below(4) != 0 || kept,
            "manualFallback": fallback, "maxTokensPerModel": if dice.below(2) == 0 { 0 } else { used + 4000 }}))
            .await;
        let level =
            [None, Some(Level::High), Some(Level::High), Some(Level::Low), Some(Level::Medium)][if set { 1 } else { dice.below(5) }];
        if w.talk {
            // A member named in a message, before the card.
            let member = if set { "api_one" } else { dice.one(&["api_one", "api_two", "codex"]) };
            w.first = kept;
            w.named_in_message(round, member, level.unwrap_or(Level::High), &mut dice).await;
            w.first = false;
        }
        w.card_at(round, level).await;
        // A crash, a rework and a restart come up in turn; everything else is left to the dice.
        w.script(round, i64::from(round % 6 == 0), if round % 3 == 1 { "NEEDS_REWORK" } else { "PASS" });
        let between = dice.below(3);
        if !w.approve(round, &mut dice, between).await {
            continue;
        }
        w.follow(round, &mut dice, round % 5 == 2).await;
    }
    println!("the dice alone: {} starts judged, {:?}", w.judged + w.asked, w.seen);
    if asked.is_none() {
        assert!(w.judged >= 8, "{} starts", w.judged);
        // What the dice come to depends on how fast the machine is. So it does not count below: each kind has a round
        // made for it, in which the same is judged, and counts only where it came up in that one.
        let made: [&[&str]; 5] = [
            &["named", "refused"],
            &["waits", "reassign"],
            &["resume", "restart"],
            &["mention", "thinking level"],
            &["kept at a high level", "service"],
        ];
        let mut came = HashMap::new();
        for (n, kinds) in made.into_iter().enumerate() {
            w.round_for(kinds, 101 + n, &mut dice).await;
            println!("made for {kinds:?}: {} starts judged, {:?}", w.judged + w.asked, w.seen);
            came.extend(w.seen.drain().filter(|(kind, _)| kinds.contains(kind)));
        }
        w.seen = came;
        println!("{} starts judged, {:?}", w.judged + w.asked, w.seen);
        for what in kinds {
            assert!(w.seen.contains_key(what), "no round came to “{what}”: {:?}", w.seen);
        }
    }
    w.f.shutdown_current().await;
}

/// One round of its own, with what comes in between written out.
async fn one(models: &[(&'static str, Option<&'static str>)], policy: Value) -> World {
    let w = World::new().await;
    for (member, model) in models {
        w.model(member, *model).await;
    }
    w.policy(policy).await;
    w
}

const DEAR: [&str; 3] = ["claude", "codebuddy", "gemini"];

// The two the acceptance found (B1, B2): the cheap model became a dear one, the member named went away.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_to_a_cheap_model_starts_neither_a_dear_one_nor_somebody_else() {
    let mut w = one(&[("codex", Some("gpt-5-mini")), ("opencode", Some("plain-one"))], json!({"enabled": true})).await;
    w.away = DEAR.to_vec();
    w.show_up();
    w.card(1).await;
    w.script(1, 0, "PASS");
    let sid = w.f.session_id.clone();
    let press = async |w: &World, digest: &Value| {
        let request = json!({"planId": "p1", "messageId": "m1", "revisionCount": 0, "shown": digest});
        approve::approve(&w.state, &sid, &request).await
    };
    let card = async |w: &World| shown::plan_card(&w.state, &sid, "p1", Some("m1"), &json!({})).await.unwrap();
    let was = card(&w).await;
    assert_eq!(
        was["routes"]["a1"][0],
        json!({"agentId": "codex", "agentName": "CODEX", "targetKind": "cli", "modelId": "gpt-5-mini", "tier": "cheap"})
    );
    assert_eq!(was["routes"]["a1"][1]["agentId"], "opencode", "who takes over is told: {was}");
    w.model("codex", Some("gpt-5-pro")).await;
    let refused = press(&w, &was["digest"]).await.unwrap_err();
    assert_eq!(refused.code, Some(shown::CHANGED), "{}", refused.message);
    w.model("codex", Some("gpt-5-mini")).await;
    w.away.push("codex");
    w.show_up();
    assert_eq!(press(&w, &was["digest"]).await.unwrap_err().code, Some(shown::CHANGED));
    assert!(w.run(1).await.is_null());
    w.away.retain(|m| *m != "codex");
    w.show_up();
    // As it was: the same yes counts, and the tool is really told this model.
    press(&w, &was["digest"]).await.unwrap();
    for (task, list) in was["routes"].as_object().unwrap() {
        w.agreed.insert(task.clone(), list.as_array().unwrap().clone());
    }
    let began = Instant::now();
    while w.judge() == 0 {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let first = w.f.stub_calls().into_iter().find(|c| c["event"] == "argv" && c["role"] == "worker").unwrap();
    assert_eq!((&first["member"], model_told(first["args"].as_array().unwrap())), (&json!("codex"), Some("gpt-5-mini".into())));
    w.stop().await;
    w.f.shutdown_current().await;
}

// Once approved, a change that leaves nobody of the list stops the task; who instead is asked on a card.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_nobody_agreed_to_can_do_waits_and_asks_by_name_and_model() {
    let mut w = one(&[("codex", Some("gpt-5-mini"))], json!({"enabled": true})).await;
    w.away = vec!["claude", "opencode", "codebuddy", "gemini"];
    w.show_up();
    w.card(1).await;
    w.script(1, 0, "PASS");
    let busy = w.registry().try_acquire("/elsewhere", "codex", 9, None).unwrap();
    w.approve(1, &mut Dice(1), 0).await;
    w.agreed.insert("a1".into(), w.run(1).await["routes"]["a1"].as_array().unwrap().clone());
    w.model("codex", Some("gpt-5-pro")).await;
    w.settled().await;
    drop(busy);
    super::dispatch::schedule(&w.state);
    let began = Instant::now();
    while !w.waits(&w.run(1).await).await {
        assert!(began.elapsed() < LIMIT);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let run = w.run(1).await;
    let tid = run["taskThreads"]["a1"].as_str().unwrap().to_string();
    let line = w.state.db.call(move |conn| runs::get_thread(conn, &tid)).await.unwrap().unwrap()["latestLine"].clone();
    assert_eq!(line, "没有开始，等你确认：你同意的是 CODEX · gpt-5-mini，现在用不了；现在可以用的是 CODEX · gpt-5-pro");
    let preview = w.preview(&run).await;
    let offers = preview["suggestion"]["alternatives"].as_array().unwrap();
    assert_eq!(
        (offers.len(), &offers[0]["id"], &offers[0]["routes"][0]["modelId"]),
        (1, &json!("codex"), &json!("gpt-5-pro")),
        "{preview}"
    );
    let click = async |w: &World, shown: Option<&Value>| {
        let mut request = json!({"action": "reassign", "taskId": "a1", "agentId": "codex", "revision": preview["revision"],
            "expectedSha": preview["expectedSha"], "idempotencyKey": format!("k{}", shown.is_some())});
        if let Some(shown) = shown {
            request["shown"] = shown.clone();
        }
        recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &request).await
    };
    assert_eq!(click(&w, None).await.unwrap_err().code, Some(shown::MISSING));
    // Shown one model, and it became another one before the click.
    w.model("codex", Some("o3")).await;
    let refused = click(&w, Some(&offers[0]["shown"])).await.unwrap_err();
    assert_eq!(refused.code, Some(shown::CHANGED));
    assert!(refused.message.contains("（换成谁、用什么模型）"), "{}", refused.message);
    assert_eq!(w.judge(), 0, "nothing was started without a yes");
    w.model("codex", Some("gpt-5-pro")).await;
    click(&w, Some(&offers[0]["shown"])).await.unwrap();
    w.agreed.insert("a1".into(), offers[0]["routes"].as_array().unwrap().clone());
    let began = Instant::now();
    while w.judge() == 0 {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    w.stop().await;
    w.f.shutdown_current().await;
}

// After a restart: "go on" counts for the lists the recovery card showed, and says what they replace.
#[tokio::test(flavor = "multi_thread")]
async fn going_on_counts_only_for_the_lists_that_were_shown() {
    let mut w = one(&[("codex", Some("gpt-5-mini"))], json!({"enabled": true})).await;
    w.away = vec!["claude", "opencode", "codebuddy", "gemini"];
    w.show_up();
    w.card(1).await;
    w.script(1, 0, "PASS");
    let busy = w.registry().try_acquire("/elsewhere", "codex", 9, None).unwrap();
    w.approve(1, &mut Dice(1), 0).await;
    w.settled().await;
    w.without_card(1).await;
    w.restart().await;
    drop(busy);
    let click = async |w: &World, preview: &Value, shown: Option<&Value>, key: &str| {
        let mut request =
            json!({"action": "resume", "revision": preview["revision"], "expectedSha": preview["expectedSha"], "idempotencyKey": key});
        if let Some(shown) = shown {
            request["shown"] = shown.clone();
        }
        recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &request).await
    };
    let was = w.preview(&w.run(1).await).await;
    assert!(was["actions"].as_array().unwrap().contains(&json!("resume")), "{was}");
    assert_eq!(click(&w, &was, None, "k1").await.unwrap_err().code, Some(shown::MISSING));
    w.model("codex", Some("gpt-5-pro")).await;
    let refused = click(&w, &was, Some(&was["shown"]), "k2").await.unwrap_err();
    assert_eq!(refused.code, Some(shown::CHANGED), "{}", refused.message);
    assert_eq!(w.judge(), 0, "nothing was started without a yes");
    let now = w.preview(&w.run(1).await).await;
    let row = now["tasks"].as_array().unwrap().iter().find(|t| t["id"] == "a1").unwrap();
    assert_eq!((&row["routes"][0]["modelId"], &row["agreed"][0]["modelId"]), (&json!("gpt-5-pro"), &json!("gpt-5-mini")), "{row}");
    for task in now["tasks"].as_array().unwrap() {
        w.agreed.insert(task["id"].as_str().unwrap().into(), task["routes"].as_array().unwrap().clone());
    }
    click(&w, &now, Some(&now["shown"]), "k3").await.unwrap();
    let began = Instant::now();
    while w.judge() == 0 {
        assert!(began.elapsed() < LIMIT, "{}", w.run(1).await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    w.stop().await;
    w.f.shutdown_current().await;
}

// A member named in a message: nobody is asked on a card, so nothing else than what held then is started.
#[tokio::test(flavor = "multi_thread")]
async fn a_member_named_in_a_message_starts_with_the_model_of_that_moment_or_not_at_all() {
    let w = one(&[("codex", Some("gpt-5-mini"))], json!({"enabled": false})).await;
    let sid = w.f.session_id.clone();
    let session = w.state.db.call(move |conn| repo::get_session(conn, &sid)).await.unwrap().unwrap();
    let busy = w.registry().try_acquire("/elsewhere", "codex", 9, None).unwrap();
    let directive = super::intent::Directive {
        target_agent_id: Some("codex".into()),
        clean_content: "看一眼".into(),
        explicit_skill_name: None,
        thinking_mode: "auto".into(),
        disable_prerequisites: true,
        plan_only: false,
        confirm_plan: false,
    };
    let level = super::complexity::Assessment { mode: "auto".into(), level: super::complexity::Level::Low, score: 0, reasons: vec![] };
    mention::dispatch(&w.state, &session, &directive, &level, vec![], "m").await.map_err(|_| "refused").unwrap();
    let (run, _) = w.registry().all().pop().unwrap();
    let tid = run.lock().await.thread_ids[0].clone();
    w.model("codex", Some("gpt-5-pro")).await;
    w.settled().await;
    drop(busy);
    super::dispatch::schedule(&w.state);
    let began = Instant::now();
    let thread = loop {
        let id = tid.clone();
        let thread = w.state.db.call(move |conn| runs::get_thread(conn, &id)).await.unwrap().unwrap();
        if thread["status"] != "PENDING" {
            break thread;
        }
        assert!(began.elapsed() < LIMIT, "{thread}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    assert_eq!(thread["status"], "FAILED", "{thread}");
    let line = "没有开始：发出时定的是 CODEX · gpt-5-mini，现在用不了；现在可以用的是 CODEX · gpt-5-pro。要用的话请重新发一次";
    assert_eq!(thread["latestLine"], line);
    assert!(!w.f.stub_calls().iter().any(|c| c["event"] == "argv" && c["role"] == "worker"));
    let mut w = w;
    w.f.shutdown_current().await;
}

// B3: what the service is asked for is what the card says, at every thinking level, however it comes to the
// member; the strong model of the deep level is on the card before the yes, not in the log after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_is_asked_for_the_model_on_the_card_at_every_thinking_level() {
    let mut w = one(&[], json!({"workerCliOnly": false})).await;
    w.talk = true;
    w.offered = vec!["gpt-4o-mini", "o3", "gpt-5"];
    w.service_model("api_two", "gpt-4o-mini").await;
    let mut round = 0;
    for (rules, high) in [
        (json!({"enabled": false}), "o3"),
        (json!({"enabled": true, "preferFreeForWorkers": false, "fallbackToCheapForWorkers": false}), "o3"),
        // Routing by cost chose the cheap one itself.
        (json!({"enabled": true, "preferFreeForWorkers": false, "fallbackToCheapForWorkers": true}), "gpt-4o-mini"),
    ] {
        w.policy(rules.clone()).await;
        for (own, level, model) in
            [("gpt-4o-mini", Level::High, high), ("gpt-4o-mini", Level::Medium, "gpt-4o-mini"), ("o3", Level::Low, "gpt-4o-mini")]
        {
            round += 1;
            let what = format!("{own} at {level:?}, {rules}");
            w.service_model("api_one", own).await;
            w.card_at(round, Some(level)).await;
            w.script(round, 0, "PASS");
            let mut request = json!({"planId": format!("p{round}"), "messageId": format!("m{round}"), "revisionCount": 0});
            let mut edited = w.tasks(round).await;
            edited[0]["agentId"] = json!("api_one");
            // Named too: whom else the other task may go to is in the order of their usage, and that of the
            // round before may still come in between the card and the click.
            edited[1]["agentId"] = json!("api_two");
            request["editedTasks"] = json!(edited);
            let sid = w.f.session_id.clone();
            let card = shown::plan_card(&w.state, &sid, &format!("p{round}"), Some(&format!("m{round}")), &request).await.unwrap();
            let place = &card["routes"][format!("a{round}")][0];
            assert_eq!((&place["agentId"], &place["modelId"]), (&json!("api_one"), &json!(model)), "{what}");
            assert_eq!(place["tier"], routing::classify(model).0, "{what}");
            request["shown"] = card["digest"].clone();
            approve::approve(&w.state, &sid, &request).await.unwrap();
            for (task, list) in card["routes"].as_object().unwrap() {
                w.agreed.insert(task.clone(), list.as_array().unwrap().clone());
            }
            w.started().await;
            let first = w.service.requests.lock().unwrap().iter().rfind(|r| r.contains(&format!("[执行单] a{round} "))).cloned().unwrap();
            let body: Value = serde_json::from_str(first.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(body["model"], model, "{what}");
            w.over().await;
            w.judge();
            w.mention("api_one", level).await;
            assert_eq!(w.agreed["direct"][0]["modelId"], model, "{what}, named in a message");
            w.started().await;
            assert_eq!(w.last_asked(), model, "{what}, named in a message");
            w.over().await;
            w.judge();
        }
    }
    w.f.shutdown_current().await;
}

// r13: what a member told of itself, or was asked for last, is no choice of the user's.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_names_the_model_the_user_chose_and_not_the_last_one_that_was_used() {
    let mut w = one(&[], json!({"enabled": false, "workerCliOnly": false})).await;
    w.state.quotas.apply_cli_probe(vec![("codex", "gpt-5-mini".into(), 1000)]);
    for (member, used) in [("codex", "o3"), ("api_one", "o3")] {
        w.state.quotas.set_thinking_level(member, "high", Some(used));
    }
    let shown = async |w: &World, member: &str| {
        let (st, member) = (w.state.clone(), member.to_string());
        let read = move |conn: &mut rusqlite::Connection| {
            let crew = lineup::Crew::read(&st, conn, "claude", None, Some(Level::Medium), Default::default())?;
            Ok(lineup::shown(&crew.entries(&json!({"id": "a"}), Some(&member))))
        };
        w.state.db.call(read).await.unwrap()[0]["modelId"].clone()
    };
    assert_eq!(shown(&w, "codex").await, "gpt-5-mini", "the one it is set to");
    assert_eq!(shown(&w, "api_one").await, "gpt-4o-mini");
    w.model("codex", Some("plain-one")).await;
    assert_eq!(shown(&w, "codex").await, "plain-one", "chosen in the settings of this program");
    w.f.shutdown_current().await;
}

/// A run that was cut off before it began, agreed to with codex · gpt-5-mini and the supervisor for when nobody is there.
async fn cut_off() -> World {
    let mut w = one(&[("codex", Some("gpt-5-mini")), ("gemini", Some("x-flash"))], json!({"enabled": true})).await;
    w.away = vec!["opencode", "codebuddy", "gemini"];
    w.show_up();
    w.card(1).await;
    w.script(1, 0, "PASS");
    let busy = w.registry().try_acquire("/elsewhere", "codex", 9, None).unwrap();
    assert!(w.approve(1, &mut Dice(1), 0).await);
    assert_eq!(w.agreed["a1"].iter().map(|e| e["agentId"].clone()).collect::<Vec<_>>(), ["codex", "claude"]);
    w.settled().await;
    w.without_card(1).await;
    w.restart().await;
    drop(busy);
    w
}

// S6: nobody of the list can start it any more, only the supervisor is still on it, who may not while others are
// there. The card tells the whole new list and what it replaces, and one click on that starts it.
#[tokio::test(flavor = "multi_thread")]
async fn one_click_on_go_on_starts_the_new_list_it_was_shown() {
    for what in ["model", "gone", "nothing"] {
        let mut w = cut_off().await;
        match what {
            "model" => w.model("codex", Some("gpt-5-pro")).await,
            "gone" => {
                w.away = vec!["opencode", "codebuddy", "codex"];
                w.show_up();
            }
            _ => {}
        }
        let preview = w.preview(&w.run(1).await).await;
        let row = preview["tasks"].as_array().unwrap().iter().find(|t| t["id"] == "a1").unwrap().clone();
        let names = |list: &Value| list.as_array().into_iter().flatten().map(lineup::label).collect::<Vec<_>>();
        let was = ["CODEX · gpt-5-mini", "CLAUDE · 它自己的默认模型"];
        let first = match what {
            "model" => "CODEX · gpt-5-pro",
            "gone" => "GEMINI · x-flash",
            _ => was[0],
        };
        assert_eq!(names(&row["routes"]), [first, was[1]], "{what}");
        assert_eq!(names(&row["agreed"]), if what == "nothing" { vec![] } else { was.to_vec() }, "{what}: what it replaces");
        for task in preview["tasks"].as_array().unwrap() {
            w.agreed.insert(task["id"].as_str().unwrap().into(), task["routes"].as_array().unwrap().clone());
        }
        let request = json!({"action": "resume", "revision": preview["revision"], "expectedSha": preview["expectedSha"], "idempotencyKey": "k", "shown": preview["shown"]});
        recovery_ops::confirm(&w.state, &w.f.session_id, "run_p1", &request).await.unwrap();
        w.started().await;
        w.stop().await;
        w.f.shutdown_current().await;
    }
}

// Nobody can do it: a card is not approved, going on is not offered, and a member named in a message who
// cannot do anything ends with the reason instead of waiting for ever.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_agreed_to_and_nothing_waits_where_nobody_can_do_the_task() {
    let mut w = cut_off().await;
    w.away = MEMBERS.to_vec();
    w.show_up();
    let mut run = w.run(1).await;
    // A run from before the lists were kept.
    run["routes"] = Value::Null;
    let preview = w.preview(&run).await;
    assert!(!preview["actions"].as_array().unwrap().iter().any(|a| a == "resume"), "{preview}");
    assert!(preview["reason"].as_str().unwrap().contains("现在没有能做 a1 的成员和模型"), "{preview}");
    w.away.clear();
    w.show_up();
    w.card(2).await;
    let mut edited = w.tasks(2).await;
    edited[0]["agentId"] = json!("goose");
    let mut request = json!({"planId": "p2", "messageId": "m2", "revisionCount": 0, "editedTasks": edited});
    let sid = w.f.session_id.clone();
    let card = shown::plan_card(&w.state, &sid, "p2", Some("m2"), &request).await.unwrap();
    assert_eq!(card["routes"]["a2"], json!([]));
    request["shown"] = card["digest"].clone();
    let refused = approve::approve(&w.state, &sid, &request).await.unwrap_err();
    assert_eq!((refused.code, refused.message.contains("现在没有能做“a2”的成员和模型")), (None, true), "{}", refused.message);
    assert!(w.run(2).await.is_null(), "no run");
    let id = "m2".to_string();
    let card = w.state.db.call(move |conn| repo::get_message(conn, &id)).await.unwrap().unwrap();
    assert_eq!(card["planPayload"]["status"], "PENDING", "the card still waits");
    w.policy(json!({"workerCliOnly": true})).await;
    w.mention("api_one", Level::Medium).await;
    let began = Instant::now();
    loop {
        let sid = w.f.session_id.clone();
        let threads = w.state.db.call(move |conn| repo::list_threads(conn, &sid)).await.unwrap();
        let named = threads.iter().find(|t| t["agentId"] == "api_one").unwrap();
        if named["status"] == "FAILED" {
            assert!(named["latestLine"].as_str().unwrap().contains("没有可用成员：指定的 api_one"), "{named}");
            break;
        }
        assert!(began.elapsed() < LIMIT, "{named}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(w.judge(), 0);
    w.f.shutdown_current().await;
}

impl World {
    /// Makes the run of round `round` one without a card, or of an earlier version. With one and nobody started, its card
    /// would wait again (`take_back`), and there would be nothing to go on with.
    async fn without_card(&self, round: usize) {
        let run_id = format!("run_p{round}");
        self.registry().run(&run_id).unwrap().0.lock().await.evidence.remove("cardBefore");
        self.sql(format!(
            "UPDATE app_settings SET value_json = json_remove(value_json, '$.cardBefore') WHERE key = 'orchestration_run:{run_id}';"
        ))
        .await;
    }

    async fn sql(&self, text: String) {
        self.state.db.call(move |conn| Ok(conn.execute_batch(&text)?)).await.unwrap();
    }

    /// The settings that say who may work cannot be read from the moment on that a run is stored as `phase`.
    async fn unreadable_from(&self, phase: &str) {
        let broken = "UPDATE app_settings SET value_json = x'00' WHERE key = 'model_routing_policy';";
        assert_eq!(super::routing::POLICY_KEY, "model_routing_policy");
        let when = format!("NEW.key LIKE 'orchestration_run:%' AND json_extract(NEW.value_json, '$.phase') = '{phase}'");
        self.sql(format!(
            "CREATE TABLE was AS SELECT value_json FROM app_settings WHERE key = 'model_routing_policy';
             CREATE TRIGGER broken_i AFTER INSERT ON app_settings WHEN {when} BEGIN {broken} END;
             CREATE TRIGGER broken_u AFTER UPDATE ON app_settings WHEN {when} BEGIN {broken} END;"
        ))
        .await;
    }

    async fn readable(&self) {
        self.sql(
            "DROP TRIGGER broken_i; DROP TRIGGER broken_u;
             UPDATE app_settings SET value_json = (SELECT value_json FROM was) WHERE key = 'model_routing_policy'; DROP TABLE was;"
                .into(),
        )
        .await;
    }

    async fn thread(&self, round: usize, task: &str) -> Value {
        let tid = self.run(round).await["taskThreads"][task].as_str().unwrap().to_string();
        self.state.db.call(move |conn| runs::get_thread(conn, &tid)).await.unwrap().unwrap()
    }

    /// Going on with the run of round 1, as the recovery list offers it.
    async fn go_on(&mut self) {
        let preview = self.preview(&self.run(1).await).await;
        assert!(preview["actions"].as_array().unwrap().iter().any(|a| a == "resume"), "{preview}");
        assert!(preview["tasks"].as_array().unwrap().iter().all(|t| t["agreed"].is_null()), "the same lists: {preview}");
        let request = json!({"action": "resume", "revision": preview["revision"], "expectedSha": preview["expectedSha"], "idempotencyKey": "again", "shown": preview["shown"]});
        recovery_ops::confirm(&self.state, &self.f.session_id, "run_p1", &request).await.unwrap();
        self.started().await;
    }
}

// A yes is not used up by a run that nobody starts and that nothing looks at again: when it cannot be read who may
// work, the card waits again and says so, and nothing starts without another click on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_yes_is_not_lost_where_it_cannot_be_read_who_may_work() {
    for phase in ["RUNNING", "PREPARING"] {
        let mut w = one(&[("codex", Some("gpt-5-mini"))], json!({"enabled": true})).await;
        w.card_at(1, Some(Level::High)).await;
        w.script(1, 0, "PASS");
        let sid = w.f.session_id.clone();
        let card = shown::plan_card(&w.state, &sid, "p1", Some("m1"), &json!({})).await.unwrap();
        for (task, list) in card["routes"].as_object().unwrap() {
            w.agreed.insert(task.clone(), list.as_array().unwrap().clone());
        }
        w.unreadable_from(phase).await;
        let request = json!({"planId": "p1", "messageId": "m1", "revisionCount": 0, "shown": card["digest"]});
        let answer = approve::approve(&w.state, &sid, &request).await;
        // The click itself is told, before the run is registered and after.
        let refused = answer.unwrap_err().message;
        assert!(refused.contains("这一轮没有开始，这次批准没有用掉"), "{phase}: {refused}");
        if phase == "RUNNING" {
            assert!(refused.contains("读不到成员和路由设置，没有派工"), "{refused}");
            assert_eq!(w.thread(1, "a1").await["latestLine"], "没有开始：读不到成员和路由设置，没有派工");
        }
        assert_eq!((w.run(1).await["phase"].clone(), w.judge()), (json!("INTERRUPTED"), 0), "{phase}");
        w.readable().await;
        begun::waits_again(&mut w, 1, phase).await;
        begun::starts_once(&mut w, 1, phase).await;
        assert_eq!(w.run(1).await["thinking"], "high", "{phase}: the lists are made with the level of the card");
        w.f.shutdown_current().await;
    }
}

// While another task of the run is at work its end looks again, so the task waits and says for what.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_waits_for_the_end_of_another_one_where_it_cannot_be_read_who_may_work() {
    let mut w = one(&[("codex", Some("gpt-5-mini"))], json!({"enabled": true})).await;
    w.card(1).await;
    w.sql(
        "UPDATE messages SET plan_payload_json = json_set(plan_payload_json, '$.proposedTasks[1].dependsOn', json('[]')) WHERE id = 'm1';"
            .into(),
    )
    .await;
    w.script(1, 0, "PASS");
    let busy: Vec<_> = MEMBERS.iter().map(|m| w.registry().try_acquire("/elsewhere", m, 9, None).unwrap()).collect();
    assert!(w.approve(1, &mut Dice(1), 0).await);
    w.settled().await;
    let (run, _) = w.registry().run("run_p1").unwrap();
    run.lock().await.states.insert("a1".into(), super::managed::TaskState::Running);
    w.unreadable_from("RUNNING").await;
    w.sql("UPDATE app_settings SET value_json = x'00' WHERE key = 'model_routing_policy';".into()).await;
    super::dispatch::schedule(&w.state);
    let began = Instant::now();
    while w.thread(1, "b1").await["latestLine"] != "没有开始：读不到成员和路由设置。正在做的任务结束后会再看一次"
    {
        assert!(began.elapsed() < LIMIT, "{}", w.thread(1, "b1").await);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!((w.thread(1, "b1").await["status"].clone(), w.judge()), (json!("PENDING"), 0));
    w.readable().await;
    drop(busy);
    run.lock().await.states.insert("a1".into(), super::managed::TaskState::Pending);
    super::dispatch::schedule(&w.state);
    w.started().await;
    w.stop().await;
    w.f.shutdown_current().await;
}

#[path = "begun_flow_tests.rs"]
mod begun;

#[path = "limits_flow_tests.rs"]
mod limits;
