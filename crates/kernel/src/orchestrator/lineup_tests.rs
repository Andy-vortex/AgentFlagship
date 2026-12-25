use super::*;

pub(super) fn cli(id: &str, model: Option<&str>) -> Value {
    let mut a = json!({"id": id, "kind": "cli", "displayName": id.to_uppercase(), "installed": true, "executablePath": "/bin/x",
        "modelId": model.unwrap_or("a-guess"), "quota": {"modelId": model.unwrap_or("a-guess"), "usedTokens": 0}});
    if let Some(model) = model {
        a["taskModel"] = json!(model);
    }
    a
}

fn crew(agents: Vec<Value>, policy: Value) -> Crew {
    let mut rules = Value::Object(routing::default_policy());
    for (key, value) in policy.as_object().unwrap() {
        rules[key] = value.clone();
    }
    Crew { supervisor: "claude".into(), agents, providers: vec![], policy: rules }
}

fn task() -> Value {
    json!({"id": "a", "agentId": "codex", "role": "implement"})
}

fn names(entries: &[Entry]) -> Vec<String> {
    let one = |e: &Entry| format!("{} {}", s(&e.shown, "agentId"), e.shown["modelId"].as_str().unwrap_or("-"));
    entries.iter().map(one).collect()
}

fn four() -> Vec<Value> {
    vec![cli("claude", Some("opus")), cli("codex", Some("gpt-5-pro")), cli("codebuddy", Some("x-mini")), cli("opencode", Some("x:free"))]
}

#[test]
fn a_list_goes_from_free_to_cheap_to_the_named_fallback_to_the_rest_and_ends_with_the_supervisor() {
    let c = crew(four(), json!({"manualFallback": {"targetKind": "cli", "agentId": "codex", "modelId": "o4-mini"}}));
    let list = c.entries(&task(), None);
    assert_eq!(names(&list), ["opencode x:free", "codebuddy x-mini", "codex o4-mini", "codex gpt-5-pro", "claude opus"]);
    assert_eq!(list.iter().map(|e| e.shown["onlyAlone"] == true).collect::<Vec<_>>(), [false, false, false, false, true]);
    assert_eq!(names(&c.usable(&task(), None)).len(), 4, "the supervisor steps in only while nobody else is there");
    assert_eq!((&list[0].shown["tier"], &list[3].shown["tier"]), (&json!("free"), &json!("flagship")));
    assert_eq!(names(&c.entries(&task(), Some("codex"))), ["codex o4-mini", "codex gpt-5-pro"]);
    assert!(c.entries(&task(), Some("nobody")).is_empty());
    let alone = crew(vec![cli("claude", Some("opus"))], json!({}));
    assert_eq!(names(&alone.usable(&task(), None)), ["claude opus"]);
}

#[test]
fn without_routing_by_cost_each_member_keeps_its_own_model_and_the_plans_choice_is_first() {
    let c = crew(four(), json!({"enabled": false}));
    assert_eq!(names(&c.entries(&task(), None)), ["codex gpt-5-pro", "codebuddy x-mini", "opencode x:free", "claude opus"]);
    let mut agents = four();
    agents[3]["roleTag"] = json!("全栈开发");
    assert_eq!(names(&crew(agents, json!({"enabled": false})).entries(&task(), None))[0], "opencode x:free");
}

#[test]
fn a_member_away_or_at_its_limit_is_not_on_the_list() {
    let mut agents = four();
    agents[3]["installed"] = json!(false);
    agents[2]["quota"]["usedTokens"] = json!(100);
    let c = crew(agents, json!({"maxTokensPerModel": 100}));
    assert_eq!(names(&c.entries(&task(), None)), ["codex gpt-5-pro", "claude opus"]);
}

#[test]
fn without_routing_by_cost_a_limit_reached_stops_the_task_and_nobody_takes_over() {
    let mut agents = four();
    agents[1]["quota"]["usedTokens"] = json!(100);
    let rules = json!({"enabled": false, "maxTokensPerModel": 100});
    assert!(crew(agents.clone(), rules.clone()).entries(&task(), None).is_empty(), "the member of the plan is at its limit");
    agents[1]["installed"] = json!(false);
    assert_eq!(names(&crew(agents, rules).entries(&task(), None))[0], "codebuddy x-mini", "one who is away is replaced");
    let mut agents = four();
    for agent in &mut agents[1..] {
        agent["quota"]["usedTokens"] = json!(100);
    }
    assert!(
        crew(agents, json!({"maxTokensPerModel": 100})).entries(&task(), None).is_empty(),
        "the supervisor does not step in for limits"
    );
}

