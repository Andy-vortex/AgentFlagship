use std::time::Duration;

use serde_json::json;

use super::*;
use crate::net::stub::{self, Reply};
use crate::repo::{CustomAgentInput, ProviderInput};
use crate::util;

fn models(list: &[&str]) -> Vec<String> {
    list.iter().map(|m| m.to_string()).collect()
}

#[test]
fn adaptive_models_follow_the_typescript_table() {
    let pool = models(&["deepseek-chat", "deepseek-reasoner"]);
    assert_eq!(adaptive_model(&pool, "deepseek-chat", Some("high")), "deepseek-reasoner");
    assert_eq!(adaptive_model(&pool, "deepseek-reasoner", Some("low")), "deepseek-chat");
    assert_eq!(adaptive_model(&pool, "deepseek-chat", Some("medium")), "deepseek-chat");
    assert_eq!(adaptive_model(&pool, "deepseek-chat", None), "deepseek-chat");
    assert_eq!(adaptive_model(&models(&["deepseek-chat"]), "deepseek-chat", Some("high")), "deepseek-chat");
    // `\bgpt-4\.1\b(?!-(mini|nano))` and `\bgpt-4o\b(?!-mini)`.
    let openai = models(&["gpt-4o-mini", "gpt-4.1-mini", "gpt-4.1", "gpt-4o"]);
    assert_eq!(adaptive_model(&openai, "gpt-4o-mini", Some("high")), "gpt-4.1");
    assert_eq!(adaptive_model(&models(&["gpt-4o-mini", "gpt-4o"]), "gpt-4o-mini", Some("high")), "gpt-4o");
    assert_eq!(adaptive_model(&models(&["o3", "gpt-4o-mini", "x"]), "o3", Some("low")), "gpt-4o-mini");
    assert_eq!(adaptive_model(&models(&["a-haiku", "a-sonnet"]), "a-haiku", Some("high")), "a-sonnet");
    assert_eq!(adaptive_model(&models(&["gemini-2-flash", "gemini-2-pro"]), "gemini-2-flash", Some("high")), "gemini-2-pro");
}

fn db() -> (util::TestConn, SecretBox) {
    let conn = util::test_conn("api-model");
    let secrets = SecretBox::new(conn.dir().join("secret.key"));
    (conn, secrets)
}

fn provider(conn: &rusqlite::Connection, secrets: &SecretBox, key: &str, base: &str) -> String {
    let input = ProviderInput {
        id: None,
        name: "P".into(),
        kind: "openai-compatible".into(),
        base_url: base.into(),
        api_key: key.into(),
        models: Some(vec!["deepseek-chat".into(), "deepseek-reasoner".into()]),
        selected_model: Some("deepseek-chat".into()),
        is_verified: None,
    };
    repo::upsert_provider(conn, secrets, input).unwrap()["id"].as_str().unwrap().to_string()
}

#[test]
fn targets_resolve_like_the_typescript_kernel() {
    let (conn, secrets) = db();
    let pid = provider(&conn, &secrets, "sk-target", "https://api.example.test");
    let agent = repo::upsert_custom_agent(
        &conn,
        CustomAgentInput {
            id: None,
            name: "a".into(),
            display_name: "A".into(),
            provider_id: pid.clone(),
            model_id: "deepseek-reasoner".into(),
            system_prompt: Some("custom".into()),
            role_tag: None,
        },
    )
    .unwrap();
    let aid = agent["id"].as_str().unwrap();
    let supervisor = json!({"id": aid, "kind": "api"});
    let planner = planner_target(&conn, &secrets, None, Some(&supervisor)).unwrap().unwrap();
    assert_eq!((planner.model.as_str(), planner.lock, planner.system.as_deref()), ("deepseek-reasoner", false, Some("custom")));
    assert_eq!(planner.api_key, "sk-target");
    let route = json!({"targetKind": "api", "agentId": aid, "providerId": pid, "modelId": "deepseek-chat"});
    let routed = planner_target(&conn, &secrets, Some(&route), None).unwrap().unwrap();
    assert_eq!((routed.model.as_str(), routed.lock), ("deepseek-chat", true));
    assert_eq!(effective_model(&routed, Some("high")), "deepseek-chat");
    assert_eq!(effective_model(&planner, Some("low")), "deepseek-chat");
    let reviewer = reviewer_target(&conn, &secrets, &supervisor).unwrap().unwrap();
    assert_eq!((reviewer.model.as_str(), reviewer.lock), ("deepseek-reasoner", true));
    assert!(reviewer_target(&conn, &secrets, &json!({"id": "claude", "kind": "cli"})).unwrap().is_none());
    // No key: no API planner.
    let keyless = provider(&conn, &secrets, "", "https://api.example.test");
    let route = json!({"targetKind": "api", "agentId": "x", "providerId": keyless});
    assert!(planner_target(&conn, &secrets, Some(&route), None).unwrap().is_none());
    assert!(format!("{planner:?}").find("sk-target").is_none(), "the key stays out of debug output");
}

