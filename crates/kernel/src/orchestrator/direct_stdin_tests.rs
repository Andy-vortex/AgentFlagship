//! A supervisor prompt that does not fit on the command line (O3-F2b), against stand-in CLIs: small node
//! scripts, started the way an installed CLI is. No real CLI, nothing leaves this computer.

use super::*;
use crate::orchestrator::exit_confirm::test_state;
use std::path::{Path, PathBuf};

/// Only against a test that hangs; not an assertion on how fast the product is.
const HANG_GUARD: Duration = Duration::from_secs(60);

/// Says `text` as the answer, in Claude's stream-json.
const SAY: &str = "const fs=require('fs');\
    const say=t=>fs.writeSync(1,JSON.stringify({type:'result',subtype:'success',is_error:false,result:t})+'\\n');\
    const seen=s=>JSON.stringify({argv:process.argv.slice(2),stdin:s.length,sha:require('crypto').createHash('sha256').update(s).digest('hex')});\n";

/// Installs `script` as the CLI `name`, the way npm does it on this system.
pub(crate) fn stand_in(dir: &Path, name: &str, script: &str) -> PathBuf {
    std::fs::write(dir.join(format!("{name}.cjs")), format!("{SAY}{script}")).unwrap();
    #[cfg(windows)]
    {
        let cmd = dir.join(format!("{name}.cmd"));
        let shim = format!(
            "@ECHO off\r\nSET \"_prog=node\"\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\{name}.cjs\" %*\r\n"
        );
        std::fs::write(&cmd, shim).unwrap();
        cmd
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let sh = dir.join(name);
        std::fs::write(&sh, format!("#!/bin/sh\nexec node \"{}\" \"$@\"\n", dir.join(format!("{name}.cjs")).display())).unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        sh
    }
}

/// More than any system takes (macOS: 1 MiB for all arguments), with everything that a wrong encoding, quoting or line-end
/// rule would change.
fn long_prompt() -> String {
    let prompt = "一段很长的对话 “引号” \"quoted\" \\back\\slash\\ 😀 %PATH% !x!\r\n第二行\n\t".repeat(20_000);
    assert!(prompt.len() > 1024 * 1024 && prompt.encode_utf16().count() > 60_000);
    prompt
}

async fn ask(tag: &str, id: &str, script: &str, prompt: &str, limit: Duration) -> Option<String> {
    let (dir, state) = test_state(tag);
    let exe = stand_in(&dir, id, script);
    ask_at(&state, &dir, id, &exe, prompt, limit).await
}

async fn ask_at(state: &Shared, dir: &Path, id: &str, exe: &Path, prompt: &str, limit: Duration) -> Option<String> {
    let cwd = dir.to_string_lossy().into_owned();
    let usage = CliUsage {
        cwd: &cwd,
        limit,
        est_prompt: 0,
        meter_prompt: None,
        model: None,
        prompt_chars: crate::orchestrator::text::js_len(prompt),
        by_stdin: by_stdin(id, prompt, &cwd, None),
        instead: "",
    };
    let args = cli_args(id, prompt, &cwd, None).unwrap();
    let mut live = Live::quiet(state, "s");
    let exe = exe.to_string_lossy();
    let run = run_cli(state, id, &exe, args, &mut live, &usage);
    tokio::time::timeout(HANG_GUARD * 2, run).await.expect("the supervisor's run never ended")
}

fn sha(text: &str) -> String {
    use sha2::Digest;
    crate::util::hex(&sha2::Sha256::digest(text.as_bytes()))
}

const TELL: &str = "const s=fs.readFileSync(0);";

