//! Positions as another process sees them: `dispatch_worker` over stdio, with the kernel changing them in between.

use super::*;
use crate::orchestrator::plugins;
use crate::org;
use crate::repo;

/// Leads: claude, who has no position. Codex holds one that is or is not open to the supervisor's tool.
fn organization(enforced: bool, by_tool: bool) -> org::model::Draft {
    let grants = json!({"canSupervise": true, "canReview": true, "canWrite": true, "roles": ["design", "implement", "verify", "docs"],
        "autoDispatch": true, "advisable": true, "mentionable": true, "mcpDispatchable": by_tool, "recoveryPickable": true,
        "writeScope": [], "timeLimitSecs": 600, "maxTasksPerRun": 3, "maxAttempts": 2});
    serde_json::from_value(json!({"enforced": enforced, "rules": {"subtreeDispatch": false, "reviewerOutranks": false},
        "positions": [{"id": "pos_0000000000000001", "name": "员工", "rank": 5, "badge": "teal", "grants": grants,
            "duties": {"summary": "写代码", "items": [], "focusRoles": [], "tags": []}, "payMultiplierPct": 100, "sortOrder": 0}],
        "departments": [],
        "members": [{"agentId": "codex", "positionId": "pos_0000000000000001", "departmentId": null, "reportsTo": null,
            "personalDuty": "", "limits": {}}]}))
    .unwrap()
}

// Each call reads what holds now: closed, it is refused with the code and leaves nothing; opened by the other process, the
// same server lets the next one through. (The folder is no Git project, so no tool is started for it: where codex is
// installed the task ends there, elsewhere it waits for him.)
#[tokio::test(flavor = "multi_thread")]
async fn a_call_over_stdio_is_refused_by_the_position_of_that_moment() {
    let root = crate::util::test_dir("mcp-limits");
    let (home, data_dir, workspace) = (root.join("home"), root.join("data"), root.join("workspace"));
    for dir in [&home, &data_dir, &workspace] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // The kernel's own connection to the database, open all the while.
    let mut kernel = db::open_database(&data_dir).unwrap().conn;
    let folder = workspace.to_string_lossy().into_owned();
    let new = repo::NewSession { title: None, workspace_path: None, supervisor_agent_id: None, require_plan_approval: Some(false) };
    let session = repo::create_session(&kernel, new, &folder, "claude").unwrap()["id"].as_str().unwrap().to_string();
    let catalog = plugins::catalog(&kernel, &session, &[]).unwrap().unwrap();
    let tool = catalog["items"].as_array().unwrap().iter().find(|i| i["id"] == "mcp:dispatch_worker").unwrap();
    let grant = json!({"id": tool["id"], "enabled": true, "confirmed": true, "revision": tool["revision"]});
    plugins::change(&mut kernel, &session, &grant, &[]).unwrap();
    let mut organize = |enforced: bool, by_tool: bool| {
        let revision = org::store::load(&kernel).unwrap().revision;
        org::store::replace(&mut kernel, revision, organization(enforced, by_tool), |_, _| Ok(())).unwrap();
        // What the calls so far left: the number of tasks and of runs.
        let threads = repo::list_threads(&kernel, &session).unwrap();
        let runs = "SELECT count(*) FROM app_settings WHERE key LIKE 'orchestration_run:%'";
        let runs: i64 = kernel.query_row(runs, [], |r| r.get(0)).unwrap();
        (threads.len(), runs)
    };

    let (lines, received) = mpsc::unbounded_channel();
    let (frames, mut answers) = mpsc::unbounded_channel::<Value>();
    let served = tokio::spawn(serve_inner(home, data_dir.clone(), folder, |_| async {}, move || (received, frames, None)));
    let mut ask = async |id: i64| {
        let call = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "dispatch_worker", "arguments":
            {"session_id": session, "agent_id": "codex", "task_title": "改说明", "execution_spec": "改 说明.txt"}}});
        lines.send(Input::Line(call.to_string().into_bytes())).unwrap();
        // Only against a test that hangs.
        let answer = tokio::time::timeout(Duration::from_secs(120), answers.recv()).await.expect("no answer").unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        let told = answer["result"]["content"][0]["text"].as_str().unwrap().to_string();
        (answer["result"]["isError"] == true, told)
    };
    // Closed, opened, closed again and switched off, each time while the server runs.
    for (id, enforced, by_tool) in [(1, true, false), (2, true, true), (3, true, false), (4, false, false)] {
        let before = organize(enforced, by_tool);
        let (refused, told) = ask(id).await;
        assert_eq!(told.contains("ORG_ASSIGNMENT_REFUSED"), enforced && !by_tool, "{id}: {told}");
        let after = organize(false, true);
        if enforced && !by_tool {
            let why = refused && told.contains("的职位“员工”不接受主控通过工具直接派活") && told.ends_with("（ORG_ASSIGNMENT_REFUSED）");
            assert!(why, "{id}: {told}");
            assert_eq!(after, before, "{id}: something was left behind");
        }
    }
    // Not by the end of its input: it would then wait for the child processes of the whole program and stop them, which
    // here are those of the other tests.
    served.abort();
}
