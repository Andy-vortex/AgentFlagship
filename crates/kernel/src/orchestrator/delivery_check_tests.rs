//! `delivery_check_fixture.json` holds what the TypeScript kernel's `verifyTaskDelivery` returned:
//! `answers` for direct answers over a workspace with `out/pic.png`, `page.html`, an empty
//! `empty.ts` and `.env`; `tasks` (input and whole result) for worker deliveries over a work tree
//! that also has `src/a.ts`. The same folders are made here.

use serde_json::{Value, json};

use super::*;

fn fixture() -> Value {
    serde_json::from_str(include_str!("delivery_check_fixture.json")).unwrap()
}

#[test]
fn answers_are_checked_as_in_the_typescript_kernel() {
    let ws = crate::util::test_dir("delivery-check");
    std::fs::create_dir_all(ws.join("out")).unwrap();
    std::fs::write(ws.join("out/pic.png"), "x").unwrap();
    std::fs::write(ws.join("page.html"), "<html></html>").unwrap();
    std::fs::write(ws.join("empty.ts"), "").unwrap();
    std::fs::write(ws.join(".env"), "A=1").unwrap();
    for case in fixture()["answers"].as_array().unwrap() {
        let (goal, answer) = (case["goal"].as_str().unwrap(), case["answer"].as_str().unwrap());
        let outcome = check_answer(goal, answer, &ws.to_string_lossy());
        let expected: Vec<&str> = outcome.expected.iter().map(|k| k.as_str()).collect();
        assert_eq!(outcome.passed, case["passed"] == true, "{goal} / {answer}");
        assert_eq!(json!(expected), case["expected"], "{goal}");
        assert_eq!(outcome.summary, case["summary"].as_str().unwrap(), "{goal} / {answer}");
    }
}

