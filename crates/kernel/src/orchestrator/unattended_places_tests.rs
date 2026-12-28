//! Every place that starts a program for a supervisor, makes the arguments of one, or chooses between the two kinds of
//! arguments, by file and function. While nobody watches, the arguments have to come from `unattended::cli_args`;
//! planning has its own, without any tool. A new place, or another use inside a known one (a prompt too long for the
//! command line, a retry), fails here until somebody has decided what an unattended turn does there: never
//! `direct::cli_args`. An entry is added only together with a black box that compares the arguments of that very start
//! (packages/kernel-conformance/test/schedule-read-only.test.ts).
//!
//! It reads names, not meanings. What it cannot see: a watched name imported under another one (its `use` line is
//! counted, so that shows as a new top-level entry; an import of a whole module or `process::Command as C` does not);
//! a macro that puts a name together; a helper around a known place that a second caller begins to use; a value of
//! `unattended` that is wrong before it reaches the choice; code in a file that is named like a test file; a program
//! somebody else is asked to start (npm, git). Those are left to the black boxes and to whoever reads the change.

use std::collections::BTreeMap;
use std::path::Path;

use crate::process::tests::killed_parent::code_only;

/// What is looked for, by the name it has in the lists below.
const WATCHED: [(&str, &str); 7] = [
    // Taken as a value or called, with or without a space.
    ("arguments", r"\bcli_args\b"),
    ("run_cli", r"\b(?:run_cli|direct_cli_spec)\b"),
    ("run_claude", r"\b(?:run_claude\w*|claude_spec|review_call_metered)\b"),
    // Any program at all: this kernel's `Spec`, the one of a terminal, the standard library's and its like.
    ("start", r"\b\w*(?:Spec|Command|CommandBuilder)\s*::\s*new\b"),
    ("chosen", r"\bif\s+(?:ask\s*\.\s*)?unattended\s*\{\s*super\s*::\s*unattended\s*::\s*cli_args\b"),
    ("waits", r"\bif\s+unattended\s*&&\s*super\s*::\s*unattended\s*::\s*must_wait\b"),
    ("nobody there", r"\bunattended\s*:\s*request\s*\.\s*scheduled\s*&&\s*!\s*request\s*\.\s*started_by_user\b"),
];

/// The watched names in the product's code of `text`: under each name of `WATCHED` the functions it stands in (empty
/// outside of any) and how often. Only a module that is itself compiled for tests alone is left out, not what follows it.
fn places(text: &str) -> BTreeMap<(&'static str, String), usize> {
    let code = code_only(&text.replace("\r\n", "\n"));
    let only_for_tests =
        regex::Regex::new(r"#\[cfg\((?:all\(\s*)?test\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{").unwrap();
    let tests: Vec<usize> = only_for_tests.find_iter(&code).map(|m| m.end() - 1).collect();
    let mut hits: Vec<(usize, &str)> = Vec::new();
    for (name, pattern) in WATCHED {
        hits.extend(regex::Regex::new(pattern).unwrap().find_iter(&code).map(|m| (m.start(), name)));
    }
    hits.sort_unstable();
    let functions = regex::Regex::new(r"\bfn\s+(\w+)").unwrap();
    let mut functions = functions.captures_iter(&code).map(|c| (c.get(0).unwrap().start(), c[1].to_string())).peekable();
    let mut hits = hits.into_iter().peekable();
    // What each open brace belongs to: a function, tests, or anything else; and the parentheses open before it.
    let mut open: Vec<(Option<String>, bool, i32)> = Vec::new();
    let (mut coming, mut depth) = (None, 0);
    let mut found = BTreeMap::new();
    for (at, c) in code.char_indices() {
        if let Some((_, name)) = functions.next_if(|(start, _)| *start == at) {
            coming = Some(name);
        }
        while let Some((_, what)) = hits.next_if(|(start, _)| *start == at) {
            if !open.iter().any(|(_, tests, _)| *tests) {
                let inner = open.iter().rev().find_map(|(name, ..)| name.clone());
                *found.entry((what, coming.clone().or(inner).unwrap_or_default())).or_insert(0) += 1;
            }
        }
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            // One among the parameters is a pattern, not yet the body.
            '{' => {
                let name = if depth == 0 { coming.take() } else { None };
                open.push((name, tests.contains(&at), std::mem::take(&mut depth)));
            }
            '}' => depth = open.pop().expect("the braces of the code are understood").2,
            // A declaration without a body; not the one in `[u8; 4]`.
            ';' if depth == 0 => coming = None,
            _ => {}
        }
    }
    assert!(open.is_empty(), "the braces of the code are not understood");
    found
}

fn walk(dir: &Path, root: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if path.is_dir() {
            walk(&path, root, found);
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") && !name.contains("/tests/") {
            for ((what, function), times) in places(&std::fs::read_to_string(&path).unwrap()) {
                found.push(format!("{what}: {name} {function} {times}"));
            }
        }
    }
}