fn stub_target(base: &str) -> ApiTarget {
    ApiTarget {
        agent_id: "api_t".into(),
        provider_id: "prov_t".into(),
        kind: Kind::OpenAi,
        base_url: base.into(),
        api_key: "sk-table".into(),
        model: "m".into(),
        lock: true,
        models: vec![],
        system: None,
    }
}

const ANSWER: &str = r#"{"choices":[{"message":{"content":"{\"ok\":true}"},"finish_reason":"stop"}]}"#;
const CUT: &str = r#"{"choices":[{"message":{"content":"{\"ok\":"},"finish_reason":"length"}]}"#;

/// A table row: name, the stub's replies, the requests it should see and the result.
type Row = (&'static str, Vec<Reply>, usize, Result<&'static str, &'static str>);

/// One row per case: the stub's replies, the requests it should see and the result.
#[tokio::test]
async fn planner_and_reviewer_calls_table() {
    let rows: Vec<Row> = vec![
        ("answer", vec![Reply::json(200, ANSWER)], 1, Ok("{\"ok\":true}")),
        (
            "rate limit then answer",
            vec![Reply::json(429, "{}").with_header("retry-after", "0"), Reply::json(200, ANSWER)],
            2,
            Ok("{\"ok\":true}"),
        ),
        ("server error then answer", vec![Reply::json(503, "{}"), Reply::json(200, ANSWER)], 2, Ok("{\"ok\":true}")),
        ("bad key is not retried", vec![Reply::json(401, "{}")], 1, Err("服务商拒绝了密钥（HTTP 401），请检查 API Key。")),
        ("bad request is not retried", vec![Reply::json(400, "{}")], 1, Err("服务商返回 HTTP 400。")),
        ("cut off answer", vec![Reply::json(200, CUT)], 1, Err("模型输出达到长度上限被截断，结果未采用。")),
        ("not a chat answer", vec![Reply::json(200, "{\"x\":1}")], 1, Err("服务商返回了无法识别的结果。")),
    ];
    for (name, replies, requests, expected) in rows {
        let stub = stub::start(replies).await;
        let target = stub_target(&stub.base);
        let got = generate(&target, "m", "sys", "plan this", Duration::from_secs(20)).await;
        assert_eq!(got.as_deref().map_err(String::as_str), expected, "{name}");
        let seen = stub.requests.lock().unwrap().clone();
        assert_eq!(seen.len(), requests, "{name}: requests");
        assert!(seen.iter().all(|r| r.starts_with("POST /v1/chat/completions")), "{name}");
        assert!(seen[0].contains("\"system\"") && seen[0].contains("plan this"), "{name}: system and prompt are sent");
    }
}

#[tokio::test]
async fn addresses_outside_the_rules_are_never_called() {
    let target = stub_target("http://example.test");
    assert_eq!(
        generate(&target, "m", "s", "p", Duration::from_secs(2)).await.unwrap_err(),
        "服务商地址不符合出站规则（仅允许 https 或本机地址）。"
    );
}

#[tokio::test]
async fn the_time_limit_bounds_every_retry() {
    let slow = Reply { delay_ms: 3_000, ..Reply::json(200, ANSWER) };
    let stub = stub::start(vec![slow]).await;
    let started = std::time::Instant::now();
    let got = generate(&stub_target(&stub.base), "m", "s", "p", Duration::from_millis(600)).await;
    assert_eq!(got.unwrap_err(), "无法连接服务商或请求超时。");
    assert!(started.elapsed() < Duration::from_secs(2));
}

fn api_plan_input(api: Option<ApiTarget>) -> super::super::planner::PlanInput {
    use super::super::complexity::{self, Input};
    let goal = "实现 src/a.ts";
    super::super::planner::PlanInput {
        skill: None,
        prerequisites: Vec::new(),
        session_memory: String::new(),
        api,
        project_blueprint: String::new(),
        repo_map: String::new(),
        workspace: "/w".into(),
        supervisor_id: "api_t".into(),
        goal: goal.into(),
        said_by: None,
        attachments: vec![],
        memories: vec![],
        agents: vec![
            json!({"id": "api_t", "name": "api_t", "displayName": "API 主控", "kind": "api", "installed": true, "roleTag": "主控"}),
            json!({"id": "codex", "name": "codex", "displayName": "Codex CLI", "kind": "cli", "installed": true, "roleTag": "工程师"}),
        ],
        // Feedback keeps the request off the local template path.
        feedback: vec!["按 TypeScript 写".into()],
        assessment: complexity::assess(&Input { text: goal, ..Input::default() }),
        supervisor_route: None,
        worker_preview: None,
        policy: json!({}),
    }
}

fn plan_answer() -> String {
    let plan = json!({"planMarkdown": "## 方案", "proposedTasks": [{"id": "a", "role": "implement", "agentId": "codex", "title": "写入",
        "executionSpec": "做", "targetFiles": ["src/a.ts"], "writeScope": ["src/a.ts"], "dependsOn": [], "acceptanceCriteria": ["存在"]}]});
    json!({"choices": [{"message": {"content": plan.to_string()}, "finish_reason": "stop"}]}).to_string()
}

/// An API supervisor plans through its provider: a rate limit is retried and the answer becomes
/// the draft; without a configured provider the planner says so and falls through.
#[tokio::test]
async fn an_api_supervisor_plans_through_its_provider() {
    use super::super::budget::{Budget, Limits};
    use super::super::planner::build_draft;
    let stub = stub::start(vec![Reply::json(429, "{}").with_header("retry-after", "0"), Reply::json(200, &plan_answer())]).await;
    let input = api_plan_input(Some(stub_target(&stub.base)));
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let mut budget = Budget::new(Limits::from_json(&json!({})), input.assessment.level);
    let planned = build_draft(&input, &Default::default(), &Default::default(), &mut budget, &tx).await.unwrap();
    assert_eq!(planned.info["source"], json!("api"));
    assert_eq!(planned.draft.proposed_tasks.len(), 1);
    assert_eq!(planned.draft.plan_markdown, "## 方案");
    assert_eq!(stub.requests.lock().unwrap().len(), 2);

    let mut budget = Budget::new(Limits::from_json(&json!({})), input.assessment.level);
    let planned = build_draft(&api_plan_input(None), &Default::default(), &Default::default(), &mut budget, &tx).await.unwrap();
    assert!(planned.diagnostics.iter().any(|d| d == "API 规划已跳过：服务商尚未配置。"), "{:?}", planned.diagnostics);
    drop(tx);
    drain.await.unwrap();
}

/// `onTelemetry`: reported figures where the provider gave them, estimates otherwise, classified.
#[test]
fn the_usage_of_a_call_mixes_reported_figures_and_estimates() {
    let done = |prompt, completion| call::Completion {
        text: "an answer of some length".into(),
        finish: Finish::Complete,
        prompt_tokens: prompt,
        completion_tokens: completion,
        cached_prompt_tokens: Some(3),
        headers: vec![("x-ratelimit-limit-tokens".into(), "100".into())],
    };
    let reported = usage_of(&done(Some(17), Some(5)), "sys", "prompt");
    assert_eq!((reported.prompt_tokens, reported.completion_tokens, reported.total_tokens), (Some(17), Some(5), Some(22)));
    assert_eq!(reported.measurement.as_deref(), Some("api"));
    assert_eq!(reported.headers.len(), 1);
    assert_eq!(reported.cached_prompt_tokens, Some(3));
    let partial = usage_of(&done(Some(17), Some(0)), "sys", "prompt");
    assert_eq!(
        (partial.completion_tokens, partial.measurement.as_deref()),
        (Some(super::super::text::estimate_tokens("an answer of some length") as u64), Some("mixed"))
    );
    let none = usage_of(&done(None, None), "sys", "prompt");
    assert_eq!(none.prompt_tokens, Some(super::super::text::estimate_tokens("sys\nprompt") as u64));
    assert_eq!(none.measurement.as_deref(), Some("estimated"));
}

/// The answer of a call comes with its usage.
#[tokio::test]
async fn generate_with_usage_reports_the_provider_figures() {
    let body = r#"{"choices":[{"message":{"content":"done"},"finish_reason":"stop"}],"usage":{"prompt_tokens":40,"completion_tokens":2}}"#;
    let stub = stub::start(vec![Reply::json(200, body)]).await;
    let got = generate_with_usage(&stub_target(&stub.base), "m", "s", "p", Duration::from_secs(20)).await.unwrap();
    assert_eq!(got.text, "done");
    assert_eq!((got.usage.prompt_tokens, got.usage.completion_tokens, got.usage.measurement.as_deref()), (Some(40), Some(2), Some("api")));
}
