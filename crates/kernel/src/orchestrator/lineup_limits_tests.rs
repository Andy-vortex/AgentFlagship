//! Positions narrow every list in one place (`Crew`): whom they refuse a task is on none, nobody steps in for them,
//! and while nothing is enforced nothing is different.

use super::tests::cli;
use super::*;
use crate::org::model::Draft;

/// An organization with a position for each of `members`, which allows everything but what its `change` says.
fn draft(enforced: bool, subtree: bool, members: &[(&str, Value, Option<&str>)]) -> Draft {
    let position = |i: usize, change: &Value| {
        let mut grants = json!({"canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
            "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
            "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null});
        let mut focus = json!([]);
        for (key, value) in change.as_object().unwrap() {
            if key == "focusRoles" { focus = value.clone() } else { grants[key] = value.clone() }
        }
        json!({"id": format!("pos_{i:016}"), "name": format!("职位{i}"), "rank": 5, "badge": "teal", "grants": grants,
            "duties": {"summary": "职责", "items": [], "focusRoles": focus, "tags": []}, "payMultiplierPct": 100, "sortOrder": i})
    };
    let positions: Vec<Value> = members.iter().enumerate().map(|(i, (_, change, _))| position(i, change)).collect();
    let seat = |(i, (id, _, to)): (usize, &(&str, Value, Option<&str>))| json!({"agentId": id, "positionId": format!("pos_{i:016}"), "departmentId": null, "reportsTo": to, "personalDuty": "", "limits": {}});
    let members: Vec<Value> = members.iter().enumerate().map(seat).collect();
    serde_json::from_value(json!({"enforced": enforced, "rules": {"subtreeDispatch": subtree, "reviewerOutranks": false},
        "positions": positions, "departments": [], "members": members}))
    .unwrap()
}

fn task(id: &str) -> Value {
    json!({"id": id, "title": format!("改 {id}"), "agentId": "codex", "role": "implement", "writeScope": [format!("{id}.txt")]})
}

/// Claude leads; `others` are there too. `way`: how every task comes.
fn crew(others: &[&str], org: Applied, way: Way) -> Crew {
    let mut agents = vec![cli("claude", Some("opus"))];
    agents.extend(others.iter().map(|id| cli(id, Some("gpt-5-mini"))));
    let ways = ["a", "b", "c"].map(|id| (id.to_string(), way)).to_vec();
    let positions = Positions { org, ways, ..Positions::default() };
    Crew {
        supervisor: "claude".into(),
        agents,
        providers: vec![],
        policy: Value::Object(routing::default_policy()),
        asked: None,
        positions,
    }
}

fn now(draft: &Draft) -> Applied {
    Applied::sample(None, Some(draft))
}

fn who(entries: &[Entry]) -> Vec<&str> {
    let mut all: Vec<&str> = entries.iter().map(|e| s(&e.shown, "agentId")).collect();
    all.sort_unstable();
    all
}

#[test]
fn whom_a_position_refuses_a_task_is_on_no_list_of_it() {
    let cases = [
        (json!({"canWrite": false}), Way::Named, "不允许接要改文件的任务"),
        (json!({"roles": ["design"]}), Way::Named, "不允许接这类任务"),
        (json!({"autoDispatch": false}), Way::Auto, "只接指名派给他的任务"),
        (json!({"advisable": false}), Way::Advice, "不参加派工建议"),
        (json!({"mentionable": false}), Way::Mention, "不接受用 @ 直接派活"),
        (json!({"mcpDispatchable": false}), Way::Mcp, "不接受主控通过工具直接派活"),
        (json!({"recoveryPickable": false}), Way::Recovery, "不允许接手中断的任务"),
        (json!({"writeScope": ["docs/"]}), Way::Named, "只允许改指定的文件夹"),
    ];
    for (change, way, words) in cases {
        let org = draft(true, false, &[("codex", change.clone(), None)]);
        let c = crew(&["codex", "gemini"], now(&org), way);
        let what = format!("{change} {way:?}");
        assert_eq!(who(&c.entries(&task("a"), None)), ["claude", "gemini"], "{what}");
        assert_eq!(who(&c.usable(&task("a"), None)), ["gemini"], "{what}");
        assert!(c.entries(&task("a"), Some("codex")).is_empty() && c.usable(&task("a"), Some("codex")).is_empty(), "{what}");
        let why = c.barred(&task("a"), Some("codex")).unwrap();
        assert!(why.starts_with("“CODEX”的职位“职位0”") && why.contains(words) && why.contains("设置 → 团队 → 组织架构"), "{what}: {why}");
        assert_eq!((c.barred(&task("a"), None), c.barred(&task("a"), Some("gemini"))), (None, None), "{what}: somebody may");
        // The list a run would keep, and the one it would go on with.
        let locks = json!({"a": "codex"}).as_object().unwrap().clone();
        assert_eq!(c.routes(&[task("a")], &locks), json!({"a": []}), "{what}");
        let agreed = json!([{"agentId": "codex", "targetKind": "cli", "modelId": "gpt-5-mini"}]);
        let run = json!({"tasks": [task("a")], "lockedAgentIds": {"a": "codex"}, "routes": {"a": agreed}});
        assert!(resumed(&c, &run)[0].1.entries.is_empty(), "{what}: what was agreed to does not wait for that");
    }
}

// P5 is for tasks nobody was named for; whom the user names gets it.
#[test]
fn a_member_who_only_takes_named_tasks_is_there_when_named() {
    let org = draft(true, false, &[("codex", json!({"autoDispatch": false}), None)]);
    assert_eq!(who(&crew(&["codex"], now(&org), Way::Named).usable(&task("a"), Some("codex"))), ["codex"]);
    // Nobody wrote down how it came: every way has to be open.
    let mut c = crew(&["codex"], now(&org), Way::Named);
    c.positions.ways.clear();
    assert!(c.usable(&task("a"), Some("codex")).is_empty());
}

#[test]
fn the_supervisor_does_not_step_in_for_members_who_may_not() {
    let no = json!({"autoDispatch": false});
    let org = draft(true, false, &[("codex", no.clone(), None), ("gemini", no.clone(), None)]);
    let c = crew(&["codex", "gemini"], now(&org), Way::Auto);
    assert!(c.entries(&task("a"), None).is_empty() && c.usable(&task("a"), None).is_empty(), "he is on the list");
    assert_eq!(
        c.barred(&task("a"), None).unwrap(),
        "“CODEX”的职位“职位0”只接指名派给他的任务，不参加自动派工；“GEMINI”的职位“职位1”只接指名派给他的任务，不参加自动派工。\
         可以在“设置 → 团队 → 组织架构”里改。主控不会自己顶上，也可以指定别的成员，或换一位主控。"
    );
    // Named by the user he does it.
    assert_eq!(who(&crew(&["codex"], now(&org), Way::Named).usable(&task("a"), Some("claude"))), ["claude"]);
    // Where no other member is there at all, he works as ever, if he may.
    assert_eq!(who(&crew(&[], now(&org), Way::Auto).usable(&task("a"), None)), ["claude"]);
    let him = draft(true, false, &[("claude", no, None)]);
    let c = crew(&[], now(&him), Way::Auto);
    assert!(c.usable(&task("a"), None).is_empty());
    assert!(!c.barred(&task("a"), None).unwrap().contains("主控不会自己顶上"));
}

// A session may name its supervisor as he was typed: he is no other member for that, and those below him are below him.
#[test]
fn a_supervisor_by_another_name_is_the_same_one() {
    let org = draft(true, true, &[("codex", json!({"autoDispatch": false}), Some("claude")), ("gemini", json!({}), Some("claude"))]);
    let mut c = crew(&["codex", "gemini"], now(&org), Way::Auto);
    c.supervisor = "Claude".into();
    assert_eq!(who(&c.usable(&task("a"), None)), ["gemini"]);
    let mut c = crew(&["codex"], now(&org), Way::Auto);
    c.supervisor = "Claude".into();
    assert!(c.usable(&task("a"), None).is_empty(), "he stepped in");
}

#[test]
fn only_those_below_the_supervisor_get_work_from_him() {
    let org = draft(true, true, &[("codex", json!({}), Some("claude")), ("gemini", json!({}), None)]);
    assert_eq!(who(&crew(&["codex", "gemini"], now(&org), Way::Auto).usable(&task("a"), None)), ["codex"]);
    // The user's own order is not bound by that.
    assert_eq!(who(&crew(&["codex", "gemini"], now(&org), Way::Mention).usable(&task("a"), Some("gemini"))), ["gemini"]);
}

// The user would wait for a member who cannot work now, but not for one who may not.
#[test]
fn nobody_waits_for_a_member_who_may_not() {
    let org = draft(true, false, &[("codex", json!({"canWrite": false}), None)]);
    for (org, waits) in [(Applied::default(), true), (now(&org), false)] {
        let mut c = crew(&["codex"], org, Way::Named);
        c.agents[1]["installed"] = json!(false);
        assert_eq!(c.entries(&task("a"), Some("codex")).iter().any(|e| e.shown["waits"] == true), waits);
    }
}

#[test]
fn a_member_who_has_had_all_its_tasks_gets_no_other() {
    let org = draft(true, false, &[("codex", json!({"maxTasksPerRun": 1}), None)]);
    let mut c = crew(&["codex", "gemini"], now(&org), Way::Auto);
    assert_eq!(who(&c.usable(&task("b"), None)), ["codex", "gemini"], "a card counts nothing yet");
    c.positions.attempts = vec![json!({"taskId": "a", "agentId": "codex", "exitCode": 1})];
    assert_eq!(who(&c.usable(&task("b"), None)), ["gemini"]);
    // One that failed is tried again by the same member: that is no other task.
    assert_eq!(who(&c.usable(&task("a"), None)), ["codex", "gemini"]);
}

// Loosened later, a run stays under what it began with; tightened, it is held to that at once.
#[test]
fn a_run_is_held_to_both_organizations() {
    let (open, closed) =
        (draft(true, false, &[("codex", json!({}), None)]), draft(true, false, &[("codex", json!({"autoDispatch": false}), None)]));
    for (start, now) in [(&closed, &open), (&open, &closed)] {
        let c = crew(&["codex"], Applied::sample(Some(start), Some(now)), Way::Auto);
        assert!(c.usable(&task("a"), None).is_empty());
    }
    let c = crew(&["codex"], Applied::sample(Some(&closed), Some(&open)), Way::Auto);
    assert!(c.barred(&task("a"), None).unwrap().contains("要重新发起才算数"));
}

// Taking over is a way of its own, whatever way the task came before.
#[test]
fn a_task_is_offered_to_those_who_may_take_over() {
    let org = draft(true, false, &[("codex", json!({"recoveryPickable": false}), None), ("gemini", json!({"autoDispatch": false}), None)]);
    let c = crew(&["codex", "gemini"], now(&org), Way::Auto);
    assert_eq!((who(&c.usable(&task("a"), None)), who(&c.takeover(&task("a"), None))), (vec!["codex"], vec!["gemini"]));
    let agreed = json!([{"agentId": "opencode", "targetKind": "cli", "modelId": "x"}]);
    let run = json!({"tasks": [task("a")], "routes": {"a": agreed}});
    assert_eq!(stuck(&c, &run, &task("a")).unwrap(), ["gemini"]);
}

/// Codex had `a` and gemini is the next one agreed to; `tried`: codex worked on it already.
fn left(tried: bool, lock: Option<&str>) -> Value {
    let place =
        |id: &str| json!({"agentId": id, "targetKind": "cli", "agentName": id.to_uppercase(), "modelId": "gpt-5-mini", "tier": "cheap"});
    let attempts = if tried { json!([{"taskId": "a", "agentId": "codex", "exitCode": 1}]) } else { json!([]) };
    json!({"tasks": [task("a")], "routes": {"a": [place("codex"), place("gemini")]}, "attempts": attempts,
        "lockedAgentIds": lock.map_or(json!({}), |l| json!({"a": l}))})
}

// Ruling 1.4(c): going on, whoever takes the place of the one who had the task takes it over (P9), the next one of the list
// too; who had it is asked as the task came to him.
#[test]
fn a_run_goes_on_with_others_only_as_with_somebody_who_takes_over() {
    let (p5, p9) = (json!({"autoDispatch": false}), json!({"recoveryPickable": false}));
    let open = json!({});
    // The limits of codex and of gemini, whether codex is there, and who goes on; the last says whether that is taking over.
    let cases: [(&Value, &Value, bool, &[&str], bool); 8] = [
        (&open, &open, true, &["codex", "gemini"], false),
        (&p9, &open, true, &["codex", "gemini"], false),
        (&open, &p9, true, &["codex"], false),
        (&open, &p5, true, &["codex"], false),
        (&p5, &open, true, &["gemini"], true),
        (&p5, &p5, true, &["gemini"], true),
        (&open, &p5, false, &["gemini"], true),
        (&open, &p9, false, &[], false),
    ];
    for tried in [false, true] {
        for (codex, gemini, there, goes_on, over) in cases {
            let org = draft(true, false, &[("codex", codex.clone(), None), ("gemini", gemini.clone(), None), ("claude", p9.clone(), None)]);
            let c = crew(if there { &["codex", "gemini"] } else { &["gemini"] }, now(&org), Way::Auto);
            let run = left(tried, None);
            let lists = resumed(&c, &run);
            let who: Vec<&str> = lists[0].1.entries.iter().map(|e| s(e, "agentId")).collect();
            let what = format!("{codex} {gemini} {there} {tried}");
            assert_eq!(who, goes_on, "{what}");
            assert_eq!(handed_over(&c, &run, &lists), if over { vec!["a"] } else { vec![] }, "{what}");
            let why = halted(&c, &run, &task("a"));
            assert_eq!(why.as_ref().map(|w| w.contains("不允许接手中断的任务")), goes_on.is_empty().then_some(true), "{what}: {why:?}");
        }
    }
    // The one the user named is not replaced, and is asked as he was named.
    let org = draft(true, false, &[("codex", p9.clone(), None)]);
    let c = crew(&["codex", "gemini"], now(&org), Way::Named);
    let run = left(true, Some("codex"));
    let lists = resumed(&c, &run);
    assert_eq!((lists[0].1.entries.len(), handed_over(&c, &run, &lists)), (1, vec![]));
}

// While nothing is enforced the same run goes on as before, and nothing is written down.
#[test]
fn while_nothing_is_enforced_a_run_goes_on_as_before() {
    let shut = json!({"canWrite": false, "autoDispatch": false, "recoveryPickable": false});
    let org = draft(false, true, &[("codex", shut.clone(), None), ("gemini", shut, None)]);
    for others in [&["codex", "gemini"][..], &["gemini"], &[]] {
        for lock in [None, Some("codex")] {
            let (was, is) = (crew(others, Applied::default(), Way::Auto), crew(others, now(&org), Way::Auto));
            let run = left(true, lock);
            let text = |c: &Crew| resumed(c, &run).iter().map(|(id, n)| format!("{id} {} {:?}", n.changed, n.entries)).collect::<Vec<_>>();
            assert_eq!(text(&is), text(&was));
            assert_eq!((handed_over(&is, &run, &resumed(&is, &run)), halted(&is, &run, &task("a"))), (vec![], None));
        }
    }
}

// Whom positions keep from taking over is still found where nobody else could, for the card to name them.
#[test]
fn where_nobody_may_take_over_those_who_could_are_named() {
    let org =
        draft(true, false, &[("codex", json!({"recoveryPickable": false}), None), ("claude", json!({"recoveryPickable": false}), None)]);
    let c = crew(&["codex"], now(&org), Way::Auto);
    let agreed = json!([{"agentId": "opencode", "targetKind": "cli", "modelId": "x"}]);
    let run = json!({"tasks": [task("a")], "routes": {"a": agreed}});
    assert_eq!(stuck(&c, &run, &task("a")).unwrap(), ["codex"]);
    assert!(c.against_member(&task("a"), "codex", Way::Recovery).unwrap().contains("不允许接手中断的任务"));
}

// What the position says a member is good at comes before its label, and only orders those who may.
#[test]
fn what_a_member_is_good_at_says_the_position() {
    let first = |org: Applied| {
        let mut c = crew(&["codex", "gemini", "opencode"], org, Way::Auto);
        c.policy["enabled"] = json!(false);
        c.agents[2]["roleTag"] = json!("全栈开发");
        s(&c.entries(&task("a"), None)[0].shown, "agentId").to_string()
    };
    assert_eq!(first(Applied::default()), "gemini", "the label, as ever");
    let org =
        draft(true, false, &[("opencode", json!({"focusRoles": ["implement"]}), None), ("gemini", json!({"focusRoles": ["docs"]}), None)]);
    assert_eq!(first(now(&org)), "opencode");
    let refused = json!({"focusRoles": ["implement"], "autoDispatch": false});
    let org = draft(true, false, &[("opencode", refused, None), ("gemini", json!({"focusRoles": ["docs"]}), None)]);
    assert_eq!(first(now(&org)), "codex", "nobody is good at it who may: the one of the plan");
}

#[test]
fn a_plan_is_told_all_of_it_at_once() {
    let org = draft(true, false, &[("codex", json!({"canWrite": false}), None), ("gemini", json!({"maxTasksPerRun": 1}), None)]);
    let mut c = crew(&["codex", "gemini"], now(&org), Way::Named);
    let tasks = [task("a"), task("b"), task("c")];
    let limits = c.limits(&tasks, json!({"a": "codex", "b": "gemini", "c": "gemini"}).as_object().unwrap());
    let of = |i: usize, key: &str| limits.refused[i][key].as_str().unwrap().to_string();
    assert_eq!((limits.refused.len(), limits.nobody.len()), (2, 0));
    assert_eq!((of(0, "taskId"), of(0, "rule"), of(1, "taskId"), of(1, "rule")), ("a".into(), "P3".into(), "c".into(), "P12".into()));
    let said = limits.message(&tasks);
    assert!(said.contains("“改 a”：“CODEX”的职位") && said.contains("“改 c”：“GEMINI”的职位") && !said.contains("改 b"), "{said}");
    // A task without a name for it, which everybody is kept from.
    c.positions.ways = vec![("a".into(), Way::Named), ("b".into(), Way::Auto)];
    c.agents.pop();
    let limits = c.limits(&tasks[..2], json!({"a": "codex"}).as_object().unwrap());
    assert_eq!((limits.refused.len(), limits.nobody.len(), &limits.nobody[0].0), (1, 1, &"b".to_string()));
}

// It cannot be read what they allow: nobody may, and nobody steps in.
#[test]
fn what_cannot_be_read_allows_nothing() {
    let mut c = crew(&["codex"], Applied::default(), Way::Named);
    c.positions = Positions::unread(&ApiError::internal("no such column"));
    assert!(c.positions.in_force() && c.entries(&task("a"), None).is_empty() && c.entries(&task("a"), Some("codex")).is_empty());
    assert!(c.takeover(&task("a"), Some("codex")).is_empty());
    let why = c.barred(&task("a"), None).unwrap();
    assert!(why.contains("读不到组织架构里的职位限制") && !why.contains("no such column"), "{why}");
    assert_eq!(c.limits(&[task("a")], &Map::new()).nobody.len(), 1);
}

// With nothing enforced, positions that would refuse everybody everything change not a byte.
#[test]
fn while_nothing_is_enforced_every_list_is_what_it_was() {
    let shut = json!({"canWrite": false, "roles": [], "autoDispatch": false, "recoveryPickable": false, "maxTasksPerRun": 1, "focusRoles": ["docs"]});
    let org = draft(false, true, &[("codex", shut.clone(), None), ("gemini", shut.clone(), None), ("claude", shut, None)]);
    for lock in [None, Some("codex"), Some("claude"), Some("nobody")] {
        let was = crew(&["codex", "gemini"], Applied::default(), Way::Auto);
        let mut is = crew(&["codex", "gemini"], now(&org), Way::Auto);
        is.positions.attempts = vec![json!({"taskId": "b", "agentId": "codex"})];
        let text = |e: Vec<Entry>| e.iter().map(|e| format!("{} {}", e.shown, e.route)).collect::<Vec<_>>();
        assert_eq!(text(is.entries(&task("a"), lock)), text(was.entries(&task("a"), lock)));
        assert_eq!(text(is.usable(&task("a"), lock)), text(was.usable(&task("a"), lock)));
        assert_eq!(text(is.takeover(&task("a"), lock)), text(was.usable(&task("a"), lock)));
        assert_eq!((is.barred(&task("a"), lock), is.positions.agreed()), (None, Value::Null));
        assert!(!is.positions.in_force() && is.limits(&[task("a")], &Map::new()).is_empty());
    }
}

// Nor is a supervisor known by another name while nothing is enforced: he is one more member then, as he was before there
// were positions.
#[test]
fn while_nothing_is_enforced_a_supervisor_by_another_name_is_who_he_was() {
    let shut = json!({"canWrite": false, "autoDispatch": false});
    for org in [Applied::default(), now(&draft(false, true, &[("codex", shut.clone(), None), ("claude", shut, None)]))] {
        let mut c = crew(&["codex"], org, Way::Auto);
        assert_eq!(who(&c.usable(&task("a"), None)), ["codex"], "by his id");
        c.supervisor = "Claude".into();
        assert_eq!(who(&c.usable(&task("a"), None)), ["claude", "codex"]);
        assert!(c.entries(&task("a"), None).iter().all(|e| e.shown["onlyAlone"].is_null()));
    }
}
