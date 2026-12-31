use serde_json::{Map, Value, json};

use super::effective::{Applied, Code, Company, Effective, RUN_KEY, Rule, Way, draft_in_force, of_run, read_in_force, stamp, tasks_taken};
use super::model::{Draft, TaskRole};
use super::unreadable::REFUSED;
use super::{model, store, unreadable};
use crate::orchestrator::exit_confirm::test_state;

const WAYS: [Way; 6] = Way::KNOWN;

fn grants() -> Value {
    json!({ "canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
            "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": true, "recoveryPickable": true,
            "writeScope": [], "timeLimitSecs": null, "maxTasksPerRun": null, "maxAttempts": null })
}

/// A position `p<rank>` with everything allowed but `change`.
pub(super) fn position(rank: i64, change: Value) -> Value {
    let mut grants = grants();
    grants.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    json!({ "id": format!("p{rank}"), "name": format!("职位{rank}"), "rank": rank, "badge": "teal", "grants": grants,
            "duties": { "summary": "职责", "items": [], "focusRoles": [], "tags": [] }, "payMultiplierPct": 100, "sortOrder": rank })
}

pub(super) fn seat(id: &str, position: Option<&str>, to: Option<&str>) -> Value {
    json!({ "agentId": id, "positionId": position, "departmentId": null, "reportsTo": to, "personalDuty": "", "limits": {} })
}

/// An enforced organization with neither G1 nor G2.
pub(super) fn org(positions: Value, members: Value) -> Draft {
    serde_json::from_value(json!({ "enforced": true, "rules": { "subtreeDispatch": false, "reviewerOutranks": false },
        "positions": positions, "departments": [], "members": members }))
    .unwrap()
}

pub(super) fn now(draft: &Draft) -> Applied {
    Applied::sample(None, Some(draft))
}

pub(super) fn task(role: Option<&str>, scope: Option<&[&str]>) -> Value {
    let mut task = json!({ "id": "t1" });
    if let Some(role) = role {
        task["role"] = json!(role);
    }
    if let Some(scope) = scope {
        task["writeScope"] = json!(scope);
    }
    task
}

pub(super) fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// Nothing is asked of `agent` that today's kernel does not ask, and no value it gives changes.
pub(super) fn assert_unrestricted(applied: &Applied, agent: &str) {
    assert_eq!(applied.effective(agent), Effective::unrestricted());
    assert_eq!(applied.may_supervise(agent), Ok(()));
    assert_eq!(applied.may_review(agent, &["claude", "codex", agent]), Ok(()));
    assert!(applied.may_plan_for("claude", agent));
    assert_eq!(applied.good_at(agent, "docs"), None);
    for way in WAYS.into_iter().chain([Way::Unknown]) {
        for role in [None, Some("design"), Some("implement"), Some("verify"), Some("docs"), Some("other")] {
            for scope in [None, Some(&[] as &[&str]), Some(&["src/a.rs", ".//x"])] {
                assert_eq!(applied.may_take(agent, &task(role, scope), way, "claude", 99), Ok(()));
            }
        }
    }
    for scope in [None, Some(vec![]), Some(strings(&["src/", "./docs\\x/", "../up"]))] {
        assert_eq!(applied.delivery_scope(agent, scope.clone()), scope, "handed back as it came");
    }
    for value in [-1, 0, 1, 1800, i64::MAX] {
        assert_eq!((applied.time_limit(agent, value), applied.attempt_limit(agent, value)), (value, value));
    }
}

// R3a: off = as today. Whatever is stored, with the switch off there is no company: every question
// lets pass, every value comes back as it went in, and the run record keeps its bytes.
#[test]
fn the_switch_off_changes_nothing() {
    let none = json!({ "canSupervise": false, "canReview": false, "canWrite": false, "roles": [], "autoDispatch": false, "advisable": false,
        "mentionable": false, "mcpDispatchable": false, "recoveryPickable": false, "writeScope": ["x/"], "timeLimitSecs": 60,
        "maxTasksPerRun": 1, "maxAttempts": 1 });
    let mut draft = org(json!([position(9, none)]), json!([seat("claude", Some("p9"), None), seat("codex", Some("p9"), Some("claude"))]));
    draft.positions[0].duties.focus_roles = vec![TaskRole::Docs];
    draft.members[1].limits = serde_json::from_value(json!({ "writeScope": ["y/"], "timeLimitSecs": 60, "maxTasksPerRun": 1 })).unwrap();
    draft.rules = model::Rules { subtree_dispatch: true, reviewer_outranks: true };
    assert!(now(&draft).may_supervise("claude").is_err(), "the case restricts when it is on");
    draft.enforced = false;
    assert_eq!(Company::of(&draft), None);
    for applied in [Applied::default(), now(&draft), Applied::sample(Some(&draft), Some(&draft))] {
        assert!(!applied.in_force());
        for agent in ["claude", "codex", "nobody", ""] {
            assert_unrestricted(&applied, agent);
        }
        let mut run: Map<String, Value> = serde_json::from_value(json!({ "sessionId": "s", "tasks": [task(None, None)], "z": 1 })).unwrap();
        let before = serde_json::to_string(&run).unwrap();
        stamp(&mut run, applied.company());
        assert_eq!(serde_json::to_string(&run).unwrap(), before);
    }
}

// R3a: on, a member without a position (no row, an empty row) is not restricted while the two rules are off.
#[test]
fn a_member_without_a_position_is_not_restricted() {
    let tight = position(5, json!({ "canSupervise": false, "roles": [], "writeScope": ["x/"] }));
    let draft = org(json!([tight]), json!([seat("codex", Some("p5"), None), seat("free", None, Some("codex"))]));
    let applied = now(&draft);
    assert!(applied.in_force() && applied.may_supervise("codex").is_err());
    for agent in ["free", "unknown", "~user"] {
        assert_unrestricted(&applied, agent);
    }
}

