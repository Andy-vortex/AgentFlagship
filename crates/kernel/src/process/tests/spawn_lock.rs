//! The kernel-wide spawn lock: every child is created with it, it is free again whatever became of the
//! start, and nobody else takes it.
//!
//! Nothing here waits for the lock. A thread knows whether it has it (`containment::held`), so a lock that
//! is not given back is seen at once and does not hang the test.

use super::killed_parent::code_only;
use super::*;
use std::cell::Cell;

thread_local! { static AT_CREATION: Cell<Option<bool>> = const { Cell::new(None) }; }

/// Called by `create` right after the system created the child.
pub(super) fn seen_at_creation() {
    AT_CREATION.set(Some(crate::containment::held::here()));
}

fn program(path: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(path);
    command.args(["-e", "0"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

#[test]
fn a_child_is_created_with_the_lock_and_registered_before_it_is_free() {
    AT_CREATION.set(None);
    crate::containment::held::when_registered();
    let (mut child, known) = create(&mut program(node_path())).unwrap();
    assert_eq!(AT_CREATION.get(), Some(true), "created without the lock");
    // The same of a terminal: `pty::tests::a_terminal_is_registered_before_the_spawn_lock_is_free`.
    assert_eq!(crate::containment::held::when_registered(), Some(true), "registered without the lock");
    assert!(!crate::containment::held::here(), "still held after a start that worked");
    assert!(crate::containment::is_known_child(child.id()));
    child.wait().unwrap();
    drop(known);
}

#[test]
fn a_start_that_fails_gives_the_lock_back() {
    let missing = crate::util::test_dir("no-program").join("missing");
    assert!(create(&mut program(&missing)).is_err());
    assert!(!crate::containment::held::here(), "still held after a start that failed");
    // What every caller does then: it starts something else instead.
    let (mut child, _known) = create(&mut program(node_path())).unwrap();
    child.wait().unwrap();
}

/// The code of `text`, its tests left out.
fn product(text: &str) -> String {
    let code = code_only(&text.replace("\r\n", "\n"));
    let mut parts = code.split("#[cfg(test)]\nmod tests {");
    let mut code = parts.next().unwrap().to_string();
    for part in parts {
        // Only the module is left out: what stands behind it is product code again.
        let mut open = 1;
        let end = part.find(|c| {
            open += i32::from(c == '{') - i32::from(c == '}');
            open == 0
        });
        code.push_str(&part[end.expect("the module ends")..]);
    }
    code
}

/// What stands before and after each `name` in `code` that is not a part of a longer one.
fn named<'a>(code: &'a str, name: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let around = code.match_indices(name).map(move |(at, _)| (&code[..at], &code[at + name.len()..]));
    around.filter(move |(before, after)| !before.ends_with(word) && !after.starts_with(word))
}

/// How often `text` takes the lock.
fn takes(text: &str) -> usize {
    named(&product(text), "spawn_lock")
        .filter(|(before, _)| !before.trim_end().ends_with("fn"))
        // `use a::spawn_lock` and `use a::{spawn_lock, b}` only bring it in; a name that is passed on is a use, and
        // so is another name for it, under which nobody would find it again.
        .filter(|(before, after)| {
            let statement = before.rsplit([';', '}']).next().unwrap().trim_start();
            let import = ["use ", "pub use ", "pub(crate) use "].iter().any(|import| statement.starts_with(import));
            !import || after.split_whitespace().next() == Some("as")
        })
        .count()
}

#[test]
fn a_taken_lock_is_counted_and_a_mention_is_not() {
    for (text, count) in [
        ("let _a = crate::containment::spawn_lock();", 1),
        ("f(containment::spawn_lock ()); let g = spawn_lock;", 2),
        ("use x::spawn_lock; let _a = spawn_lock();", 1),
        ("pub use x::{a, spawn_lock};", 0),
        ("use x::spawn_lock as other; let _a = other();", 1),
        ("pub(crate) use x::{a, spawn_lock\n as other};", 1),
        ("pub fn spawn_lock() -> G { x }", 0),
        ("// spawn_lock()\nlet a = \"spawn_lock()\"; my_spawn_lock(); spawn_locked();", 0),
        ("#[cfg(test)]\nmod tests { fn t() { spawn_lock(); } }", 0),
        ("#[cfg(test)]\nmod tests { fn t() { spawn_lock(); } }\nfn f() { spawn_lock(); }", 1),
    ] {
        assert_eq!(takes(text), count, "{text}");
    }
}

#[test]
fn only_two_places_take_the_spawn_lock() {
    /// Every file with product code, as often as `count` says.
    fn visit(dir: &Path, root: &Path, count: &dyn Fn(&str) -> usize, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" && name != "target" {
                    visit(&path, root, count, found);
                }
            } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                let file = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                found.extend((0..count(&std::fs::read_to_string(&path).unwrap())).map(|_| file.clone()));
            }
        }
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let all = |count: &dyn Fn(&str) -> usize| {
        let mut found = Vec::new();
        visit(crates, crates, count, &mut found);
        found.sort();
        found
    };
    assert_eq!(
        all(&takes),
        ["kernel/src/process/mod.rs", "kernel/src/pty.rs"],
        "only `process::create` and `PtyManager::start` take the spawn lock. Whoever has it must wait for no other lock and \
         for no child, must not start anything else instead of what failed (the lock is not reentrant: the thread would wait \
         for itself, and every later start for that thread), and must have registered the child before giving it back. Start \
         a child through `process::create` instead of taking the lock somewhere else."
    );
    assert_eq!(
        all(&|text| named(&product(text), "SPAWN").count()),
        ["kernel/src/containment_children.rs"; 2],
        "the mutex behind the spawn lock is named where it is made and in `spawn_lock`, nowhere else: whoever locks it \
         itself does not say that a child is being created, and the sweep may reap that child"
    );
}
