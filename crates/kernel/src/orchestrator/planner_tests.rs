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
        said_by: None,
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
#[tokio::test]
async fn an_endless_planning_output_is_cut_off() {
    let dir = crate::util::test_dir("planner-bound");
    #[cfg(windows)]
    let stub = {
        let script = dir.join("endless.cjs");
        std::fs::write(&script, "const c='x'.repeat(1<<20);(function w(){process.stdout.write(c,w)})();\n").unwrap();
        let cmd = dir.join("claude.cmd");
        std::fs::write(
            &cmd,
            "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\endless.cjs\" %*\r\n",
        )
        .unwrap();
        cmd
    };
    #[cfg(unix)]
    let stub = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("claude");
        std::fs::write(&sh, "#!/usr/bin/env node\nconst c='x'.repeat(1<<20);(function w(){process.stdout.write(c,w)})();\n").unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        sh
    };
    let (tx, mut rx) = mpsc::channel(1024);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let probe = CliProbe { model: Mutex::new(String::new()), failure: Mutex::new(String::new()) };
    let cli = Cli { executable: stub.to_str().unwrap(), cwd: dir.to_str().unwrap(), level: "low", model: None, system: None };
    let result = run_claude_metered(cli, "goal", Duration::from_secs(60), &tx, &probe, None).await;
    assert_eq!(result, Err(PLANNER_OVERFLOW.to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// N15: Claude planner passes strict tool/MCP/hook isolation flags and supervisor env vars.
#[tokio::test]
async fn n15_claude_planner_passes_strict_isolation_flags_and_supervisor_env() {
    let dir = crate::util::test_dir("planner-isolation");
    let dump = dir.join("captured.json");
    let script = dir.join("stub.cjs");
    std::fs::write(
        &script,
        format!(
            "const fs=require('fs');\n\
             fs.writeFileSync({}, JSON.stringify({{argv:process.argv.slice(2), role:process.env.AGENT_OFFICE_ROLE, traffic:process.env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC}}));\n\
             process.stdout.write(JSON.stringify({{type:'result', subtype:'success', is_error:false, result:'{{\"planMarkdown\":\"ok\",\"proposedTasks\":[]}}'}})+'\\n');\n",
            serde_json::to_string(&dump.to_string_lossy().to_string()).unwrap()
        ),
    )
    .unwrap();
    #[cfg(windows)]
    let stub = {
        let cmd = dir.join("claude.cmd");
        std::fs::write(
            &cmd,
            "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\stub.cjs\" %*\r\n",
        )
        .unwrap();
        cmd
    };
    #[cfg(unix)]
    let stub = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("claude");
        std::fs::write(&sh, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", script.display())).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        sh
    };
    let (tx, mut rx) = mpsc::channel(64);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let probe = CliProbe::default();
    let cli = Cli {
        executable: stub.to_str().unwrap(),
        cwd: dir.to_str().unwrap(),
        level: "high",
        model: Some("claude-sonnet-4-6"),
        system: None,
    };
    let res = run_claude_metered(cli, "design feature", Duration::from_secs(15), &tx, &probe, None).await;
    drop(tx);
    let _ = drain.await;
    assert!(res.is_ok(), "{res:?}");

    let captured: Value = serde_json::from_str(&std::fs::read_to_string(&dump).unwrap()).unwrap();
    let argv: Vec<&str> = captured["argv"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let has_pair = |k: &str, v: &str| argv.windows(2).any(|w| w[0] == k && w[1] == v);
    assert!(has_pair("-p", "design feature"), "{argv:?}");
    assert!(has_pair("--effort", "high"), "{argv:?}");
    assert!(has_pair("--model", "claude-sonnet-4-6"), "{argv:?}");
    assert!(has_pair("--tools", ""), "{argv:?}");
    assert!(argv.contains(&"--strict-mcp-config"), "{argv:?}");
    assert!(has_pair("--mcp-config", r#"{"mcpServers":{}}"#), "{argv:?}");
    assert!(has_pair("--permission-mode", "plan"), "{argv:?}");
    assert!(argv.contains(&"--disable-slash-commands"), "{argv:?}");
    assert!(argv.contains(&"--no-session-persistence"), "{argv:?}");
    assert!(has_pair("--setting-sources", "user"), "{argv:?}");
    assert!(has_pair("--settings", r#"{"disableAllHooks":true}"#), "{argv:?}");
    assert_eq!(captured["role"], "supervisor");
    assert_eq!(captured["traffic"], "1");
}

// TS: planning-approval.test.ts — CLI 通过 stdin 接收大提示词，超时或取消丢弃输出
#[tokio::test]
async fn large_prompt_is_delivered_via_stdin_with_system_arg_and_timeout_discards_output() {
    let dir = crate::util::test_dir("mt2a-planner-stdin-timeout");

    // 1. Large prompt delivered via stdin, system prompt passed as CLI argument.
    let echo_script = dir.join("echo.cjs");
    std::fs::write(
        &echo_script,
        "const args = process.argv.slice(2);\n\
         const sysIdx = args.indexOf('--system-prompt');\n\
         const sys = sysIdx >= 0 ? args[sysIdx + 1] : '';\n\
         let data = '';\n\
         process.stdin.setEncoding('utf8');\n\
         process.stdin.on('data', chunk => { data += chunk; });\n\
         process.stdin.on('end', () => {\n\
           process.stdout.write(JSON.stringify({type:'result', subtype:'success', is_error:false, result: sys + String(data.length)}) + '\\n');\n\
         });\n",
    )
    .unwrap();
    #[cfg(windows)]
    let echo_stub = {
        let cmd = dir.join("claude-echo.cmd");
        std::fs::write(
            &cmd,
            "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\echo.cjs\" %*\r\n",
        )
        .unwrap();
        cmd
    };
    #[cfg(unix)]
    let echo_stub = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("claude-echo");
        std::fs::write(&sh, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", echo_script.display())).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        sh
    };

    let large_prompt = "长".repeat(300_000);
    let (tx, mut rx) = mpsc::channel(64);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let probe = CliProbe::default();
    let cli =
        Cli { executable: echo_stub.to_str().unwrap(), cwd: dir.to_str().unwrap(), level: "medium", model: None, system: Some("系统") };
    let result = run_claude_metered(cli, &large_prompt, Duration::from_secs(15), &tx, &probe, None).await;
    drop(tx);
    let _ = drain.await;
    assert_eq!(result, Ok("系统300000".to_string()));

    // 2. Hanging stub times out and discards partial output.
    let hang_script = dir.join("hang.cjs");
    std::fs::write(&hang_script, "setInterval(() => {}, 1000);\n").unwrap();
    #[cfg(windows)]
    let hang_stub = {
        let cmd = dir.join("claude-hang.cmd");
        std::fs::write(
            &cmd,
            "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\hang.cjs\" %*\r\n",
        )
        .unwrap();
        cmd
    };
    #[cfg(unix)]
    let hang_stub = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("claude-hang");
        std::fs::write(&sh, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", hang_script.display())).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        sh
    };

    let (tx2, mut rx2) = mpsc::channel(64);
    let drain2 = tokio::spawn(async move { while rx2.recv().await.is_some() {} });
    let probe2 = CliProbe::default();
    let cli2 = Cli { executable: hang_stub.to_str().unwrap(), cwd: dir.to_str().unwrap(), level: "low", model: None, system: None };
    let err = run_claude_metered(cli2, "hang", Duration::from_millis(400), &tx2, &probe2, None).await.unwrap_err();
    drop(tx2);
    let _ = drain2.await;
    assert!(err.contains("规划超时"), "{err}");
}

/// TS: a planning CLI that has printed a whole successful result and does not end is out of time all the same, and
/// nothing it printed counts.
#[tokio::test]
async fn a_result_that_was_printed_before_the_time_ran_out_does_not_count() {
    let dir = crate::util::test_dir("planner-late-result");
    let js = "const say = m => process.stdout.write(JSON.stringify(m) + '\\n');\n\
              say({type:'stream_event', event:{type:'content_block_delta', delta:{type:'text_delta', text:'half a plan'}}});\n\
              say({type:'result', subtype:'success', is_error:false, result:'a whole plan'});\n\
              setInterval(() => {}, 1000);\n";
    #[cfg(windows)]
    let stub = {
        std::fs::write(dir.join("late.cjs"), js).unwrap();
        let cmd = dir.join("claude.cmd");
        std::fs::write(
            &cmd,
            "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\late.cjs\" %*\r\n",
        )
        .unwrap();
        cmd
    };
    #[cfg(unix)]
    let stub = {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join("claude");
        std::fs::write(&sh, format!("#!/usr/bin/env node\n{js}")).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        sh
    };
    let (tx, mut rx) = mpsc::channel(64);
    let said = tokio::spawn(async move {
        let mut said = String::new();
        while let Some(part) = rx.recv().await {
            if let Stream::Answer(text) = part {
                said.push_str(&text);
            }
        }
        said
    });
    let cli = Cli { executable: stub.to_str().unwrap(), cwd: dir.to_str().unwrap(), level: "low", model: None, system: None };
    // As long as the other stubs here have to answer.
    let result = run_claude_metered(cli, "goal", Duration::from_secs(15), &tx, &CliProbe::default(), None).await;
    drop(tx);
    assert_eq!(said.await.unwrap(), "half a plan", "it was read before the time ran out");
    assert_eq!(result, Err("规划超时，已丢弃未完成的输出。".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

// O4c-R M1: a goal a scheduled task set says so, and does not pose as the user speaking now.
#[test]
fn the_prompt_says_when_a_scheduled_task_set_the_goal() {
    let i = PlanInput { said_by: Some("定时任务「早会」（由用户设定）".into()), ..input("汇报进度", vec![]) };
    let prompt = planning_prompt(&i, &candidate_workers(&i.agents, "claude"));
    assert!(prompt.contains("[用户目标]\n（定时任务「早会」（由用户设定）到点发来的话，用户此刻不在说话）\n汇报进度"), "{prompt}");
}

/// See `in_git_hook`: a kernel started from a hook must not send the planner's git elsewhere.
#[tokio::test]
async fn a_planner_does_not_get_the_git_variables_of_a_hook() {
    let Some(probe) =
        crate::process::git::tests::in_git_hook(concat!(module_path!(), "::a_planner_does_not_get_the_git_variables_of_a_hook")).await
    else {
        return;
    };
    let own = probe.own();
    let spec =
        claude_spec(&probe.cli(), vec![], &own.to_string_lossy(), vec![], Duration::from_secs(60), Output::Capture(64 * 1024), false);
    assert!(process::spawn_async(spec).await.unwrap().wait().await.success());
    probe.check(&own, true);
}

/// A note stands where the role was, as it is, and the rule ends the list; nothing else changes.
#[test]
fn a_note_stands_in_for_the_role() {
    let mut i = input("实现 src/a.ts", vec!["改成 b".into()]);
    i.agents.push(json!({"id": "kimi", "name": "kimi", "displayName": "Kimi", "kind": "cli", "installed": true, "roleTag": "写手"}));
    let workers = candidate_workers(&i.agents, "claude");
    let plain = planning_prompt_parts(&i, &workers, &HashMap::new());
    let list = "- codex (Codex CLI, 工程师)\n- kimi (Kimi, 写手)";
    assert_eq!(plain.0.matches(list).count(), 1);
    // Of a member who is not in the list nothing is said, neither the rule.
    let of = |id: &str| HashMap::from([(id.to_string(), "员工，擅长：实现/文档，职责：写［界面］ 和 样式".to_string())]);
    assert_eq!(planning_prompt_parts(&i, &workers, &of("claude")), plain);
    let noted = planning_prompt_parts(&i, &workers, &of("codex"));
    let now =
        format!("- codex (Codex CLI, 员工，擅长：实现/文档，职责：写［界面］ 和 样式)\n- kimi (Kimi, 写手)\n{}", duty_block::PLAN_RULE);
    assert_eq!(noted, (plain.0.replace(list, &now), plain.1.replace(list, &now)));
}

/// Duties reach the request for a plan, and no other question to the supervisor's model.
#[tokio::test(flavor = "multi_thread")]
async fn duties_are_told_for_a_plan_but_not_for_a_direct_answer() {
    use crate::orchestrator::plan_gate_fixture_tests::{GOAL, LEAD, Office, answer, plan};
    let o = Office::new("api_boss", vec![answer("我在。"), plan("codex")]).await;
    o.organize(true, false, &[("api_boss", LEAD, None), ("codex", LEAD, None)]).await;
    o.state
        .db
        .call(|conn| {
            conn.execute("UPDATE org_positions SET duties_json = json_set(duties_json, '$.summary', '看管账本')", [])?;
            Ok(conn.execute("UPDATE org_members SET personal_duty = '只写测试'", [])?)
        })
        .await
        .unwrap();
    o.say("你好").await.unwrap();
    o.say(GOAL).await.unwrap();
    let asked = o.asked();
    assert_eq!(asked.len(), 2);
    for text in ["看管账本", "只写测试", "经理", "岗位职责"] {
        assert!(!asked[0].contains(text), "the direct answer was told {text}");
    }
    let list = format!("- codex (小码, 经理，职责：看管账本)\\n- gemini (小双, 长上下文分析专家)\\n{}\\n\\n", duty_block::PLAN_RULE);
    assert_eq!(asked[1].matches(&list).count(), 1, "{}", asked[1]);
    assert_eq!((asked[1].matches("看管账本").count(), asked[1].matches("只写测试").count()), (1, 0));
    o.end().await;
}

/// Started without containment, the supervisor's terminal says so at both ends, also when it had to be stopped.
#[tokio::test]
async fn a_degraded_planner_says_so() {
    let dir = crate::util::test_dir("planner-degraded");
    let result = "process.stdout.write(JSON.stringify({type:'result',subtype:'success',is_error:false,result:'好'})+'\\n')";
    let flood = "const b='x'.repeat(65535)+'\\n';const w=()=>{while(process.stdout.write(b));process.stdout.once('drain',w)};w()";
    let runs = [(result, 60, true), ("setInterval(()=>{},1000)", 1, true), (flood, 60, true), (result, 60, false)];
    for (script, limit, denied) in runs {
        std::fs::write(dir.join("stub.cjs"), script).unwrap();
        #[cfg(windows)]
        let stub = {
            let cmd = dir.join("claude.cmd");
            let line = "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\stub.cjs\" %*\r\n";
            std::fs::write(&cmd, line).unwrap();
            cmd
        };
        #[cfg(unix)]
        let stub = {
            use std::os::unix::fs::PermissionsExt;
            let sh = dir.join("claude");
            std::fs::write(&sh, format!("#!/bin/sh\nexec node \"{}\"\n", dir.join("stub.cjs").display())).unwrap();
            std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
            sh
        };
        let (tx, mut rx) = mpsc::channel(64);
        let cli = Cli { executable: stub.to_str().unwrap(), cwd: dir.to_str().unwrap(), level: "low", model: None, system: None };
        let run = async {
            let _denied = denied.then(crate::containment::denied::deny);
            let answer = run_claude_metered(cli, "goal", Duration::from_secs(limit), &tx, &CliProbe::default(), None).await;
            drop(tx);
            answer
        };
        // Read meanwhile, as the page does: the channel is short and the planner waits for room in it.
        let mut said = String::new();
        let shown = async {
            while let Some(piece) = rx.recv().await {
                if let Stream::Terminal(text) = piece {
                    said.push_str(&text);
                }
            }
        };
        let (answer, ()) = tokio::join!(run, shown);
        assert_eq!(answer.is_ok(), script == result, "{answer:?}");
        assert_eq!(answer.is_err_and(|e| e == PLANNER_OVERFLOW), script == flood);
        let (started, ended) = (said.find(&super::super::degraded::started()), said.find(&super::super::degraded::ended()));
        assert_eq!((started.is_some(), ended.is_some()), (denied, denied), "{:?}", crate::orchestrator::text::js_tail(&said, 400));
        assert!(!denied || started < ended);
    }
}