// ORG-K: a position that is not there forbade something nobody knows any more. So its holder may do nothing,
// by no way, his rank is above nobody's and nobody's above his, and the sentence says what is the matter.
#[test]
fn a_member_whose_position_is_gone_may_do_nothing() {
    let mut draft = org(
        json!([position(1, json!({})), position(5, json!({}))]),
        json!([seat("boss", Some("p1"), None), seat("lost", Some("p7"), Some("boss")), seat("codex", Some("p5"), Some("boss"))]),
    );
    let applied = now(&draft);
    assert!(applied.may_supervise("lost").is_err() && applied.may_review("lost", &["codex"]).is_err());
    assert!(!applied.may_plan_for("boss", "lost") && applied.may_plan_for("boss", "codex"));
    for way in WAYS.into_iter().chain([Way::Unknown]) {
        for job in [task(None, None), task(Some("verify"), Some(&[])), task(Some("implement"), Some(&["src/"]))] {
            assert!(applied.may_take("lost", &job, way, "boss", 0).is_err(), "{way:?} {job}");
        }
    }
    let e = applied.effective("lost");
    assert_eq!(e, shut_out());
    assert!(!e.can_supervise && !e.can_review && !e.can_write && e.roles.is_empty() && !e.allows_skill("a") && !e.allows_tool("x"));
    assert_eq!(applied.delivery_scope("lost", None), Some(vec![]));
    let told = "“小码”的职位在组织架构里找不到了，不知道它允许什么，所以没有放行。可以在“设置 → 团队 → 组织架构”里改。";
    assert_eq!(applied.may_supervise("lost").unwrap_err().message("小码"), told);
    assert_eq!(applied.may_supervise("lost").unwrap_err().position_id, None);
    let skill = applied.skill_refusal("lost", "小码", ("a", "甲")).unwrap();
    assert!(skill.contains("找不到了") && skill.contains("技能“甲”"), "{skill}");

    assert_eq!(applied.may_review("boss", &["lost"]), Ok(()), "ranks do not count");
    draft.rules.reviewer_outranks = true;
    let applied = now(&draft);
    assert_eq!(applied.may_review("boss", &["codex"]), Ok(()));
    let refusal = applied.may_review("boss", &["codex", "lost"]).unwrap_err();
    assert_eq!((refusal.code, refusal.rule), (Code::ReviewRank, Rule::G2));
    assert!(refusal.message("老板").contains("有人的职位在组织架构里找不到了"), "{}", refusal.message("老板"));
    let named = applied.may_review("boss", &["lost", "codex", "lost"]).unwrap_err().naming(|id| format!("成员 {id}"));
    assert_eq!(
        named.message("老板"),
        "这一轮干活的人里，有人的职位在组织架构里找不到了（“成员 lost”），比不出职级，不能由“老板”复核。可以在“设置 → 团队 → 组织架构”里改。"
    );
    let level = applied.may_review("codex", &["boss"]).unwrap_err();
    assert!(level.message("小码").contains("职级没有高过"), "{}", level.message("小码"));

    // Off, it says nothing, as everything else.
    draft.enforced = false;
    assert_unrestricted(&now(&draft), "lost");
}

// R3a: each permission closes its own way and no other.
#[test]
fn each_permission_refuses_its_own_way_only() {
    let refused = |change: Value, task: Value| -> Vec<(Way, Rule)> {
        let applied = now(&org(json!([position(5, change)]), json!([seat("codex", Some("p5"), None)])));
        WAYS.iter().filter_map(|way| Some((*way, applied.may_take("codex", &task, *way, "claude", 0).err()?.rule))).collect()
    };
    let write = || task(Some("implement"), Some(&["src/"]));
    for (key, way, rule) in [
        ("autoDispatch", Way::Auto, Rule::P5),
        ("advisable", Way::Advice, Rule::P6),
        ("mentionable", Way::Mention, Rule::P7),
        ("mcpDispatchable", Way::Mcp, Rule::P8),
        ("recoveryPickable", Way::Recovery, Rule::P9),
    ] {
        assert_eq!(refused(json!({ key: false }), write()), [(way, rule)], "{key}");
    }
    let all = |rule: Rule| WAYS.map(|way| (way, rule)).to_vec();

    // P3: the tasks that write, by their role or by naming files.
    let reader = json!({ "canWrite": false });
    for writes in
        [write(), task(Some("implement"), None), task(Some("docs"), None), task(Some("verify"), Some(&["t.txt"])), task(None, Some(&["a"]))]
    {
        assert_eq!(refused(reader.clone(), writes.clone()), all(Rule::P3), "{writes}");
    }
    for reads in [task(Some("design"), None), task(Some("verify"), Some(&[])), task(None, None)] {
        assert_eq!(refused(reader.clone(), reads.clone()), [], "{reads}");
    }

    // P4: the kinds listed; a task without a kind only for a member who takes none at all.
    let some = json!({ "roles": ["verify", "docs"] });
    for (role, open) in [("design", false), ("implement", false), ("verify", true), ("docs", true)] {
        assert_eq!(refused(some.clone(), task(Some(role), None)), if open { vec![] } else { all(Rule::P4) }, "{role}");
    }
    assert_eq!(refused(some, task(None, None)), []);
    assert_eq!(refused(json!({ "roles": [] }), task(None, None)), all(Rule::P4));

    // Leading and reviewing.
    for (change, supervise, review) in [
        (json!({}), None, None),
        (json!({ "canReview": false }), None, Some((Code::ReviewNotPermitted, Rule::P2))),
        (json!({ "canSupervise": false }), Some((Code::SupervisorNotPermitted, Rule::P1)), Some((Code::ReviewNotPermitted, Rule::P1))),
    ] {
        let applied = now(&org(json!([position(5, change)]), json!([seat("claude", Some("p5"), None)])));
        let short = |r: Result<(), super::effective::Refusal>| r.err().map(|r| (r.code, r.rule));
        assert_eq!((short(applied.may_supervise("claude")), short(applied.may_review("claude", &["codex"]))), (supervise, review));
    }
}

