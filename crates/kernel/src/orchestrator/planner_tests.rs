use super::*;
use crate::orchestrator::complexity::{self, Input};

fn input(goal: &str, feedback: Vec<String>) -> PlanInput {
    PlanInput {
        skill: None,
        prerequisites: Vec::new(),
        session_memory: String::new(),
        api: None,
        project_blueprint: String::new(),
        repo_map: String::new(),
        workspace: "/w".into(),
        supervisor_id: "claude".into(),
        goal: goal.into(),
        attachments: vec![],
        memories: vec![json!({"ruleSummary": "用 pnpm"})],
        agents: vec![
            json!({"id": "claude", "name": "claude", "displayName": "Claude Code", "kind": "cli", "installed": true, "roleTag": "主控"}),
            json!({"id": "codex", "name": "codex", "displayName": "Codex CLI", "kind": "cli", "installed": true, "roleTag": "工程师"}),
        ],
        feedback,
        assessment: complexity::assess(&Input { text: goal, ..Input::default() }),
        supervisor_route: None,
        worker_preview: None,
        policy: json!({}),
    }
}

#[test]
fn the_blueprint_and_repo_map_come_before_the_memory() {
    let mut i = input("实现 src/a.ts", vec![]);
    let plain = planning_prompt(&i, &candidate_workers(&i.agents, "claude"));
    assert!(!plain.contains("[项目架构蓝图") && !plain.contains("[代码库结构骨架图"));
    i.project_blueprint = "[项目架构蓝图 (Project Blueprint)]\nBP".into();
    i.repo_map = "[代码库结构骨架图 (Repo Map · 1/1 文件)]\nsrc/a.ts".into();
    let prompt = planning_prompt(&i, &candidate_workers(&i.agents, "claude"));
    let at = |t: &str| prompt.find(t).unwrap();
    assert!(at("[分层成本调度规范]") < at("[项目架构蓝图") && at("[项目架构蓝图") < at("[代码库结构骨架图"));
    assert!(at("[代码库结构骨架图") < at("[项目长期记忆]"));
    assert!(prompt.contains("落地代码。\n\n[项目架构蓝图 (Project Blueprint)]\nBP\n\n[代码库结构骨架图"));
}

#[test]
fn the_prompt_lists_members_memory_feedback_and_goal() {
    let i = input("实现 src/a.ts", vec!["改成 b".into()]);
    let prompt = planning_prompt(&i, &candidate_workers(&i.agents, "claude"));
    assert!(prompt.starts_with("[皇冠主控管理者人设]\n你是 AgentOffice"));
    assert!(prompt.contains("[项目长期记忆]\n- 用 pnpm"));
    assert!(
        prompt
            .contains("[可派发成员清单]\n- codex (Codex CLI, 工程师)\n\n---\n\n[用户修改意见历史]\n1. 改成 b\n\n[用户目标]\n实现 src/a.ts")
    );
    assert!(prompt.ends_with("  ]\n}"));
}

#[test]
fn the_template_splits_verification_for_file_goals() {
    let i = input("改 src/a.ts", vec![]);
    let draft = template_draft(&i, &candidate_workers(&i.agents, "claude")).unwrap();
    assert_eq!(draft.proposed_tasks.len(), 2);
    assert_eq!(draft.proposed_tasks[0]["writeScope"], json!(["src/a.ts"]));
    assert_eq!(draft.proposed_tasks[1]["dependsOn"], json!(["task_1"]));
    assert!(draft.plan_markdown.contains("1. **核心实现：改 src/a.ts** → 委派 `Codex CLI` (目标文件: `src/a.ts`)"));
    let plain = template_draft(&input("你好", vec![]), &candidate_workers(&i.agents, "claude")).unwrap();
    assert_eq!(plain.proposed_tasks.len(), 1);
    assert!(plain.proposed_tasks[0].get("writeScope").is_none());
}

#[test]
fn claude_spec_requests_subtree_containment() {
    let (out_tx, _out_rx) = mpsc::channel(1);
    let (err_tx, _err_rx) = mpsc::channel(1);
    let spec = claude_spec(
        "claude",
        vec!["-p".into()],
        "/w",
        vec![],
        Duration::from_secs(30),
        Output::Channels { stdout: out_tx, stderr: err_tx },
        true,
    );
    assert!(spec.contain_subtree);
    assert!(spec.stdin);
}

#[test]
fn members_are_found_by_id_alias_or_name() {
    let agents = [json!({"id": "qwen", "name": "qwen", "displayName": "Qwen Code"})];
    assert!(find_agent(&agents, "千问").is_some());
    assert!(find_agent(&agents, "Qwen Code").is_some());
    assert!(find_agent(&agents, "nobody").is_none());
}

/// A planning CLI that writes more than the bound is stopped and the request fails.
#[cfg(unix)]
#[tokio::test]
async fn an_endless_planning_output_is_cut_off() {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::util::test_dir("planner-bound");
    let stub = dir.join("claude");
    std::fs::write(&stub, "#!/usr/bin/env node\nconst c='x'.repeat(1<<20);(function w(){process.stdout.write(c,w)})();\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (tx, mut rx) = mpsc::channel(1024);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let probe = CliProbe { model: Mutex::new(String::new()), failure: Mutex::new(String::new()) };
    let cli = Cli { executable: stub.to_str().unwrap(), cwd: dir.to_str().unwrap(), level: "low", model: None, system: None };
    let result = run_claude(cli, "goal", Duration::from_secs(60), &tx, &probe).await;
    assert_eq!(result, Err(PLANNER_OVERFLOW.to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}