#[test]
fn every_place_that_starts_a_supervisor_is_known() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    walk(&src, &src, &mut found);
    found.sort_unstable();
    let known = [
        "arguments: orchestrator/compact.rs  1",
        "arguments: orchestrator/compact.rs fast_inference 2",
        "arguments: orchestrator/direct.rs by_stdin 2",
        "arguments: orchestrator/direct.rs cli_args 1",
        "arguments: orchestrator/direct.rs generate 2",
        "arguments: orchestrator/receipt.rs cli_args 1",
        "arguments: orchestrator/receipt.rs takes_model 1",
        "arguments: orchestrator/receipt.rs worker_args 1",
        "arguments: orchestrator/unattended.rs cli_args 2",
        "arguments: orchestrator/unattended.rs must_wait 2",
        "chosen: orchestrator/compact.rs fast_inference 1",
        "chosen: orchestrator/direct.rs generate 1",
        "nobody there: orchestrator/chat.rs orchestrate 1",
        "run_claude: orchestrator/batch_review.rs review_candidate 1",
        "run_claude: orchestrator/planner.rs build_draft 1",
        "run_claude: orchestrator/planner.rs claude_spec 1",
        "run_claude: orchestrator/planner.rs review_call_metered 2",
        "run_claude: orchestrator/planner.rs run_claude_metered 2",
        "run_claude: orchestrator/planner.rs run_claude_with 2",
        "run_cli: orchestrator/compact.rs  1",
        "run_cli: orchestrator/compact.rs fast_inference 1",
        "run_cli: orchestrator/direct.rs direct_cli_spec 1",
        "run_cli: orchestrator/direct.rs generate 1",
        "run_cli: orchestrator/direct.rs run_cli 2",
        "start: cli.rs first_line_of 1",
        "start: consent.rs run_package_scripts 1",
        "start: install.rs run_install 1",
        "start: orchestrator/direct.rs direct_cli_spec 1",
        "start: orchestrator/planner.rs claude_spec 1",
        "start: orchestrator/preflight.rs prepared_checks 1",
        "start: orchestrator/review.rs run_trusted_checks 1",
        "start: orchestrator/worker.rs execute 1",
        "start: process/git.rs spec 1",
        "start: process/mod.rs batch_command 1",
        "start: process/mod.rs command_for 2",
        "start: process/mod.rs start_pipe_shim_or_degrade 1",
        "start: pty.rs start 2",
        "start: util.rs dir_link 1",
        "start: util.rs icacls 1",
        "start: worktree.rs run_setup_commands 1",
        "waits: orchestrator/chat.rs answer_or_plan 1",
    ];
    let (new, gone): (Vec<_>, Vec<_>) = (
        found.iter().filter(|f| !known.contains(&f.as_str())).collect(),
        known.iter().filter(|k| !found.iter().any(|f| f == *k)).collect(),
    );
    assert!(new.is_empty() && gone.is_empty(), "not known: {new:#?}\nno longer there: {gone:#?}");
}

#[test]
fn a_place_is_seen_however_it_is_written() {
    let seen = |text: &str| places(text).into_iter().map(|((what, f), n)| format!("{what} {f} {n}")).collect::<Vec<_>>();
    // After the tests of a file, and in any function: the same name elsewhere is another place.
    let tests = "#[cfg(test)]\nmod tests {\n    fn t() { cli_args(); let c = '}'; }\n}\n";
    assert_eq!(seen(&format!("{tests}fn by_stdin() {{ super::direct::cli_args(id); }}")), ["arguments by_stdin 1"]);
    assert!(seen(tests).is_empty());
    assert!(seen("#[cfg(test)]\n#[path = \"x\"]\npub(crate) mod t { fn t() { run_cli(); } }").is_empty());
    assert_eq!(seen("#[cfg(not(test))]\nmod t { fn t() { run_cli(); } }"), ["run_cli t 1"]);
    // Not called but passed on; under another name; with a space.
    assert_eq!(seen("fn x() { let f = cli_args; f(1); }"), ["arguments x 1"]);
    assert_eq!(seen("use super::direct::{\n    cli_args as args_of,\n};"), ["arguments  1"]);
    assert_eq!(seen("fn x() { super::direct::run_cli (a); }"), ["run_cli x 1"]);
    // Any program.
    assert_eq!(seen("fn x() { std::process::Command::new(\"claude\"); }"), ["start x 1"]);
    assert_eq!(seen("fn x(a: [u8; 2], B { c }: B) { tokio::process::Command :: new(a); PtySpec::new(a); Spec::new(a) }"), ["start x 3"]);
    // The choice turned round is not the choice.
    let choice = |how: &str| seen(&format!("fn x() {{ if {how} {{ super::unattended::cli_args(a) }} else {{ b }} }}"));
    assert_eq!(choice("ask.unattended"), ["arguments x 1", "chosen x 1"]);
    for turned in ["!ask.unattended", "false && ask.unattended", "ask.unattended && false"] {
        assert_eq!(choice(turned), ["arguments x 1"], "{turned}");
    }
    // Neither words nor remarks.
    assert!(seen("fn x() { let a = \"cli_args(\"; /* run_cli */ } // Command::new").is_empty());
}