// R3a: P10. A task must lie wholly in what is allowed, compared by whole folder names; the delivery is
// checked against what lies in both, and nothing in common is "nothing", not "no limit".
#[test]
fn the_write_scope_only_narrows() {
    let applied = |position_scope: &[&str], own: Option<&[&str]>| {
        let mut draft = org(json!([position(5, json!({ "writeScope": position_scope }))]), json!([seat("codex", Some("p5"), None)]));
        draft.members[0].limits.write_scope = own.map(strings);
        now(&draft)
    };
    type Scope<'a> = Option<&'a [&'a str]>;
    // The position's folders, the member's own, the task's, whether it may take it, the delivery's.
    let cases: [(&[&str], Scope, Scope, bool, Scope); 14] = [
        (&[], None, Some(&["src/"]), true, Some(&["src/"])),
        (&["src/"], None, None, true, Some(&["src"])),
        (&["src/"], None, Some(&["src/ui/a.ts", "./src/ui"]), true, Some(&["src/ui/a.ts", "src/ui"])),
        (&["src/"], None, Some(&["src"]), true, Some(&["src"])),
        (&["src/", "src/ui/"], None, Some(&["src"]), true, Some(&["src", "src/ui"])),
        (&["src/"], None, Some(&["src2/a.ts"]), false, Some(&[])),
        (&["src/ui/"], None, Some(&["src/"]), false, Some(&["src/ui"])),
        (&["src/"], None, Some(&["src/a", "docs/b"]), false, Some(&["src/a"])),
        (&["src/"], None, Some(&["src/../docs"]), false, Some(&[])),
        (&["src/"], None, Some(&[]), true, Some(&[])),
        (&["src/"], Some(&["src/ui/"]), Some(&["src/ui/x"]), true, Some(&["src/ui/x"])),
        (&["src/"], Some(&["docs/"]), None, true, Some(&[])),
        (&["src/"], Some(&["docs/"]), Some(&["docs/x"]), false, Some(&[])),
        // Edited by hand: what is no folder allows nothing.
        (&[""], None, Some(&["src/x"]), false, Some(&[])),
    ];
    for (i, (position, own, scope, open, delivered)) in cases.into_iter().enumerate() {
        let applied = applied(position, own);
        let taken = applied.may_take("codex", &task(Some("implement"), scope), Way::Auto, "claude", 0);
        assert_eq!(taken.err().map(|r| r.rule), (!open).then_some(Rule::P10), "{i}");
        assert_eq!(applied.delivery_scope("codex", scope.map(strings)), delivered.map(strings), "{i}");
    }
    // The member's own list, empty (a write refuses it): nothing, not "no limit".
    let none = applied(&["src/"], Some(&[]));
    let taken = none.may_take("codex", &task(Some("implement"), Some(&["src/a"])), Way::Named, "claude", 0);
    assert_eq!((taken.map_err(|r| r.rule), none.delivery_scope("codex", None)), (Err(Rule::P10), Some(vec![])));
    let own = applied(&[], Some(&[]));
    assert_eq!((own.effective("codex").write_scope, own.delivery_scope("codex", Some(strings(&["a"])))), (Some(vec![]), Some(vec![])));
    // Edited by hand: only what a write would take is told as a folder at all.
    let mixed = applied(&["", "/", "../", "src", "a\\", "C:/", "docs/"], None);
    assert_eq!(mixed.effective("codex").write_scope, Some(strings(&["docs/"])));
    // P3 off: no file, also when the task names no scope.
    let reader =
        now(&org(json!([position(5, json!({ "canWrite": false, "writeScope": ["src/"] }))]), json!([seat("codex", Some("p5"), None)])));
    assert_eq!(
        (reader.delivery_scope("codex", None), reader.delivery_scope("codex", Some(strings(&["src/a"])))),
        (Some(vec![]), Some(vec![]))
    );
}

// R3a acceptance: a task whose files or kind cannot be read passes no limit on them.
#[test]
fn a_task_that_cannot_be_read_is_refused() {
    let applied = |change: Value| now(&org(json!([position(5, change)]), json!([seat("codex", Some("p5"), None)])));
    let rule = |applied: &Applied, task: &Value| applied.may_take("codex", task, Way::Named, "claude", 0).err().map(|r| r.rule);
    let (folder, reader) = (applied(json!({ "writeScope": ["src/"] })), applied(json!({ "canWrite": false })));
    for scope in [json!("src/a"), json!([1]), json!(["src/a", null]), json!([["src/a"]]), json!({ "0": "src/a" }), json!(true), json!(0)] {
        let odd = json!({ "id": "t", "role": "verify", "writeScope": scope });
        assert_eq!((rule(&folder, &odd), rule(&reader, &odd)), (Some(Rule::P10), Some(Rule::P3)), "{odd}");
    }
    let some = applied(json!({ "roles": ["design", "verify", "docs"] }));
    for role in [json!("Implement"), json!("other"), json!(""), json!(1), json!(["docs"])] {
        let odd = json!({ "id": "t", "role": role });
        assert_eq!((rule(&some, &odd), rule(&reader, &odd)), (Some(Rule::P4), Some(Rule::P3)), "{odd}");
        assert_eq!(rule(&folder, &odd), None, "nothing is said about kinds");
    }
    for plain in [json!({ "id": "t" }), json!({ "id": "t", "role": null, "writeScope": null })] {
        assert_eq!((rule(&folder, &plain), rule(&reader, &plain), rule(&some, &plain)), (None, None, None), "{plain}");
    }
}

// R3a: P11 to P13 make a number smaller and never larger; 0 of the global time limit is "no limit".
#[test]
fn numbers_only_get_smaller() {
    let applied = |time: Value, tasks: Value, attempts: Value, own: Value| {
        let change = json!({ "timeLimitSecs": time, "maxTasksPerRun": tasks, "maxAttempts": attempts });
        let mut draft = org(json!([position(5, change)]), json!([seat("codex", Some("p5"), None)]));
        draft.members[0].limits = serde_json::from_value(own).unwrap();
        now(&draft)
    };
    let time = |time: Value, own: Value, global: i64| applied(time, json!(null), json!(null), own).time_limit("codex", global);
    assert_eq!(time(json!(900), json!({}), 1800), 900);
    assert_eq!(time(json!(900), json!({}), 600), 600);
    assert_eq!(time(json!(900), json!({}), 0), 900);
    assert_eq!(time(json!(900), json!({ "timeLimitSecs": 300 }), 1800), 300);
    assert_eq!(time(json!(300), json!({ "timeLimitSecs": 900 }), 1800), 300);
    assert_eq!(time(json!(null), json!({ "timeLimitSecs": 900 }), 1800), 900);
    // Edited by hand: 0 must not become "no limit".
    assert_eq!(time(json!(0), json!({}), 1800), model::TIME_LIMIT_SECS.0);

    let attempts = |own: Value, limit: i64| applied(json!(null), json!(null), own, json!({})).attempt_limit("codex", limit);
    assert_eq!((attempts(json!(2), 6), attempts(json!(5), 3), attempts(json!(null), 6)), (2, 3, 6));

    let full = |tasks: Value, own: Value, taken: usize| {
        let result = applied(json!(null), tasks, json!(null), own).may_take("codex", &task(None, None), Way::Named, "claude", taken);
        result.err().map(|r| r.rule)
    };
    assert_eq!((full(json!(2), json!({}), 1), full(json!(2), json!({}), 2)), (None, Some(Rule::P12)));
    assert_eq!(
        (full(json!(3), json!({ "maxTasksPerRun": 1 }), 0), full(json!(3), json!({ "maxTasksPerRun": 1 }), 1)),
        (None, Some(Rule::P12))
    );
}

// R3a: P12 counts tasks, not attempts, and not the task asked about; in a plan, a refused task takes
// no place.
#[test]
fn a_run_counts_the_tasks_a_member_took() {
    let attempts = [("codex", "a"), ("codex", "a"), ("codex", "b"), ("kimi", "c"), ("codex", "t1")]
        .map(|(agent, task)| json!({ "agentId": agent, "taskId": task }));
    assert_eq!(
        (tasks_taken(&attempts, "codex", "t1"), tasks_taken(&attempts, "codex", "new"), tasks_taken(&attempts, "none", "a")),
        (2, 3, 0)
    );

    let applied =
        now(&org(json!([position(5, json!({ "maxTasksPerRun": 1, "roles": ["docs"] }))]), json!([seat("codex", Some("p5"), None)])));
    let plan = [("a", "verify"), ("b", "docs"), ("c", "docs"), ("d", "docs")].map(|(id, role)| json!({ "id": id, "role": role }));
    let named = Way::Named;
    let assigned = [(&plan[0], "codex", named), (&plan[1], "codex", named), (&plan[2], "kimi", named), (&plan[3], "codex", named)];
    let refused = applied.refused_assignments(&assigned, "claude");
    assert_eq!(refused.iter().map(|(id, r)| (id.as_str(), r.rule)).collect::<Vec<_>>(), [("a", Rule::P4), ("d", Rule::P12)]);
}

// R3a: G2. 1 is the highest rank; the reviewer has to be above everybody, level is not above, and no
// position is the lowest rank.
#[test]
fn a_reviewer_ranks_above_everybody_who_worked() {
    let positions = json!([position(2, json!({})), position(4, json!({})), position(9, json!({}))]);
    let members = json!([
        seat("two", Some("p2"), None),
        seat("zwei", Some("p2"), None),
        seat("four", Some("p4"), None),
        seat("nine", Some("p9"), None)
    ]);
    let mut draft = org(positions, members);
    let cases: [(&str, &[&str], bool); 12] = [
        ("two", &["four"], true),
        ("two", &["four", "nine", "free"], true),
        ("four", &["two"], false),
        ("two", &["zwei"], false),
        ("two", &["four", "zwei"], false),
        // Wherever the one who is not below stands, and when nobody is said to have worked.
        ("two", &["zwei", "four"], false),
        ("two", &["four", "zwei", "nine"], false),
        ("two", &[], false),
        ("four", &["free"], true),
        ("nine", &["free"], false),
        ("free", &["nine"], false),
        ("free", &["other"], false),
    ];
    for (reviewer, executors, _) in cases {
        assert_eq!(now(&draft).may_review(reviewer, executors), Ok(()), "the rule is off");
    }
    draft.rules.reviewer_outranks = true;
    for (reviewer, executors, open) in cases {
        let refused = now(&draft).may_review(reviewer, executors).err().map(|r| (r.code, r.rule));
        assert_eq!(refused, (!open).then_some((Code::ReviewRank, Rule::G2)), "{reviewer} {executors:?}");
    }
}

// R3a: G1. Work goes to whoever is below the supervisor, however far, not to itself and not to others;
// the user's own `@` is not the supervisor's order.
#[test]
fn work_goes_down_the_reporting_line() {
    let members = json!([
        seat("lead", None, Some("~user")),
        seat("mid", None, Some("lead")),
        seat("low", None, Some("mid")),
        seat("side", None, Some("~user")),
        seat("lost", None, Some("gone"))
    ]);
    let mut draft = org(json!([]), members);
    assert!(now(&draft).may_plan_for("lead", "side"), "the rule is off");
    draft.rules.subtree_dispatch = true;
    let applied = now(&draft);
    for (leader, agent, open) in [
        ("lead", "mid", true),
        ("lead", "low", true),
        ("mid", "low", true),
        ("gone", "lost", true),
        ("lead", "lead", false),
        ("mid", "lead", false),
        ("lead", "side", false),
        ("lead", "lost", false),
        ("lead", "unknown", false),
    ] {
        assert_eq!(applied.may_plan_for(leader, agent), open, "{leader} {agent}");
        for way in WAYS {
            let refused = applied.may_take(agent, &task(None, None), way, leader, 0).err().map(|r| r.rule);
            assert_eq!(refused, (!open && way != Way::Mention).then_some(Rule::G1), "{leader} {agent}");
        }
    }
}

/// Small numbers that differ from step to step and are the same on every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// An organization `Draft::check` might refuse: circles, superiors and positions that are not there.
fn wild(dice: &mut Dice, count: usize) -> Draft {
    let mut positions = Vec::new();
    for rank in 1..=4 {
        let mut change = Map::new();
        for key in
            ["canSupervise", "canReview", "canWrite", "autoDispatch", "advisable", "mentionable", "mcpDispatchable", "recoveryPickable"]
        {
            change.insert(key.into(), json!(dice.below(3) > 0));
        }
        let scopes = [json!([]), json!(["src/"]), json!(["src/ui/", "docs/"])];
        change.insert("writeScope".into(), scopes[dice.below(3) as usize].clone());
        change.insert("timeLimitSecs".into(), if dice.below(2) == 0 { json!(null) } else { json!(60 + dice.below(5000)) });
        change.insert("maxAttempts".into(), if dice.below(2) == 0 { json!(null) } else { json!(1 + dice.below(6)) });
        positions.push(position(rank, Value::Object(change)));
    }
    let members: Vec<Value> = (0..count)
        .map(|i| {
            let held = match dice.below(6) {
                0 => None,
                n => Some(format!("p{n}")), // p5 does not exist
            };
            let to = match dice.below(8) {
                0 => None,
                1 => Some("~user".to_string()),
                2 => Some("gone".to_string()),
                _ => Some(format!("m{}", dice.below(count as u64))),
            };
            let mut seat = seat(&format!("m{i}"), held.as_deref(), to.as_deref());
            if dice.below(3) == 0 {
                seat["limits"] = json!({ "writeScope": ["docs/"], "timeLimitSecs": 60 + dice.below(5000), "maxTasksPerRun": 1 });
            }
            seat
        })
        .collect();
    let mut draft = org(json!(positions), json!(members));
    draft.rules = model::Rules { subtree_dispatch: dice.below(2) == 0, reviewer_outranks: dice.below(2) == 0 };
    draft
}

// R3a: a run is held to both organizations: what one refuses is refused, what both allow is allowed,
// and no number or scope is wider than under either. On organizations of any shape, circles included.
#[test]
fn start_and_now_both_have_to_allow() {
    let mut dice = Dice(7);
    let (mut open, mut shut) = (0, 0);
    for _ in 0..150 {
        let (a, b) = (wild(&mut dice, 12), wild(&mut dice, 12));
        let (both, only_a, only_b) = (Applied::sample(Some(&a), Some(&b)), now(&a), now(&b));
        for i in 0..13 {
            let (agent, leader) = (format!("m{i}"), format!("m{}", dice.below(12)));
            let job = task(
                [None, Some("verify"), Some("docs")][dice.below(3) as usize],
                [None, Some(&["docs/a"] as &[&str])][dice.below(2) as usize],
            );
            let taken = dice.below(2) as usize;
            for way in WAYS {
                let ask = |applied: &Applied| applied.may_take(&agent, &job, way, &leader, taken).is_ok();
                assert_eq!(ask(&both), ask(&only_a) && ask(&only_b));
                if ask(&both) { open += 1 } else { shut += 1 }
            }
            let review = |applied: &Applied| applied.may_review(&leader, &[&agent]).is_ok();
            assert_eq!(review(&both), review(&only_a) && review(&only_b));
            let supervise = |applied: &Applied| applied.may_supervise(&agent).is_ok();
            assert_eq!(supervise(&both), supervise(&only_a) && supervise(&only_b));
            let plan = |applied: &Applied| applied.may_plan_for(&leader, &agent);
            assert_eq!(plan(&both), plan(&only_a) && plan(&only_b));
            assert_eq!(both.time_limit(&agent, 1800), only_a.time_limit(&agent, 1800).min(only_b.time_limit(&agent, 1800)));
            assert_eq!(both.attempt_limit(&agent, 6), only_a.attempt_limit(&agent, 6).min(only_b.attempt_limit(&agent, 6)));
            for file in ["src/ui/x", "src/x", "docs/x", "x"] {
                let writable = |applied: &Applied| {
                    let scope = applied.delivery_scope(&agent, None);
                    crate::orchestrator::git_run::assert_scope(&strings(&[file]), scope.as_deref()).is_ok()
                };
                assert_eq!(writable(&both), writable(&only_a) && writable(&only_b), "{file}");
            }
        }
    }
    assert!(open > 500 && shut > 500, "{open} {shut}");
}

// R3a: more members than a write lets in, in one long line that ends in a circle, or in one line down.
#[test]
fn a_huge_or_circular_organization_ends() {
    let count = model::MEMBERS_MAX * 2;
    let line = |last: Option<&str>| {
        let members: Vec<Value> = (0..count)
            .map(|i| {
                seat(
                    &format!("m{i}"),
                    Some("p3"),
                    if i + 1 < count { Some(format!("m{}", i + 1)) } else { last.map(String::from) }.as_deref(),
                )
            })
            .collect();
        let mut draft = org(json!([position(3, json!({}))]), json!(members));
        draft.rules = model::Rules { subtree_dispatch: true, reviewer_outranks: true };
        draft
    };
    let top = format!("m{}", count - 1);
    assert!(now(&line(None)).may_plan_for(&top, "m0"));
    assert!(!now(&line(None)).may_plan_for("m0", &top));
    for last in ["m0", "m500", top.as_str(), "gone", "~user"] {
        let draft = line(Some(last));
        let applied = now(&draft);
        assert!(applied.may_plan_for(&top, "m0") && !applied.may_plan_for("elsewhere", "m0"), "{last}");
        assert!(!applied.may_plan_for("m7", "m7"), "nobody is below itself, not even in a circle: {last}");
        let mut run = Map::new();
        stamp(&mut run, applied.company());
        assert_eq!(of_run(&Value::Object(run)).unwrap().as_ref(), applied.company());
    }
}

// R3a: a run keeps the values it began with. Text that decides nothing is not in it, a run without
// the key is not restricted by it, and one that cannot be read is refused.
#[test]
fn a_run_keeps_the_organization_it_began_with() {
    let mut draft = org(
        json!([position(3, json!({ "canReview": false })), position(4, json!({}))]),
        json!([seat("claude", Some("p3"), Some("~user")), seat("free", None, None)]),
    );
    draft.positions[0].duties.summary = "只给人看".into();
    draft.members[0].personal_duty = "也只给人看".into();
    let mut run = Map::new();
    stamp(&mut run, now(&draft).company());
    let run = Value::Object(run);
    let saved = &run[RUN_KEY];
    assert_eq!(saved["positions"].as_array().unwrap().len(), 1, "only positions somebody holds");
    assert_eq!(saved["positions"][0]["grants"]["canReview"], json!(false));
    assert_eq!(saved["members"], json!([{ "agentId": "claude", "positionId": "p3", "reportsTo": "~user", "limits": {} }]));
    assert!(!run.to_string().contains("给人看"));

    // Everything changes afterwards; the stored run says what it said.
    draft.positions[0].grants.can_review = true;
    draft.positions[0].name = "改名".into();
    let start = of_run(&serde_json::from_str(&run.to_string()).unwrap()).unwrap();
    assert_eq!(start, of_run(&run).unwrap());
    assert_eq!(serde_json::to_value(start.unwrap()).unwrap(), *saved);

    for old in [json!({}), json!({ "phase": "PREPARING" }), json!({ "org": null }), Value::Null] {
        assert_eq!(of_run(&old).unwrap(), None, "{old}");
    }
    for damaged in [json!(1), json!({}), json!({ "rules": {}, "positions": [], "members": [] }), {
        let mut newer = saved.clone();
        newer["more"] = json!(true);
        newer
    }] {
        let error = of_run(&json!({ "org": damaged })).unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
        assert!(error.message.contains("重新规划"));
    }
    // A member's position the record does not have: about that member alone, not about the record.
    let mut lost = saved.clone();
    lost["positions"] = json!([]);
    let lost = of_run(&json!({ "org": lost })).unwrap().unwrap();
    assert_eq!((lost.effective("claude"), lost.effective("free")), (shut_out(), Effective::unrestricted()));
}

/// Everything a member could be allowed, closed.
fn shut_out() -> Effective {
    Effective {
        can_supervise: false,
        can_review: false,
        can_write: false,
        roles: vec![],
        auto_dispatch: false,
        advisable: false,
        mentionable: false,
        mcp_dispatchable: false,
        recovery_pickable: false,
        write_scope: Some(vec![]),
        time_limit_secs: None,
        max_tasks_per_run: None,
        max_attempts: None,
        skills: Some(vec![]),
        mcp_tools: Some(vec![]),
    }
}

// R9-R: whichever position is cut out of a run's record, its holder may do nothing in the run, whatever the
// organization of now allows him, and nobody else may do anything he could not before.
#[test]
fn a_position_cut_out_of_a_record_shuts_out_its_holder_alone() {
    let mut draft = org(
        json!([
            position(1, json!({})),
            position(4, json!({ "canReview": false, "writeScope": ["src/"], "maxTasksPerRun": 2 })),
            position(6, json!({ "mentionable": false, "roles": ["docs"], "skills": ["a"], "mcpTools": [] })),
        ]),
        json!([
            seat("boss", Some("p1"), Some("~user")),
            seat("codex", Some("p4"), Some("boss")),
            seat("kimi", Some("p6"), Some("codex")),
            seat("free", None, None)
        ]),
    );
    for rules in [(false, false), (true, false), (false, true), (true, true)] {
        draft.rules = model::Rules { subtree_dispatch: rules.0, reviewer_outranks: rules.1 };
        let mut run = Map::new();
        stamp(&mut run, now(&draft).company());
        let whole = of_run(&Value::Object(run.clone())).unwrap();
        // Later the user takes every limit but the switch back.
        let loose = org(json!([]), json!([]));
        let present = Company::of(&loose);
        let before = Applied::between(whole, present.clone());
        for (i, holder) in ["boss", "codex", "kimi"].into_iter().enumerate() {
            let mut cut = Value::Object(run.clone());
            cut["org"]["positions"].as_array_mut().unwrap().remove(i);
            let after = Applied::between(of_run(&cut).unwrap(), present.clone());
            assert_eq!(after.effective(holder), shut_out(), "{holder}");
            assert!(
                after.may_supervise(holder).is_err() && after.may_review(holder, &["free"]).is_err() && !after.may_plan_for("boss", holder)
            );
            for agent in ["boss", "codex", "kimi", "free"] {
                if agent != holder {
                    assert_eq!(after.effective(agent), before.effective(agent), "{holder} {agent}");
                    assert_eq!(after.may_supervise(agent), before.may_supervise(agent));
                }
                assert!(before.may_plan_for("boss", agent) || !after.may_plan_for("boss", agent));
                for worker in ["boss", "codex", "kimi", "free"] {
                    assert!(
                        before.may_review(agent, &[worker]).is_ok() || after.may_review(agent, &[worker]).is_err(),
                        "{holder} {agent} {worker}"
                    );
                }
                for way in WAYS.into_iter().chain([Way::Unknown]) {
                    for job in [task(None, None), task(Some("docs"), Some(&["src/a"])), task(Some("verify"), None)] {
                        let takes = |org: &Applied| org.may_take(agent, &job, way, "boss", 0).is_ok();
                        assert!(takes(&before) || !takes(&after), "{holder} {agent} {way:?} {job}");
                        assert!(agent != holder || !takes(&after), "{holder} {way:?} {job}");
                    }
                }
            }
        }
    }
}

// R9-R: a locked database says nothing about the data: nothing is allowed, and the user is told to try again
// rather than that the data is damaged. The same connection reads it once the lock is gone.
#[test]
fn a_database_that_is_locked_is_not_damaged() {
    let dir = crate::util::test_dir("org-locked");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let mut draft = store::load(&conn).unwrap().draft;
    draft.enforced = true;
    assert!(store::replace(&mut conn, 1, draft, |_, _| Ok(())).is_ok());
    // Without the write-ahead log a writer keeps readers out.
    conn.pragma_update_and_check(None, "journal_mode", "DELETE", |_| Ok(())).unwrap();
    conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    let other = rusqlite::Connection::open(dir.join("history.db")).unwrap();
    other.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let told = "组织架构的数据这一刻没有读到（数据库正忙，或者暂时打不开），所以先没有放行。请过一会儿再试。";
    let asked = [
        Applied::now(&conn).map(drop).unwrap_err(),
        unreadable::load(&conn, true).map(drop).unwrap_err(),
        unreadable::switch_off(&mut conn).unwrap_err(),
    ];
    for error in asked {
        let status = axum::http::StatusCode::CONFLICT;
        assert_eq!((error.status, error.code, error.message.as_str()), (status, Some("ORG_NOT_READ"), told));
    }
    other.execute_batch("ROLLBACK").unwrap();
    assert!(Applied::now(&conn).unwrap().in_force(), "the switch was not touched");

    // The same inside the switch's own write: what was not read is not known to be damaged, so nothing is written.
    let busy = |_: &rusqlite::functions::Context| -> rusqlite::Result<i64> {
        Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None))
    };
    conn.create_scalar_function("busy", 0, rusqlite::functions::FunctionFlags::SQLITE_UTF8, busy).unwrap();
    let away = "ALTER TABLE org_departments RENAME TO kept; CREATE VIEW org_departments AS SELECT busy() AS id, 0 AS created_at, 0 AS updated_at, '' AS name, 0 AS sort_order;";
    conn.execute_batch(away).unwrap();
    assert_eq!(unreadable::switch_off(&mut conn).unwrap_err().code, Some("ORG_NOT_READ"));
    conn.execute_batch("DROP VIEW org_departments; ALTER TABLE kept RENAME TO org_departments").unwrap();
    assert!(Applied::now(&conn).unwrap().in_force(), "still not touched");

    // A table that is gone is damage.
    conn.execute_batch("DROP TABLE org_settings").unwrap();
    assert_eq!(Applied::now(&conn).unwrap_err().code, Some("ORG_UNREADABLE"));
}