#[test]
fn worker_deliveries_are_checked_as_in_the_typescript_kernel() {
    let ws = crate::util::test_dir("delivery-check-task");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(ws.join("out")).unwrap();
    std::fs::write(ws.join("src/a.ts"), "export const a = 1;\n").unwrap();
    std::fs::write(ws.join("out/pic.png"), "xx").unwrap();
    std::fs::write(ws.join("page.html"), "<html></html>").unwrap();
    std::fs::write(ws.join("empty.ts"), "").unwrap();
    std::fs::write(ws.join(".env"), "A=1").unwrap();
    let cases = fixture()["tasks"].as_array().unwrap().clone();
    assert!(cases.len() >= 7);
    for case in cases {
        let input = &case["input"];
        let text = |k: &str| input[k].as_str().unwrap_or_default();
        let targets: Vec<String> = input["targetFiles"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect();
        let files = input["files"].as_array().unwrap().clone();
        let request = Request {
            title: text("title"),
            spec: text("executionSpec"),
            goal: text("userGoal"),
            targets: &targets,
            output: text("outputExcerpt"),
            files: &files,
            roots: vec![ws.to_path_buf()],
        };
        assert_eq!(verify(&request), case["result"], "{}", text("title"));
    }
}

#[test]
fn the_receipt_field_needs_every_key_of_the_contract() {
    let full =
        verify(&Request { title: "", spec: "", goal: "", targets: &[], output: "已经完成全部工作。", files: &[], roots: vec![] });
    assert_eq!(receipt_field(&full), Some(full.clone()));
    for key in ["passed", "expectedKinds", "checks", "missingLabels", "links", "landedAssets", "summary"] {
        let mut partial = full.clone();
        partial.as_object_mut().unwrap().remove(key);
        assert_eq!(receipt_field(&partial), None, "{key}");
    }
    let mut failed = full.clone();
    add_readback_failure(&mut failed, "a.json:1:2 JSON 语法错误");
    assert_eq!(failed["passed"], false);
    assert_eq!(failed["summary"], "强制回读：a.json:1:2 JSON 语法错误");
    assert_eq!(failed["missingLabels"], json!(["工作树回读"]));
    assert_eq!(
        failed["checks"].as_array().unwrap().last().unwrap(),
        &json!({"kind": "file", "label": "工作树回读", "required": true, "ok": false, "detail": "a.json:1:2 JSON 语法错误"})
    );
    assert!(receipt_field(&failed).is_some());
}

#[test]
fn links_are_written_as_the_url_parser_writes_them() {
    assert_eq!(clean_url("https://GitHub.com").as_deref(), Some("https://github.com/"));
    assert_eq!(clean_url("https://例子.测试/路径?q=1).").as_deref(), Some("https://xn--fsqu00a.xn--0zwm56d/%E8%B7%AF%E5%BE%84?q=1"));
    assert_eq!(clean_url("http://localhost:3000/x").as_deref(), Some("http://localhost:3000/x"));
    assert_eq!(clean_url("http://127.0.0.1:8080").as_deref(), Some("http://127.0.0.1:8080/"));
    for bad in ["https://example.com/x", "https://intranet/x", "https://a.com/.../x", "https://[::1]/"] {
        assert_eq!(clean_url(bad), None, "{bad}");
    }
}

#[test]
fn aliases_of_credential_files_and_streams_do_not_count() {
    let ws = crate::util::test_dir("delivery-check-alias");
    std::fs::write(ws.join(".env"), "A=1").unwrap();
    std::fs::write(ws.join("pic.png"), "x").unwrap();
    let roots = vec![ws.to_path_buf()];
    assert_eq!(existing_asset("pic.png", &roots), Some(("pic.png".into(), 1)));
    assert_eq!(existing_asset("./pic.png", &roots), Some(("pic.png".into(), 1)));
    for name in [".env", ".env::$DATA", ".env.", ".env ", "pic.png::$DATA", "pic.png:x", "pic.png.", "../pic.png", "/pic.png"] {
        assert_eq!(existing_asset(name, &roots), None, "{name:?}");
    }
}

/// An 8.3 short name reaches the long one on Windows; the real name decides.
#[cfg(windows)]
#[test]
fn a_short_name_of_a_credential_file_does_not_count() {
    use std::os::windows::process::CommandExt;
    let ws = crate::util::test_dir("delivery-check-short");
    std::fs::write(ws.join(".env"), "A=1").unwrap();
    std::fs::write(ws.join("credentials.json"), "{}").unwrap();
    let listing = std::process::Command::new("cmd")
        .args(["/c", "dir", "/x", "/a"])
        .current_dir(&*ws)
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .unwrap();
    let listing = String::from_utf8_lossy(&listing.stdout).into_owned();
    let shorts: Vec<String> = [".env", "credentials.json"]
        .into_iter()
        .filter_map(|long| {
            listing.lines().find_map(|line| match line.split_whitespace().collect::<Vec<_>>().as_slice() {
                [.., short, name] if *name == long && short.contains('~') => Some(short.to_string()),
                _ => None,
            })
        })
        .collect();
    if shorts.is_empty() {
        eprintln!("SKIPPED short-name aliases: the volume of {} gives no 8.3 short names", ws.display());
    }
    for short in shorts {
        eprintln!("short-name alias checked: {short}");
        assert_eq!(existing_asset(&short, std::slice::from_ref(&ws.to_path_buf())), None, "{short}");
    }
}

#[cfg(unix)]
#[test]
fn a_linked_folder_out_of_the_workspace_does_not_count() {
    let ws = crate::util::test_dir("delivery-check-link");
    let outside = crate::util::test_dir("delivery-check-outside");
    std::fs::write(outside.join("pic.png"), "x").unwrap();
    std::os::unix::fs::symlink(&*outside, ws.join("out")).unwrap();
    let outcome = check_answer("帮我画一张图片", "已生成到 out/pic.png", &ws.to_string_lossy());
    assert!(!outcome.passed);
    assert!(outcome.needs_artifact());
}

#[tokio::test]
async fn the_worker_check_takes_its_inputs_as_ops_receipts_does() {
    use super::super::receipt::Exit;
    let ws = crate::util::test_dir("delivery-check-input");
    let ctx = crate::worktree::Context {
        is_git_worktree: true,
        workspace_path: ws.to_path_buf(),
        execution_path: ws.to_path_buf(),
        branch_name: None,
        base_commit: None,
        shared_links: vec![],
        setup_notes: vec![],
    };
    let exit = Exit { code: Some(0), timed_out: false, started: true };
    let thread = json!({"id": "th", "title": "整理", "executionSpec": "线程规范", "targetFiles": ["out/report.md"]});
    let check = |task: Value, goal: &'static str| {
        let (thread, ctx, exit) = (thread.clone(), &ctx, &exit);
        async move {
            let input = ReceiptInput {
                thread: &thread,
                task: &task,
                ctx: Some(ctx),
                exit,
                log: "",
                aborted: false,
                checkpoint: false,
                started_at: 0,
                agent: "codex",
                goal,
                prior: &[],
                assistant: "",
            };
            check_task(&input, &[], "已经整理完毕，结论见上。").await
        }
    };
    // A writing task: the thread's target files, the task's own spec, no user goal.
    let writing = check(json!({"role": "implement", "writeScope": ["out"], "executionSpec": "生成一张海报"}), "给出官网链接").await;
    assert_eq!(writing["expectedKinds"], json!(["text", "image", "file"]));
    assert_eq!(writing["passed"], false);
    // No write scope: the user's goal counts, the thread's spec stands in.
    let open = check(json!({"role": "implement"}), "给出官网链接").await;
    assert_eq!(open["expectedKinds"], json!(["text", "link", "file"]));
    // A read-only task has no target files and no goal.
    for task in [json!({"role": "verify"}), json!({"role": "implement", "writeScope": []})] {
        let read_only = check(task, "给出官网链接").await;
        assert_eq!(read_only["expectedKinds"], json!(["text"]));
        assert_eq!(read_only["passed"], true);
        assert!(receipt_field(&read_only).is_some());
    }
}

