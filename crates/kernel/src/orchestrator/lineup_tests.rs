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
    Crew { supervisor: "claude".into(), agents, providers: vec![], policy: rules, asked: None, positions: Positions::default() }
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
        let next = next(own(agreed), own(now), &own(now));
        (next.entries, next.changed)
    };
    assert_eq!(after(&[&a, &b], &[&c, &b]), (vec![b.clone()], false));
    assert_eq!(after(&[&a], &[&c, &b]), (vec![c.clone(), b.clone()], true));
    assert_eq!(after(&[&a], &[]), (vec![a.clone()], false));
    assert_eq!(after(&[], &[&b]), (vec![b.clone()], true), "a run from before the lists were kept");
    // Only somebody who may not start it now is left of the list: all of the new list is asked about at once.
    let ready = |of: &[&Value]| {
        let of: Vec<Value> = of.iter().map(|v| (*v).clone()).collect();
        let next = next(vec![a.clone(), b.clone()], vec![c.clone(), b.clone()], &of);
        (next.entries, next.changed)
    };
    assert_eq!(ready(&[&c]), (vec![c.clone(), b.clone()], true));
    assert_eq!(ready(&[&c, &b]), (vec![b.clone()], false));
    assert_eq!(ready(&[]), (vec![b.clone()], false), "nobody can start now: the task waits for whom it was agreed for");
}

/// A service with what the thinking level may choose from.
fn with_service(base: &str, policy: Value, asked: Option<Level>) -> Crew {
    let mut c = crew(vec![cli("codex", Some("gpt-5"))], policy);
    c.policy["workerCliOnly"] = json!(false);
    c.asked = asked;
    c.agents.push(
        json!({"id": "api_a", "kind": "api", "providerId": "p", "displayName": "A", "installed": true, "modelId": base, "taskModel": base}),
    );
    c.providers = vec![json!({"id": "p", "name": "P", "hasKey": true, "models": ["gpt-4o-mini", "o3", "gpt-5"], "selectedModel": base})];
    c
}

// B3: the thinking level has its say while the list is made, so the list names the model that is asked for.
#[test]
fn the_list_names_the_model_the_thinking_level_comes_to() {
    let talk = json!({"id": "a", "agentId": "api_a", "title": "看一眼", "executionSpec": "看一眼"});
    let first = |c: &Crew| c.entries(&talk, Some("api_a"))[0].shown.clone();
    let own = json!({"enabled": false});
    for (base, asked, model, tier, instead) in [
        ("gpt-4o-mini", Level::High, "o3", "flagship", json!("gpt-4o-mini")),
        ("gpt-4o-mini", Level::Medium, "gpt-4o-mini", "cheap", Value::Null),
        ("gpt-4o-mini", Level::Low, "gpt-4o-mini", "cheap", Value::Null),
        ("o3", Level::Low, "gpt-4o-mini", "cheap", json!("o3")),
    ] {
        let place = first(&with_service(base, own.clone(), Some(asked)));
        assert_eq!((&place["modelId"], &place["tier"], &place["insteadOf"]), (&json!(model), &json!(tier), &instead), "{base} {asked:?}");
    }
    // Routing by cost chose the cheap one itself: it stays, and the strong one is told as what takes over.
    let cheap = with_service("gpt-4o-mini", json!({"preferFreeForWorkers": false}), Some(Level::High));
    assert_eq!(names(&cheap.entries(&talk, Some("api_a")))[0], "api_a gpt-4o-mini");
    // The level may come to a model that has a place of its own: it is there once.
    let rest = with_service("gpt-4o-mini", json!({"preferFreeForWorkers": false, "fallbackToCheapForWorkers": false}), Some(Level::High));
    let list = names(&rest.entries(&talk, Some("api_a")));
    assert_eq!(list.iter().collect::<HashSet<_>>().len(), list.len(), "{list:?}");
    let light = with_service("o3", json!({"preferFreeForWorkers": false}), Some(Level::Low));
    assert_eq!(
        names(&light.entries(&talk, Some("api_a"))),
        ["api_a gpt-4o-mini", "api_a gpt-5"],
        "o3 comes to the cheap one, which is there"
    );
    // Without one for the whole plan each task has the level of its own words.
    let deep = json!({"id": "a", "agentId": "api_a", "title": "架构重构", "executionSpec": "对核心调度模块做跨模块架构重构，排查并发死锁与竞态条件，分析性能瓶颈并给出系统设计方案。".repeat(4)});
    assert_eq!(level(&deep, None), Level::High);
    assert_eq!(with_service("gpt-4o-mini", own, None).entries(&deep, Some("api_a"))[0].shown["modelId"], "o3");
}

