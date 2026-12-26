//! How a task came to its member: written where a run starts, read from the stored run, never guessed.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::effective::{Applied, Rule, WAYS_KEY, Way, stamp, stamp_ways};
use super::effective_tests::{assert_unrestricted, now, org, position, seat, task};
use super::model::Draft;
use super::store;
use crate::orchestrator::managed::Run;
use crate::orchestrator::{approve, runs};
use crate::{repo, util};

const RUN: &str = "run_plan_1";

fn enforce(conn: &mut Connection, mut draft: Draft) {
    // `store` takes generated position ids only.
    for p in &mut draft.positions {
        p.id = format!("pos_{:016}", p.rank);
    }
    for m in &mut draft.members {
        m.position_id = m.position_id.as_ref().map(|id| format!("pos_{:0>16}", &id[1..]));
    }
    let revision = store::load(conn).unwrap().revision;
    assert!(store::replace(conn, revision, draft, |_, _| Ok(())).is_ok());
}

/// The run `dispatch` makes of a stored record: again on a recovery card, so it may not publish by itself.
fn resumed(session_id: &str, tasks: &[Value], locks: &Map<String, Value>, attempts: Value) -> Run {
    let (_abort, abort) = tokio::sync::watch::channel(false);
    Run {
        run_id: RUN.into(),
        session_id: session_id.into(),
        user_goal: "goal".into(),
        thread_ids: vec!["th".into()],
        feedback_emitted: false,
        workspace: "/repo".into(),
        workspace_key: "/repo".into(),
        policy: json!({}),
        supervisor_id: "lead".into(),
        tasks: tasks.to_vec(),
        threads: vec![],
        states: HashMap::new(),
        commits: HashMap::new(),
        locks: locks.clone(),
        levels: HashMap::new(),
        cancelled: false,
        finalizing: false,
        evidence: Map::from_iter([("attempts".into(), attempts), ("resumed".into(), json!(true))]),
        integration: None,
        allow_auto_publish: false,
        abort,
        candidate_sha: String::new(),
        disable_prerequisites: false,
        stops: Default::default(),
        not_begun: None,
        unstarted: vec![],
    }
}

fn stored(conn: &Connection) -> Value {
    runs::get_run(conn, RUN).unwrap().unwrap()
}

// The acceptance's counterexample: a plan's run that is resumed no longer publishes by itself, and a
// plan may call a task `direct`. Neither changes how its tasks came, nor what is decided about them.
#[test]
fn a_resumed_run_decides_as_it_did() {
    let names = ["direct", "t1", "task_1", "free"];
    let tasks = names.map(|id| json!({ "id": id, "role": "docs", "writeScope": ["docs/"], "agentId": "side", "title": id }));
    let locks: Map<String, Value> = names[..3].iter().map(|id| (id.to_string(), json!("side"))).collect();
    // What the position closes, whether G1 is on, and what that means for a task named and one that is free.
    let cases = [
        (json!({ "mcpDispatchable": false, "mentionable": false }), false, None, None),
        (json!({ "autoDispatch": false }), false, None, Some(Rule::P5)),
        (json!({}), true, Some(Rule::G1), Some(Rule::G1)),
    ];
    for (change, subtree, named, free) in cases {
        let mut conn = util::test_conn("org-way-resume");
        let mut draft = org(json!([position(5, change)]), json!([seat("side", Some("p5"), Some("~user"))]));
        draft.rules.subtree_dispatch = subtree;
        enforce(&mut conn, draft);
        let plan = json!({ "planId": "plan_1", "revisionCount": 0, "planMarkdown": "goal", "proposedTasks": tasks });
        let session = repo::ensure_default_session(&conn, "/repo", "lead").unwrap();
        let resumed = |locks: &Map<String, Value>, attempts: Value| resumed(session["id"].as_str().unwrap(), &tasks, locks, attempts);
        let mut record = approve::run_record(&session, "lead", &plan, &locks, Map::new(), json!({}));
        let run = record.as_object_mut().unwrap();
        stamp(run, Applied::now(&conn).unwrap().company());
        stamp_ways(run, names.iter().map(|id| (*id, if locks.contains_key(*id) { Way::Named } else { Way::Auto })));
        runs::save_run(&conn, RUN, &record).unwrap();

        let decided = |conn: &Connection| {
            let applied = Applied::for_run(conn, &stored(conn)).unwrap();
            tasks.each_ref().map(|t| {
                let way = applied.way_of(t["id"].as_str().unwrap());
                applied.may_take("side", t, way, "lead", 0).err().map(|r| (r.rule, r.way_unknown))
            })
        };
        let expected = [named, named, named, free].map(|rule| rule.map(|rule| (rule, false)));
        assert_eq!(decided(&conn), expected, "at first");
        // A process that ended without a delivery ties the task to its member (`worker.rs`); that is no
        // order of the user's. Then the kernel stops, and the user resumes.
        let mut tied = locks.clone();
        tied.insert("free".into(), json!("side"));
        runs::save_run(&conn, RUN, &resumed(&tied, json!([])).snapshot("RUNNING", None)).unwrap();
        assert_eq!(runs::recover(&mut conn).unwrap(), 1);
        assert_eq!(stored(&conn)["phase"], "INTERRUPTED");
        assert_eq!(decided(&conn), expected, "after a restart");
        for phase in ["PREPARING", "RUNNING", "REVIEWING"] {
            runs::save_run(&conn, RUN, &resumed(&tied, json!([{ "taskId": "t1", "agentId": "side" }])).snapshot(phase, None)).unwrap();
            assert_eq!(decided(&conn), expected, "{phase} after a resume");
        }
    }
}