#[tokio::test]
async fn a_long_prompt_arrives_whole_on_standard_input() {
    let prompt = long_prompt();
    for (id, script) in [("claude", format!("{TELL}say(seen(s));")), ("codex", format!("{TELL}fs.writeSync(1,'codex\\n'+seen(s)+'\\n');"))]
    {
        let answer = ask(&format!("stdin-long-{id}"), id, &script, &prompt, HANG_GUARD).await.expect("an answer");
        let got: Value = serde_json::from_str(answer.trim()).unwrap_or_else(|e| panic!("{id}: {e}: {answer}"));
        assert_eq!((got["stdin"].as_u64(), got["sha"].as_str()), (Some(prompt.len() as u64), Some(sha(&prompt).as_str())), "{id}");
        let argv: Vec<&str> = got["argv"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        match id {
            "claude" => assert_eq!(argv[..3], ["-p", "--effort", "low"]),
            _ => assert_eq!(argv.last(), Some(&"-")),
        }
        assert!(argv.iter().all(|a| !a.contains("一段")), "{id}: the prompt went by argument as well");
    }
}

#[tokio::test]
async fn a_prompt_that_fits_stays_an_argument_and_standard_input_is_empty() {
    let prompt = "短的 \"问题\"\n第二行";
    let script = format!("{TELL}say(seen(s));");
    let answer = ask("stdin-short", "claude", &script, prompt, HANG_GUARD).await.expect("an answer");
    let got: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(got["stdin"], 0);
    assert_eq!(
        got["argv"],
        json!(["-p", prompt, "--effort", "low", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
    );
}

/// The CLI writes more than all buffers between us hold (the pipe, 64 pieces of 16 KiB) before it reads a
/// byte, and the prompt is more than its pipe holds: writing first and reading then never ends.
#[tokio::test]
async fn a_cli_that_speaks_before_it_listens_is_heard() {
    let prompt = long_prompt();
    let script =
        format!("for(let i=0;i<64;i++)fs.writeSync(1,JSON.stringify({{type:'system',pad:'x'.repeat(65536)}})+'\\n');{TELL}say(seen(s));");
    let answer = ask("stdin-loud", "claude", &script, &prompt, HANG_GUARD).await.expect("stuck until the time limit");
    let got: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(got["sha"], json!(sha(&prompt)));
}

/// Answers and leaves without having read: the answer was paid for and is kept.
#[tokio::test]
async fn a_cli_that_never_reads_can_still_answer() {
    let answer = ask("stdin-deaf", "claude", "say('没读也答了');", &long_prompt(), HANG_GUARD).await;
    assert_eq!(answer.as_deref(), Some("没读也答了"));
}

/// Closes its output and stays, input unread: it ends at its time limit, as it would without input.
#[tokio::test]
async fn a_cli_that_neither_reads_nor_leaves_ends_at_its_time_limit() {
    let script = "setInterval(()=>{},1000);";
    assert_eq!(ask("stdin-stuck", "claude", script, &long_prompt(), Duration::from_secs(3)).await, None);
}

/// Stopped for writing too much while our own write is still waiting for it.
#[tokio::test]
async fn an_endless_answer_is_cut_off_while_the_prompt_is_still_unread() {
    let script = "const c='x'.repeat(1<<20)+'\\n';for(;;)fs.writeSync(1,c);";
    assert_eq!(ask("stdin-endless", "claude", script, &long_prompt(), HANG_GUARD).await, None);
}

/// A CLI without a documented way in is started once, not at all here: nothing ran and nothing was charged.
#[tokio::test]
async fn other_clis_are_not_started_with_a_prompt_that_does_not_fit() {
    let (dir, state) = test_state("stdin-none");
    let exe = stand_in(&dir, "grok", "fs.writeFileSync(__filename+'.ran','');say('x');");
    assert_eq!(ask_at(&state, &dir, "grok", &exe, &long_prompt(), HANG_GUARD).await, None);
    assert!(!dir.join("grok.cjs.ran").exists());
}

/// Nobody watches a turn that a scheduled task began: however long its prompt is, whatever is started for it is held to
/// reading by its arguments. The two that take a prompt this way, the answer and the summary, against the user's own turn.
#[tokio::test]
async fn with_nobody_there_a_prompt_that_does_not_fit_starts_nobody_who_is_not_held_to_reading() {
    let (dir, state) = test_state("stdin-alone");
    let script = format!("{TELL}fs.appendFileSync(__dirname+'/runs',JSON.stringify(process.argv.slice(2))+'\\n');say('答');");
    let exe = stand_in(&dir, "claude", &script);
    let cli = json!({"id": "claude", "name": "claude", "displayName": "Claude", "kind": "cli", "installed": true, "executablePath": exe});
    *state.cli_store.write().unwrap() = vec![cli.clone()];
    let (agents, policy, cwd) = ([cli], json!({}), dir.to_string_lossy().into_owned());
    let held = crate::orchestrator::unattended::cli_args("claude", "").unwrap()[2..].to_vec();
    let long = long_prompt();
    for (unattended, goal) in [(false, "短的"), (true, "短的"), (false, &long), (true, &long)] {
        let ask = Ask {
            session_id: "s",
            workspace: &cwd,
            supervisor: "claude",
            agents: &agents,
            goal,
            said_by: None,
            unattended,
            session_memory: "",
            status_inquiry: false,
            policy: &policy,
        };
        let mut live = Live::quiet(&state, "s");
        let both = async {
            let answer = generate(&state, &ask, &mut live).await;
            crate::orchestrator::compact::fast_inference(&state, "s", &cwd, "claude", ("总结", goal), unattended).await;
            answer
        };
        let answer = tokio::time::timeout(HANG_GUARD * 2, both).await.expect("the supervisor's run never ended");
        let runs = std::fs::read_to_string(dir.join("runs")).unwrap_or_default();
        let _ = std::fs::remove_file(dir.join("runs"));
        let runs: Vec<Vec<String>> = runs.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let fits = goal.len() < 100;
        if !unattended || fits {
            assert_eq!((answer.as_deref(), runs.len()), (Some("答"), 2), "unattended {unattended}, fits {fits}");
        }
        for args in &runs {
            assert_eq!(args.ends_with(&held), unattended, "fits {fits}: {:?}", &args[args.len().saturating_sub(held.len())..]);
        }
    }
}

/// A batch file that is no npm shim: no prompt of several lines goes through cmd.exe.
#[cfg(windows)]
#[tokio::test]
async fn a_batch_file_gets_the_prompt_on_standard_input() {
    let (dir, state) = test_state("stdin-batch");
    stand_in(&dir, "inner", &format!("{TELL}say(seen(s));"));
    let bat = dir.join("claude.bat");
    std::fs::write(&bat, "@echo off\r\ncall node inner.cjs %*\r\n").unwrap();
    let prompt = "两行\n提示词";
    let answer = ask_at(&state, &dir, "claude", &bat, prompt, HANG_GUARD).await.expect("an answer");
    assert_eq!(serde_json::from_str::<Value>(&answer).unwrap()["sha"], json!(sha(prompt)));
}
