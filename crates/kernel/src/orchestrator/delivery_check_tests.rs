//! `delivery_check_fixture.json` holds requests, answers and what the TypeScript kernel's
//! `verifyTaskDelivery` returned for them over a workspace with `out/pic.png`, `page.html`, an
//! empty `empty.ts` and `.env`; the same workspace is made here.

use serde_json::Value;

use super::*;

fn name(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "text",
        Kind::Link => "link",
        Kind::Image => "image",
        Kind::HtmlSvg => "html_svg",
        Kind::File => "file",
    }
}

#[test]
fn answers_are_checked_as_in_the_typescript_kernel() {
    let ws = crate::util::test_dir("delivery-check");
    std::fs::create_dir_all(ws.join("out")).unwrap();
    std::fs::write(ws.join("out/pic.png"), "x").unwrap();
    std::fs::write(ws.join("page.html"), "<html></html>").unwrap();
    std::fs::write(ws.join("empty.ts"), "").unwrap();
    std::fs::write(ws.join(".env"), "A=1").unwrap();
    let cases: Vec<Value> = serde_json::from_str(include_str!("delivery_check_fixture.json")).unwrap();
    for case in cases {
        let (goal, answer) = (case["goal"].as_str().unwrap(), case["answer"].as_str().unwrap());
        let outcome = check_answer(goal, answer, &ws.to_string_lossy());
        let expected: Vec<&str> = outcome.expected.iter().map(|k| name(*k)).collect();
        assert_eq!(outcome.passed, case["passed"] == true, "{goal} / {answer}");
        assert_eq!(serde_json::json!(expected), case["expected"], "{goal}");
        assert_eq!(outcome.summary, case["summary"].as_str().unwrap(), "{goal} / {answer}");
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
