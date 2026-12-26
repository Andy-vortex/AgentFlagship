use super::*;
use crate::code_index::store::{edges_by, search, stats};

const WS: &str = "/w";

fn file(rel: &str) -> FileRec {
    FileRec {
        id: format!("rf_{}", crate::util::uuid_prefix(12)),
        rel_path: rel.into(),
        language: "typescript".into(),
        size_bytes: 1,
        line_count: 1,
        mtime_ms: 1,
        content_hash: "h".into(),
        imports_count: 1,
        exports_count: 1,
        summary: String::new(),
        indexed_at: 1,
    }
}

fn symbol(name: &str) -> Symbol {
    Symbol {
        name: name.into(),
        qualified_name: name.into(),
        kind: "function".into(),
        signature: format!("export function {name}()"),
        start_line: 1,
        end_line: 1,
        exported: true,
        doc_summary: String::new(),
    }
}

fn replace(rel: &str, names: &[&str], import: &str) -> Change {
    let edges = vec![Edge { specifier: import.into(), names: vec!["x".into()], kind: "import" }];
    Change::Replace { file: file(rel), symbols: names.iter().map(|n| symbol(n)).collect(), edges }
}

fn keep(files: &[&str]) -> HashSet<String> {
    files.iter().map(|f| f.to_string()).collect()
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

/// Rows of files, symbols, full text and imports, of every key.
fn rows(conn: &Connection) -> [i64; 4] {
    ["repo_files", "repo_symbols", "repo_symbols_fts", "repo_edges"].map(|t| count(conn, t))
}

/// What a reader gets: files with their times, symbols, what a search for "alpha" and "gamma" finds,
/// imports.
fn seen(conn: &mut Connection) -> String {
    let view = View::open(conn, WS).unwrap();
    let files = store::list_files(&view).unwrap();
    let rels: Vec<String> = files.iter().map(|f| f.rel_path.clone()).collect();
    let mut symbols: Vec<String> =
        store::symbols_by_files(&view, &rels).unwrap().into_iter().map(|s| format!("{}:{}", s.rel_path, s.sym.name)).collect();
    symbols.sort();
    let mut found: Vec<String> =
        ["alpha", "gamma"].iter().flat_map(|q| search(&view, q, None, None, 50.0).unwrap()).map(|s| s.sym.name).collect();
    found.sort();
    let mut edges: Vec<String> = edges_by(&view, "source_rel_path", &rels)
        .unwrap()
        .into_iter()
        .map(|e| format!("{}>{}={:?} {:?} {}", e.source, e.specifier, e.resolved, e.names, e.kind))
        .collect();
    edges.sort();
    let files: Vec<String> = files.iter().map(|f| format!("{}@{}/{}", f.rel_path, f.mtime_ms, f.indexed_at)).collect();
    let mut totals = stats(&view).unwrap();
    totals["lastIndexedAt"] = serde_json::Value::Null;
    format!("{files:?} {symbols:?} {found:?} {edges:?} {totals}")
}

/// a, b and c, where a imports b and b imports a missing file.
fn first(conn: &mut Connection) {
    let changes =
        vec![replace("a.ts", &["alpha", "alphaTwo"], "./b"), replace("b.ts", &["beta"], "./d"), replace("c.ts", &["gamma"], "./a")];
    apply(conn, WS, changes, &keep(&["a.ts", "b.ts", "c.ts"]), 1, false).unwrap();
}

/// b goes, d comes, a is new, c was only touched.
fn second(hold: Duration) -> Write {
    let touch = Change::Touch { rel_path: "c.ts".into(), mtime_ms: 7 };
    let changes = vec![replace("a.ts", &["alphaNew"], "./b"), replace("d.ts", &["delta", "gammaRay"], "./c"), touch];
    let mut write = Write::new(WS, changes, keep(&["a.ts", "c.ts", "d.ts"]), 2, false);
    write.hold = hold;
    write
}

/// In place and under a key of its own: the same index comes out, with nothing left over.
#[test]
fn a_build_in_place_and_one_under_its_own_key_come_to_the_same_index() {
    let mut results = Vec::new();
    for hold in [Duration::MAX, Duration::ZERO] {
        let dir = crate::util::test_dir("index-write-same");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        first(&mut conn);
        let mut write = second(hold);
        while !write.done() {
            write.step(&mut conn).unwrap();
        }
        assert_eq!(write.removed(), 1);
        assert_eq!(store::head(&conn, WS).unwrap() == WS, hold == Duration::MAX, "which way it went");
        assert_eq!(rows(&conn), [3, 4, 4, 3]);
        results.push(seen(&mut conn));
    }
    assert!(results[0].contains(r#"["a.ts@1/1", "c.ts@7/2", "d.ts@1/1"]"#), "{}", results[0]);
    assert!(results[0].contains(r#"["alphaNew", "gamma", "gammaRay"]"#), "{}", results[0]);
    for edge in ["a.ts>./b=None", r#"c.ts>./a=Some(\"a.ts\")"#, r#"d.ts>./c=Some(\"c.ts\")"#] {
        assert!(results[0].contains(edge), "{edge} in {}", results[0]);
    }
    assert_eq!(results[0], results[1]);
}

/// Stopped after any step, and the program with it: a reader of another process has the build before
/// or the one after, the same before and after the restart, and the next build leaves nothing over.
#[test]
fn a_build_stopped_anywhere_leaves_a_whole_index_and_the_next_one_clears_up() {
    let mut changed_at = None;
    let mut most = 0;
    for stop in 0.. {
        let dir = crate::util::test_dir("index-write-stop");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        let mut reader = crate::db::open_database(&dir).unwrap().conn;
        first(&mut conn);
        let old = seen(&mut reader);
        let mut write = second(Duration::ZERO);
        for _ in 0..stop {
            write.step(&mut conn).unwrap();
        }
        most = most.max(rows(&conn)[0]);
        let done = write.done();
        let now = seen(&mut reader);
        assert_eq!(now == old, !write.stored(), "after step {stop}: {now}");
        if now != old && changed_at.is_none() {
            changed_at = Some((stop, now.clone()));
        }
        if let Some((_, new)) = &changed_at {
            assert_eq!(&now, new, "after step {stop}");
        }
        drop((write, conn, reader));

        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        assert_eq!(seen(&mut conn), now, "after a restart at step {stop}");
        let mut again = second(Duration::MAX);
        while !again.done() {
            again.step(&mut conn).unwrap();
        }
        assert_eq!(rows(&conn), [3, 4, 4, 3], "after step {stop}");
        assert_eq!(&seen(&mut conn), changed_at.as_ref().map_or(&seen(&mut conn), |(_, new)| new));
        if done {
            break;
        }
    }
    assert!(changed_at.is_some_and(|(step, _)| step > 5), "the new index was written in many steps");
    assert!(most > 3, "both builds were there at the same time");
}

/// One look sees one build, also when another process makes a new one the index and removes the old
/// one in the middle of it.
#[test]
fn one_look_stays_with_one_build() {
    let dir = crate::util::test_dir("index-write-look");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let mut reader = crate::db::open_database(&dir).unwrap().conn;
    first(&mut conn);
    let view = View::open(&mut reader, WS).unwrap();
    let mut write = second(Duration::ZERO);
    while !write.done() {
        write.step(&mut conn).unwrap();
    }
    let names: Vec<String> = store::list_files(&view).unwrap().into_iter().map(|f| f.rel_path).collect();
    assert_eq!(names, ["a.ts", "b.ts", "c.ts"]);
    assert_eq!(stats(&view).unwrap()["symbolCount"], 4);
    drop(view);
    let names: Vec<String> = store::list_files(&View::open(&mut reader, WS).unwrap()).unwrap().into_iter().map(|f| f.rel_path).collect();
    assert_eq!(names, ["a.ts", "c.ts", "d.ts"]);
}

/// Nothing changed: the build ends while another process holds the write lock.
#[test]
fn a_build_with_nothing_to_store_needs_no_write_lock() {
    let dir = crate::util::test_dir("index-write-nothing");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    first(&mut conn);
    let other = crate::db::open_database(&dir).unwrap().conn;
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    conn.busy_timeout(Duration::ZERO).unwrap();
    let removed = apply(&mut conn, WS, Vec::new(), &keep(&["a.ts", "b.ts", "c.ts"]), 2, true);
    assert!(matches!(removed, Ok(0)), "{removed:?}");
}

/// Another project's rows, and a folder whose name only begins the same, are not touched.
#[test]
fn other_projects_keep_their_index() {
    let dir = crate::util::test_dir("index-write-others");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    for ws in ["/w2", "/w/sub", "/w "] {
        apply(&mut conn, ws, vec![replace("a.ts", &["alpha"], "./b")], &keep(&["a.ts"]), 1, false).unwrap();
    }
    first(&mut conn);
    let mut write = second(Duration::ZERO);
    while !write.done() {
        write.step(&mut conn).unwrap();
    }
    assert_eq!(rows(&conn), [6, 7, 7, 6]);
    for ws in ["/w2", "/w/sub", "/w "] {
        assert_eq!(search(&View::open(&mut conn, ws).unwrap(), "alpha", None, None, 10.0).unwrap().len(), 1, "{ws}");
    }
    // The schema's own trigger is on again.
    conn.execute("DELETE FROM repo_files WHERE workspace_path = '/w2'", []).unwrap();
    assert_eq!(rows(&conn), [5, 6, 6, 5]);
}

#[test]
fn builds_keep_full_text_rows_in_step_and_resolve_imports() {
    let dir = crate::util::test_dir("index-store");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let changes = vec![replace("a.ts", &["alpha", "alphaTwo"], "./b.js"), replace("b.ts", &["beta"], "./a")];
    assert_eq!(apply(&mut conn, WS, changes, &keep(&["a.ts", "b.ts"]), 1, false).unwrap(), 0);
    assert_eq!(rows(&conn), [2, 3, 3, 2]);
    let edges = edges_by(&View::open(&mut conn, WS).unwrap(), "source_rel_path", &["a.ts".into(), "b.ts".into()]).unwrap();
    let resolved: Vec<Option<&str>> = edges.iter().map(|e| e.resolved.as_deref()).collect();
    assert_eq!(resolved, vec![Some("b.ts"), Some("a.ts")]);

    // A forced rebuild replaces everything; a file that went away is dropped with its rows.
    let removed = apply(&mut conn, WS, vec![replace("a.ts", &["alpha"], "./b.js")], &keep(&["a.ts"]), 2, true).unwrap();
    assert_eq!(removed, 1);
    assert_eq!(rows(&conn), [1, 1, 1, 1]);
    let view = View::open(&mut conn, WS).unwrap();
    assert_eq!(edges_by(&view, "source_rel_path", &["a.ts".into()]).unwrap()[0].resolved, None);
    assert_eq!(search(&view, "alpha", None, None, 10.0).unwrap().len(), 1);
}

/// How long others are kept out by the build of a large project: a second connection asks for the
/// write lock all the time, and a third as the kernel does. Run by hand:
/// `cargo test --release time_holds -- --ignored --nocapture`.
#[test]
#[ignore]
fn time_holds() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let symbols: usize = std::env::var("CODE_INDEX_SYMBOLS").ok().and_then(|n| n.parse().ok()).unwrap_or(100_000);
    let files: Vec<String> = (0..1500).map(|i| format!("src/dir{}/file{i}.ts", i % 40)).collect();
    let changes = |round: usize| -> Vec<Change> {
        files
            .iter()
            .map(|rel| {
                let names: Vec<String> = (0..symbols / 1500).map(|n| format!("handler{round}Of{n}In{}", rel.len() * n)).collect();
                replace(rel, &names.iter().map(String::as_str).collect::<Vec<_>>(), "./file1")
            })
            .collect()
    };
    let keep: HashSet<String> = files.iter().cloned().collect();
    let dir = crate::util::test_dir("index-write-time");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    for (round, label) in ["first", "forced", "one file"].into_iter().enumerate() {
        let mut changes = changes(round);
        if label == "one file" {
            changes.truncate(1);
        }
        let over = AtomicBool::new(false);
        // Opened beforehand: opening writes too, and would wait for the build.
        let [asking, waiting] = [(); 2].map(|_| crate::db::open_database(&dir).unwrap().conn);
        std::thread::scope(|scope| {
            let probe = scope.spawn(|| {
                let conn = asking;
                conn.busy_timeout(Duration::ZERO).unwrap();
                let (mut held, mut longest, mut since) = (Duration::ZERO, Duration::ZERO, None);
                while !over.load(Ordering::Relaxed) {
                    if conn.execute_batch("BEGIN IMMEDIATE; COMMIT").is_ok() {
                        if let Some(t) = since.take().map(|t: Instant| t.elapsed()) {
                            (held, longest) = (held + t, longest.max(t));
                        }
                    } else {
                        since.get_or_insert_with(Instant::now);
                    }
                }
                // The build may end with the lock in its hands.
                let last = since.map_or(Duration::ZERO, |t| t.elapsed());
                (held + last, longest.max(last))
            });
            let waiter = scope.spawn(|| {
                let conn = waiting;
                let (mut waits, mut refused) = (Vec::new(), 0);
                while !over.load(Ordering::Relaxed) {
                    let t = Instant::now();
                    match conn.execute_batch("BEGIN IMMEDIATE; COMMIT") {
                        Ok(()) => waits.push(t.elapsed()),
                        Err(_) => refused += 1,
                    }
                    std::thread::yield_now();
                }
                waits.sort();
                (waits.len(), waits.last().copied(), refused)
            });
            let begun = Instant::now();
            apply(&mut conn, WS, changes, &keep, round as i64, label == "forced").unwrap();
            let total = begun.elapsed();
            over.store(true, Ordering::Relaxed);
            let ((held, longest), (n, worst, refused)) = (probe.join().unwrap(), waiter.join().unwrap());
            eprintln!(
                "{label}: total {total:?}, held {held:?}, longest {longest:?}; a waiting writer: {n} turns, worst {worst:?}, refused {refused}"
            );
        });
    }
}

/// Stopped again and again while the new index is being written, there is one unread key at most beside
/// the one that is read, and room for the one that is begun next.
#[test]
fn builds_stopped_again_and_again_do_not_pile_up() {
    let dir = crate::util::test_dir("index-write-pile");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    first(&mut conn);
    let old = seen(&mut conn);
    let mut most = 0;
    for _ in 0..12 {
        let mut write = second(Duration::ZERO);
        while !matches!(write.next, Next::Fill { file, row, .. } if file + row > 0) {
            assert!(!write.done());
            write.step(&mut conn).unwrap();
            most = most.max(store::unread_keys(&conn, WS).unwrap().len());
        }
    }
    assert_eq!((most, seen(&mut conn)), (1, old));
    let left = store::unread_keys(&conn, WS).unwrap().len();
    assert_eq!(left, 1);
}

/// The full text of many symbols goes in short transactions too, and an index that is in use is not
/// changed in place when that alone takes too long.
#[test]
fn removing_the_text_of_symbols_is_cut_short_too() {
    let dir = crate::util::test_dir("index-write-texts");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    first(&mut conn);
    let old = seen(&mut conn);
    let texts = texts_of(&conn, WS, |_| true).unwrap();
    assert!(texts.len() > 1);
    let write = second(Duration::ZERO);
    let mut left = texts.clone();
    assert!(!write.remove(&mut conn, WS, &mut left).unwrap());
    assert!(!left.is_empty() && left.len() < texts.len(), "{} of {}", left.len(), texts.len());

    let dir = crate::util::test_dir("index-write-texts-in-place");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    first(&mut conn);
    let write = Write::new(WS, vec![], HashSet::new(), 9, false);
    let mut found = write.look(&mut conn).unwrap();
    found.stale.clear();
    let write = Write { hold: Duration::ZERO, ..write };
    assert!(!found.texts.is_empty());
    assert!(!write.change(&mut conn, &found).unwrap(), "the texts alone take too long");
    assert_eq!(seen(&mut conn), old);
}

/// In place: files that did not change get to know that what they import is there now, or gone.
#[test]
fn a_change_in_place_updates_the_imports_of_other_files() {
    let dir = crate::util::test_dir("index-write-moved");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let run = |conn: &mut Connection, changes, files: &[&str]| {
        let mut write = Write::new(WS, changes, keep(files), 1, false);
        write.hold = Duration::MAX;
        while !write.done() {
            write.step(conn).unwrap();
        }
        assert_eq!(View::open(conn, WS).unwrap().key(), WS, "in place");
    };
    run(&mut conn, vec![replace("a.ts", &["alpha"], "./b")], &["a.ts"]);
    assert!(seen(&mut conn).contains("a.ts>./b=None"));
    run(&mut conn, vec![replace("b.ts", &["beta"], "./z")], &["a.ts", "b.ts"]);
    assert!(seen(&mut conn).contains(r#"a.ts>./b=Some(\"b.ts\")"#), "{}", seen(&mut conn));
    run(&mut conn, vec![], &["a.ts"]);
    assert!(seen(&mut conn).contains("a.ts>./b=None"), "{}", seen(&mut conn));
}