/// What a worker writes to a reserved device name (`nul`, `con`, `com1.txt` …) is not on disk:
/// it is never counted as a delivered file.
#[test]
fn reserved_device_names_are_not_delivered_files() {
    let ws = crate::util::test_dir("delivery-check-device");
    let roots = vec![ws.to_path_buf()];
    for name in ["nul", "NUL", "con", "prn", "aux", "com1", "lpt1", "nul.txt", "docs/con.md", "COM9.png", "lpt9.txt"] {
        assert_eq!(existing_asset(name, &roots), None, "{name}");
    }
    let outcome = check_answer("帮我生成一张图片", "已保存到 nul.png", &ws.to_string_lossy());
    assert!(!outcome.passed, "{}", outcome.summary);
}

// Not a link: the member changed the case of the name, and nobody told Git.
#[test]
fn a_name_that_leads_to_another_one_is_told_with_both_reasons() {
    let mut check = json!({});
    add_readback_failure(&mut check, "src/Readme.md 不是工作树内的普通文件");
    let said = check["summary"].as_str().unwrap();
    assert!(said.contains("src/Readme.md") && said.contains("链接") && said.contains("大小写"), "{said}");
    assert_eq!(check["checks"][0]["detail"], json!(said.strip_prefix("强制回读：").unwrap()));
}

// The member works on after this: it has to be told what to do otherwise, not to look for the file.
#[cfg(windows)]
#[test]
fn a_name_that_windows_changes_is_told_as_that_to_the_member() {
    for why in ["无法回读，请确认文件在本次工作树内且可读取", "不是工作树内的普通文件"] {
        for (name, usable) in [("src/尾点.", false), ("src /a.txt", false), ("src/a.txt", true)] {
            let mut check = json!({});
            add_readback_failure(&mut check, &format!("{name} {why}"));
            let said = check["summary"].as_str().unwrap();
            assert!(said.contains(name) && said.contains(why) == usable && said.contains("请换个名字再做") != usable, "{said}");
        }
    }
}