// A task given to somebody else on the recovery card came that way from then on; the others keep theirs.
#[test]
fn a_recovery_card_changes_one_task() {
    let mut run = Map::new();
    stamp_ways(&mut run, [("a", Way::Named), ("b", Way::Auto)]);
    stamp_ways(&mut run, [("b", Way::Recovery)]);
    assert_eq!(run[WAYS_KEY], json!({ "a": "named", "b": "recovery" }));
    // What was there cannot be read: only what is written now is known.
    let mut run = Map::from_iter([(WAYS_KEY.to_string(), json!("named"))]);
    stamp_ways(&mut run, [("b", Way::Recovery), ("c", Way::Unknown)]);
    assert_eq!(run[WAYS_KEY], json!({ "b": "recovery", "c": null }));
}

// A task whose run does not say how it came, or says a word nobody knows, is asked every way: one that is
// closed refuses, and the sentence says why. With all open it passes, and with nothing enforced as well.
#[test]
fn a_task_of_unknown_origin_has_to_pass_every_way() {
    let mut conn = util::test_conn("org-way-unknown");
    let records = [
        json!({}),
        json!({ WAYS_KEY: null }),
        json!({ WAYS_KEY: "named" }),
        json!({ WAYS_KEY: ["named"] }),
        json!({ WAYS_KEY: {} }),
        json!({ WAYS_KEY: { "other": "named", "T": "named" } }),
        json!({ WAYS_KEY: { "t": null } }),
        json!({ WAYS_KEY: { "t": "NAMED" } }),
        json!({ WAYS_KEY: { "t": "unknown" } }),
        json!({ WAYS_KEY: { "t": ["named"] } }),
        json!({ WAYS_KEY: { "t": true } }),
        // Nor do the things it was once guessed from say anything.
        json!({ "allowAutoPublish": true, "lockedAgentIds": { "t": "side" }, "planId": "plan_1" }),
    ]
    .map(|mut run| {
        run["runId"] = json!(RUN);
        run["revision"] = json!(1);
        run
    });
    for (key, rule) in [
        ("autoDispatch", Some(Rule::P5)),
        ("advisable", Some(Rule::P6)),
        ("mentionable", Some(Rule::P7)),
        ("mcpDispatchable", Some(Rule::P8)),
        ("recoveryPickable", Some(Rule::P9)),
        ("subtree", Some(Rule::G1)),
        ("nothing", None),
    ] {
        let change = if rule.is_some_and(|r| r != Rule::G1) { json!({ key: false }) } else { json!({}) };
        let mut draft = org(json!([position(5, change)]), json!([seat("side", Some("p5"), Some("~user"))]));
        draft.rules.subtree_dispatch = rule == Some(Rule::G1);
        enforce(&mut conn, draft.clone());
        for run in &records {
            let applied = Applied::for_run(&conn, run).unwrap();
            assert_eq!(applied.way_of("t"), Way::Unknown, "{run}");
            let refusal = applied.may_take("side", &task(None, None), applied.way_of("t"), "lead", 0).err();
            assert_eq!(refusal.as_ref().map(|r| (r.rule, r.way_unknown)), rule.map(|rule| (rule, true)), "{key} {run}");
            if let Some(refusal) = refusal {
                assert!(refusal.message("小边").contains("没有记下这项任务是怎么派来的"), "{}", refusal.message("小边"));
            }
        }
        // Written down, only its own way counts.
        for way in Way::KNOWN {
            let mut run: Map<String, Value> = serde_json::from_value(records[0].clone()).unwrap();
            stamp_ways(&mut run, [("t", way)]);
            let applied = Applied::for_run(&conn, &Value::Object(run)).unwrap();
            assert_eq!(applied.way_of("t"), way);
        }
        draft.enforced = false;
        enforce(&mut conn, draft);
        for run in &records {
            assert_unrestricted(&Applied::for_run(&conn, run).unwrap(), "side");
        }
    }
    // The limits that have nothing to do with the way say so.
    let draft = org(json!([position(5, json!({ "roles": ["docs"] }))]), json!([seat("side", Some("p5"), None)]));
    let refusal = now(&draft).may_take("side", &task(Some("verify"), None), Way::Unknown, "lead", 0).unwrap_err();
    assert!(refusal.rule == Rule::P4 && !refusal.way_unknown && refusal.message("小边").ends_with("里改。"));
}