#[test]
fn a_service_without_a_model_of_its_own_is_shown_with_the_one_it_will_be_asked_for() {
    let mut c = with_service("o3", json!({"enabled": false}), Some(Level::Medium));
    let talk = json!({"id": "a", "agentId": "api_a"});
    for key in ["modelId", "taskModel"] {
        c.agents[1].as_object_mut().unwrap().remove(key);
    }
    assert_eq!(names(&c.entries(&talk, Some("api_a"))), ["api_a o3"], "the one selected for the service");
    c.providers[0]["selectedModel"] = Value::Null;
    assert_eq!(names(&c.entries(&talk, Some("api_a"))), [format!("api_a {SERVICE_DEFAULT}")]);
}

// Both sides for every tool there is: a model the card names is on the command line, a default is not.
#[test]
fn a_tool_is_told_the_model_the_card_names_and_none_where_it_says_its_own_default() {
    let talk = json!({"id": "a"});
    let (mut told, mut own) = (0, 0);
    let store: Vec<&str> = crate::cli::BUILTIN_CLIS.iter().map(|c| c.id).collect();
    assert!(store.len() > 20, "{store:?}");
    for id in store {
        for chosen in [Some("zz-model"), None] {
            let now = crew(vec![cli(id, chosen)], json!({})).usable(&talk, Some(id));
            assert_eq!(now.len(), 1, "{id}");
            let pinned = allowed(&shown(&now), &now).remove(0);
            let args = super::super::receipt::worker_args(&pinned, "PROMPT", "/w", Level::Medium).0;
            let none = super::super::receipt::cli_args(id, "PROMPT", "/w", Level::Medium, None).0;
            match now[0].shown["modelId"].as_str() {
                Some(model) => {
                    told += 1;
                    assert_eq!((model, chosen), ("zz-model", Some("zz-model")), "{id}");
                    assert_eq!(args.iter().filter(|a| *a == model).count(), 1, "{id} is not told {model}: {args:?}");
                    assert_eq!(args.len(), none.len() + 2, "{id}: {args:?}");
                }
                None => {
                    own += 1;
                    assert_eq!(now[0].shown["ownDefault"], true, "{id}");
                    assert_eq!(args, none, "{id} is told something the card does not say");
                    assert!(
                        !args.iter().any(|a| a == "-m" || a == "--model" || a.contains("zz-model") || a.contains("a-guess")),
                        "{args:?}"
                    );
                }
            }
        }
    }
    assert!(told >= 10 && own > told, "{told} named, {own} with their own default");
}

/// The product part of every file of this folder.
fn sources() -> Vec<(String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/orchestrator");
    let files = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path());
    let product = files.filter(|p| p.extension().is_some_and(|e| e == "rs") && !p.to_string_lossy().ends_with("tests.rs"));
    let read = |p: std::path::PathBuf| {
        let text = std::fs::read_to_string(&p).unwrap();
        let code: Vec<&str> = text.split("\nmod tests {").next().unwrap().lines().filter(|l| !l.trim_start().starts_with("//")).collect();
        (p.file_name().unwrap().to_string_lossy().into_owned(), code.join("\n"))
    };
    product.map(read).collect()
}

// Which model does a task is decided while its list is made and nowhere else. What starts a member knows no
// other source than the place agreed to (`Pinned`): these are the ways around it that there are.
#[test]
fn nothing_after_the_list_decides_about_the_model() {
    let sources = sources();
    let users = |what: &str| {
        let mut files: Vec<&str> = sources.iter().filter(|(_, code)| code.contains(what)).map(|(name, _)| name.as_str()).collect();
        files.sort_unstable();
        files
    };
    // `api_model.rs` is the planner and the reviewer, who are no members at work.
    assert_eq!(users("adaptive_model("), ["api_model.rs", "lineup.rs"]);
    assert_eq!(users("effective_model("), ["api_model.rs"]);
    assert_eq!(users("Pinned {"), ["lineup.rs"], "only an agreed place that holds now makes one");
    assert_eq!(users("ChatRequest {"), ["api_model.rs", "api_worker.rs"]);
    assert_eq!(users("worker_args("), ["receipt.rs", "worker.rs"]);
    assert!(!users("receipt::cli_args").iter().any(|_| true), "past `worker_args`");
    let of = |name: &str| &sources.iter().find(|(n, _)| n == name).unwrap().1;
    for name in ["dispatch.rs", "worker.rs", "api_worker.rs"] {
        for source in ["\"modelId\"", "taskModel", "selectedModel", "\"models\"", "cli_args("] {
            assert!(!of(name).contains(source), "{name} looks at {source}");
        }
    }
    assert_eq!(of("api_worker.rs").matches("Told(").count(), 0, "a model for a request comes from `Told::by`");
    assert_eq!(of("api_worker.rs").matches("model: model.0,").count(), 1);
}