#[test]
fn a_named_member_who_cannot_work_now_is_shown_as_waited_for_and_later_is_the_same_place() {
    let rules = json!({"maxTokensPerModel": 100});
    for (model, away) in [(None, true), (Some("gpt-5"), true), (Some("gpt-5"), false)] {
        let ready = vec![cli("codex", model), cli("codebuddy", Some("x-mini"))];
        let mut out = ready.clone();
        if away {
            out[0]["installed"] = json!(false);
            out[0]["executablePath"] = Value::Null;
        } else {
            out[0]["quota"]["usedTokens"] = json!(100);
        }
        let c = crew(out, rules.clone());
        let list = c.entries(&task(), Some("codex"));
        assert_eq!(list.len(), 1);
        assert_eq!((&list[0].shown["waits"], list[0].shown["modelId"].as_str()), (&json!(true), model));
        assert!(c.usable(&task(), Some("codex")).is_empty(), "it is not started");
        let back = crew(ready, rules.clone()).usable(&task(), Some("codex"));
        assert!(same(&list[0].shown, &back[0].shown) && back[0].shown["waits"].is_null());
        assert!(c.entries(&task(), None).iter().all(|e| e.shown["waits"].is_null()), "nobody named it");
    }
}

#[test]
fn a_model_that_cannot_be_told_to_the_tool_is_never_promised() {
    let policy = json!({"manualFallback": {"targetKind": "cli", "agentId": "crush", "modelId": "o4-mini"}});
    let c = crew(vec![cli("codex", None), cli("crush", Some("gpt-5"))], policy);
    let task = json!({"id": "a", "agentId": "codex"});
    let list = c.entries(&task, None);
    assert_eq!(list.len(), 2, "{list:?}");
    for entry in &list {
        assert_eq!((&entry.shown["ownDefault"], &entry.shown["modelId"], &entry.shown["tier"]), (&json!(true), &Value::Null, &Value::Null));
        assert_eq!(entry.route["ownDefault"], true);
        assert!(label(&entry.shown).ends_with(" · 它自己的默认模型"));
    }
    // It stays the same whatever the tool prints about itself, until somebody chooses a model for it.
    assert!(same(&list[0].shown, &crew(vec![cli("codex", None)], json!({})).entries(&task, None)[0].shown));
    assert!(!same(&list[0].shown, &crew(vec![cli("codex", Some("a-guess"))], json!({})).entries(&task, None)[0].shown));
}

#[test]
fn services_are_on_the_list_only_where_they_may_work() {
    let mut c = crew(vec![cli("codex", Some("gpt-5"))], json!({"workerCliOnly": false}));
    c.agents.push(json!({"id": "api_a", "kind": "api", "providerId": "p", "displayName": "A", "installed": true, "modelId": "m-mini", "taskModel": "m-mini"}));
    c.providers = vec![
        json!({"id": "p", "name": "P", "hasKey": true, "models": ["m-mini", "m-large"]}),
        json!({"id": "q", "name": "Q", "hasKey": true, "models": ["q:free"]}),
    ];
    let talk = json!({"id": "a", "agentId": "codex"});
    assert_eq!(names(&c.entries(&talk, None)), ["api_a m-mini", "api_a m-large", "codex gpt-5"]);
    assert_eq!(names(&c.entries(&task(), None)), ["codex gpt-5"], "it cannot write files");
    c.policy["workerCliOnly"] = json!(true);
    assert_eq!(names(&c.entries(&talk, None)), ["codex gpt-5"]);
}

#[test]
fn going_on_keeps_what_was_agreed_to_and_never_mixes_in_somebody_else() {
    let at = |id: &str, model: &str| json!({"agentId": id, "targetKind": "cli", "modelId": model, "tier": "cheap"});
    let (a, b, c) = (at("a", "m"), at("b", "m"), at("a", "n"));
    let after = |agreed: &[&Value], now: &[&Value]| {
        let own = |list: &[&Value]| list.iter().map(|v| (*v).clone()).collect::<Vec<_>>();
        let next = next(own(agreed), own(now));
        (next.entries, next.changed)
    };
    assert_eq!(after(&[&a, &b], &[&c, &b]), (vec![b.clone()], false));
    assert_eq!(after(&[&a], &[&c, &b]), (vec![c.clone(), b.clone()], true));
    assert_eq!(after(&[&a], &[]), (vec![a.clone()], false));
    assert_eq!(after(&[], &[&b]), (vec![b.clone()], true), "a run from before the lists were kept");
}