// A run that began before positions were enforced has no snapshot of them: its start restricts nothing,
// the organization of now does, by the way written down.
#[test]
fn a_run_begun_while_the_switch_was_off_answers_to_now_only() {
    let mut conn = util::test_conn("org-way-off");
    let mut run: Map<String, Value> =
        serde_json::from_value(json!({ "sessionId": "sess", "phase": "PREPARING", "threadIds": [] })).unwrap();
    stamp(&mut run, Applied::now(&conn).unwrap().company());
    stamp_ways(&mut run, [("t", Way::Named)]);
    assert!(!run.contains_key("org"));
    runs::save_run(&conn, RUN, &Value::Object(run)).unwrap();
    assert_unrestricted(&Applied::for_run(&conn, &stored(&conn)).unwrap(), "side");
    let closed = json!({ "autoDispatch": false, "mentionable": false, "mcpDispatchable": false });
    enforce(&mut conn, org(json!([position(5, closed)]), json!([seat("side", Some("p5"), None)])));
    let applied = Applied::for_run(&conn, &stored(&conn)).unwrap();
    assert_eq!(applied.may_take("side", &task(None, None), applied.way_of("t"), "lead", 0), Ok(()));
    let refusal = applied.may_take("side", &task(None, None), applied.way_of("new"), "lead", 0).unwrap_err();
    assert!(refusal.way_unknown && !refusal.since_start);
}

// `Run::snapshot` and the evidence lack what the run began under; taken for the record they would read as
// "began without limits". They are refused while anything is enforced, and nothing is read while not.
#[test]
fn only_the_stored_record_is_taken_for_a_run() {
    let mut conn = util::test_conn("org-way-record");
    let strict = org(json!([position(5, json!({ "canReview": false }))]), json!([seat("lead", Some("p5"), None)]));
    enforce(&mut conn, strict.clone());
    let run = resumed("sess", &[task(None, None)], &Map::new(), json!([]));
    let mut record: Map<String, Value> = serde_json::from_value(run.snapshot("RUNNING", None)).unwrap();
    stamp(&mut record, Applied::now(&conn).unwrap().company());
    runs::save_run(&conn, RUN, &Value::Object(record)).unwrap();
    let mut loose = strict;
    loose.positions[0].grants.can_review = true;
    enforce(&mut conn, loose.clone());
    let refusal = Applied::for_run(&conn, &stored(&conn)).unwrap().may_review("lead", &["side"]).unwrap_err();
    assert!(refusal.rule == Rule::P2 && refusal.since_start);

    let without = |key: &str| {
        let mut run = stored(&conn);
        run.as_object_mut().unwrap().remove(key);
        run
    };
    let others =
        [run.snapshot("RUNNING", None), Value::Object(run.evidence.clone()), Value::Null, json!({}), without("runId"), without("revision")];
    for other in &others {
        let error = Applied::for_run(&conn, other).unwrap_err();
        assert!(error.status == axum::http::StatusCode::CONFLICT && error.message.contains("重新规划"), "{other}");
    }
    loose.enforced = false;
    enforce(&mut conn, loose);
    for other in &others {
        assert!(!Applied::for_run(&conn, other).unwrap().in_force());
    }
}