// R3a: a run asks its record and the database. Loosening later does not widen it, and the sentence says
// so; tightening does take hold. Switching off frees the run at once, readable record or not, and
// switching on again holds it to both again.
#[tokio::test]
async fn a_run_is_asked_from_its_record_and_the_database() {
    let (_dir, state) = test_state("org-effective-run");
    state
        .db
        .call(|conn| {
            let set = |conn: &mut rusqlite::Connection, enforced: bool, review: bool| {
                let revision = store::load(conn)?.revision;
                let mut draft = org(json!([position(3, json!({ "canReview": review }))]), json!([seat("claude", Some("p3"), None)]));
                draft.positions[0].id = "pos_0000000000000003".into();
                draft.members[0].position_id = Some("pos_0000000000000003".into());
                draft.enforced = enforced;
                assert!(store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
                Ok::<_, crate::error::ApiError>(())
            };
            let run_now = |conn: &rusqlite::Connection| {
                let mut run: Map<String, Value> = serde_json::from_value(json!({ "runId": "run_1", "revision": 1 })).unwrap();
                stamp(&mut run, Applied::now(conn).unwrap().company());
                Value::Object(run)
            };
            set(conn, false, false)?;
            let before = run_now(conn);
            assert_eq!(before, json!({ "runId": "run_1", "revision": 1 }));
            set(conn, true, false)?;
            let strict = run_now(conn);
            assert!(Applied::for_run(conn, &before)?.may_review("claude", &[]).is_err(), "the present counts for an older run too");
            let refusal = Applied::for_run(conn, &strict)?.may_review("claude", &[]).unwrap_err();
            assert!(!refusal.since_start, "both refuse: the one that can be changed is named");
            set(conn, true, true)?;
            assert_eq!(Applied::for_run(conn, &before)?.may_review("claude", &[]), Ok(()));
            let refusal = Applied::for_run(conn, &strict)?.may_review("claude", &[]).unwrap_err();
            assert!(refusal.since_start && refusal.message("Claude").contains("按开始时的规定"), "{}", refusal.message("Claude"));
            let damaged = json!({ "runId": "run_1", "revision": 1, "org": 1 });
            assert!(Applied::for_run(conn, &damaged).is_err());
            set(conn, false, true)?;
            for run in [&before, &strict, &damaged] {
                let applied = Applied::for_run(conn, run)?;
                assert!(!applied.in_force());
                assert_unrestricted(&applied, "claude");
            }
            set(conn, true, true)?;
            assert!(Applied::for_run(conn, &strict)?.may_review("claude", &[]).unwrap_err().since_start);
            assert!(Applied::for_run(conn, &damaged).is_err());
            Ok(())
        })
        .await
        .unwrap();
}

// R3a: off, nothing but the switch is read, so damaged rows cannot stop a kernel that does not use
// them; on, they are an error. A kernel that does not apply positions reads nothing at all.
#[tokio::test]
async fn damaged_rows_matter_only_while_enforced() {
    let (_dir, state) = test_state("org-effective-damaged");
    state
        .db
        .call(|conn| {
            conn.execute("UPDATE org_positions SET grants_json = '{}'", [])?;
            assert!(store::load(conn).is_err());
            assert!(draft_in_force(conn, true).unwrap().is_none() && !Applied::now(conn)?.in_force());
            conn.execute("UPDATE org_settings SET enforced = 1", [])?;
            assert!(draft_in_force(conn, true).is_err() && Applied::now(conn).is_err());
            assert!(draft_in_force(conn, false).unwrap().is_none());
            // ORG-K: a switch that is not there is not off.
            conn.execute("DELETE FROM org_settings", [])?;
            assert!(draft_in_force(conn, true).is_err() && draft_in_force(conn, false).unwrap().is_none());
            let error = Applied::now(conn).unwrap_err();
            assert_eq!(
                (error.status, error.code, error.message.as_str()),
                (axum::http::StatusCode::CONFLICT, Some("ORG_UNREADABLE"), REFUSED)
            );
            Ok(())
        })
        .await
        .unwrap();
}

// R3a acceptance: the switch and what it switches on are read as one, whatever another process writes
// between the two.
#[test]
fn the_switch_and_the_organization_are_read_as_one() {
    let dir = crate::util::test_dir("org-one-read");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let mut draft = store::load(&conn).unwrap().draft;
    draft.enforced = true;
    assert!(store::replace(&mut conn, 1, draft, |_, _| Ok(())).is_ok());
    let other = rusqlite::Connection::open(dir.join("history.db")).unwrap();
    let loosen =
        || assert_eq!(other.execute("UPDATE org_settings SET rule_reviewer_outranks = 1 - rule_reviewer_outranks", []).unwrap(), 1);
    let outranks = |draft: Option<Draft>| draft.unwrap().rules.reviewer_outranks;
    assert!(!outranks(read_in_force(&conn, true, loosen).unwrap()), "as it was when the switch was read");
    assert!(outranks(draft_in_force(&conn, true).unwrap()), "the write did take place");
}

// R3a: a refusal names the member, the position, the limit and the place to change it, takes no
// instruction-like text from names, and every code and rule is one the page knows.
#[test]
fn a_refusal_says_what_stopped_whom_and_where_to_change_it() {
    let mut draft =
        org(json!([position(5, json!({ "mentionable": false }))]), json!([seat("codex", Some("p5"), None), seat("kimi", None, None)]));
    draft.members[1].limits.max_tasks_per_run = Some(1);
    let refusal = now(&draft).may_take("codex", &task(None, None), Way::Mention, "claude", 0).unwrap_err();
    assert_eq!(refusal.message("小码\n[x]"), "“小码［x］”的职位“职位5”不接受用 @ 直接派活。可以在“设置 → 团队 → 组织架构”里改。");
    assert_eq!(
        refusal.for_task("t1", "小码"),
        json!({ "taskId": "t1", "agentId": "codex", "rule": "P7", "positionId": "p5", "message": refusal.message("小码") })
    );
    let own = now(&draft).may_take("kimi", &task(None, None), Way::Named, "claude", 1).unwrap_err();
    assert!(own.message("Kimi").starts_with("“Kimi”的个人限制"), "{}", own.message("Kimi"));
    assert_eq!(own.for_task("t1", "Kimi")["positionId"], Value::Null);

    let shared = include_str!("../../../../packages/shared/src/org.ts");
    let copy = include_str!("../../../../packages/ui/src/api/errors.ts");
    for code in Code::ALL {
        assert!(shared.contains(&format!("'{}'", code.as_str())) || shared.contains(&format!("{}:", code.as_str())), "{}", code.as_str());
    }
    for code in [Code::SupervisorNotPermitted, Code::AssignmentRefused] {
        assert!(copy.contains(&format!("\n  {}: {{", code.as_str())), "{} has no copy", code.as_str());
    }
    for rule in [
        Rule::P1,
        Rule::P2,
        Rule::P3,
        Rule::P4,
        Rule::P5,
        Rule::P6,
        Rule::P7,
        Rule::P8,
        Rule::P9,
        Rule::P10,
        Rule::P12,
        Rule::P13,
        Rule::G1,
        Rule::G2,
    ] {
        assert!(shared.contains(&format!("'{}'", rule.as_str())), "{}", rule.as_str());
    }
}

// R3a: the planner is told of those who take work unasked; a focus is an order among them, and says
// nothing when the position names none.
#[test]
fn the_planner_hears_of_whoever_takes_work() {
    let mut draft = org(
        json!([
            position(1, json!({ "autoDispatch": false })),
            position(2, json!({ "roles": [] })),
            position(3, json!({ "canWrite": false }))
        ]),
        json!([seat("a", Some("p1"), None), seat("b", Some("p2"), None), seat("c", Some("p3"), None)]),
    );
    draft.positions[2].duties.focus_roles = vec![TaskRole::Verify];
    let applied = now(&draft);
    assert_eq!(["a", "b", "c", "d"].map(|id| applied.may_plan_for("claude", id)), [false, false, true, true]);
    assert_eq!(["a", "c", "d"].map(|id| applied.good_at(id, "verify")), [None, Some(true), None]);
    assert_eq!((applied.good_at("c", "docs"), applied.good_at("c", "")), (Some(false), Some(false)));
}

// R3a: P14 and P15 have their place in the snapshot: a list narrows, an empty one allows nothing, and a
// run stored without them is not restricted.
#[test]
fn skills_and_tools_have_their_place() {
    let draft = org(json!([position(5, json!({}))]), json!([seat("codex", Some("p5"), None)]));
    let mut saved = serde_json::to_value(Company::of(&draft).unwrap()).unwrap();
    assert!(saved["positions"][0].get("skills").is_none() && saved["positions"][0].get("mcpTools").is_none());
    let effective = |saved: &Value| of_run(&json!({ "org": saved })).unwrap().unwrap().effective("codex");
    // R9: a position's lists get there, once, and hold for now as for the start.
    let limited = org(json!([position(5, json!({ "skills": ["a"], "mcpTools": [] }))]), json!([seat("codex", Some("p5"), None)]));
    let kept = serde_json::to_value(Company::of(&limited).unwrap()).unwrap();
    assert_eq!((&kept["positions"][0]["skills"], &kept["positions"][0]["mcpTools"]), (&json!(["a"]), &json!([])));
    assert_eq!(kept["positions"][0]["grants"], saved["positions"][0]["grants"], "the grants are as every kernel reads them");
    for e in [effective(&kept), now(&limited).effective("codex")] {
        assert_eq!((e.allows_skill("a"), e.allows_skill("b"), e.allows_tool("x")), (true, false, false));
    }
    assert!(now(&limited).effective("free").allows_skill("b"));
    // Written into the grants of a record they hold too, and one that is no list is refused.
    let mut inside = saved.clone();
    inside["positions"][0]["grants"]["skills"] = json!(["b"]);
    inside["positions"][0]["skills"] = json!(["a", "b"]);
    assert!(effective(&inside).allows_skill("b") && !effective(&inside).allows_skill("a"));
    for odd in [json!("all"), json!({}), json!([1]), json!(false)] {
        let mut damaged = saved.clone();
        damaged["positions"][0]["skills"] = odd.clone();
        assert!(of_run(&json!({ "org": damaged })).is_err(), "{odd}");
    }
    assert!(effective(&saved).allows_skill("a") && effective(&saved).allows_tool("read_symbol"));
    saved["positions"][0]["skills"] = json!(["a"]);
    saved["positions"][0]["mcpTools"] = json!([]);
    let e = effective(&saved);
    assert_eq!((e.allows_skill("a"), e.allows_skill("b"), e.allows_tool("read_symbol")), (true, false, false));

    // Kept by the start and by now: only what is in both, whichever is asked first.
    let company = |skills: Value, tools: Value| {
        let mut saved = saved.clone();
        saved["positions"][0]["skills"] = skills;
        saved["positions"][0]["mcpTools"] = tools;
        of_run(&json!({ "org": saved })).unwrap()
    };
    let (left, right) = (company(json!(["a", "b"]), json!(["x", "y"])), company(json!(["b", "c"]), json!(["y", "z"])));
    let open = company(json!(null), json!(null));
    for (start, now, skills, tools) in
        [(&left, &right, "b", "y"), (&right, &left, "b", "y"), (&left, &open, "ab", "xy"), (&open, &left, "ab", "xy")]
    {
        let e = Applied::between(start.clone(), now.clone()).effective("codex");
        assert_eq!(["a", "b", "c"].into_iter().filter(|k| e.allows_skill(k)).collect::<String>(), skills);
        assert_eq!(["x", "y", "z"].into_iter().filter(|k| e.allows_tool(k)).collect::<String>(), tools);
    }
}