// The user's own `@` is free of G1, a member's order through MCP is not, whatever the task is called; P7
// and P8 do not stand in for each other.
#[test]
fn a_member_giving_work_through_mcp_is_no_mention() {
    let mut draft = org(json!([]), json!([seat("lead", None, None), seat("side", None, Some("~user")), seat("low", None, Some("lead"))]));
    draft.rules.subtree_dispatch = true;
    let applied = now(&draft);
    for id in ["direct", "task_1", "t1", ""] {
        let task = json!({ "id": id });
        let refused = |agent: &str, way: Way| applied.may_take(agent, &task, way, "lead", 0).err().map(|r| r.rule);
        assert_eq!((refused("side", Way::Mention), refused("side", Way::Mcp), refused("low", Way::Mcp)), (None, Some(Rule::G1), None));
    }
}

// Every place that starts a run or gives a task to another member, as `r3a-wiring.md` lists them with the
// way each writes. A new one fails here until somebody has decided what it writes. The values are held by
// `orchestrator/org_stamp_tests.rs`, which starts a run at each of them.
#[test]
fn every_start_of_a_run_is_known() {
    fn walk(dir: &Path, root: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                let text = std::fs::read_to_string(&path).unwrap();
                // A file's own tests start runs too.
                found.push((name, text.split("\nmod tests {").next().unwrap().to_string()));
            }
        }
    }
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&src, &src, &mut files);
    files.retain(|(name, _)| !name.starts_with("org/") && !name.ends_with("tests.rs"));
    files.sort_unstable();
    let places = |pattern: &str| -> Vec<(&str, usize)> {
        let pattern = regex::Regex::new(pattern).unwrap();
        files.iter().map(|(name, text)| (name.as_str(), pattern.find_iter(text).count())).filter(|(_, n)| *n > 0).collect()
    };
    assert_eq!(
        places(r"\bDispatchOptions( \{|::)"),
        [
            ("mcp/tools.rs", 1),                 // mcp
            ("orchestrator/approve.rs", 1),      // in the record: named, advice or auto, task by task
            ("orchestrator/dispatch.rs", 1),     // the type itself
            ("orchestrator/mention.rs", 1),      // mention
            ("orchestrator/plans.rs", 1),        // in the record: auto
            ("orchestrator/recovery_ops.rs", 1), // nothing: the record's
        ]
    );
    assert_eq!(places(r"\brun_record\("), [("orchestrator/approve.rs", 2), ("orchestrator/plans.rs", 1)]);
    assert_eq!(
        places(r#"locks\.insert\(|\["lockedAgentIds"\]\[\w+\] = "#),
        [
            ("orchestrator/recovery_ops.rs", 2), // recovery, for the one task
            ("orchestrator/worker.rs", 1),       // nothing: the kernel ties it, nobody gave it
        ]
    );
    // Each of the three that write a record's first save says what the run begins under.
    let first_saves = [("orchestrator/approve.rs", 1), ("orchestrator/dispatch.rs", 1), ("orchestrator/plans.rs", 1)];
    assert_eq!(places(r"\bstart_facts\("), first_saves);
    assert_eq!(places(r"\bstamp_ways\("), [("orchestrator/recovery_ops.rs", 1)]);
    // Free of G1: only the user's own `@`.
    assert_eq!(places(r"\bWay::Mention\b"), [("orchestrator/mention.rs", 1)]);
}
