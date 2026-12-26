use super::*;

fn dir(label: &str) -> crate::util::TestDir {
    crate::util::test_dir(label)
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn rels(walk: &Walk) -> Vec<&str> {
    walk.files.iter().map(|c| c.rel_path.as_str()).collect()
}

#[test]
fn compact_collapses_and_cuts_in_utf16_units() {
    assert_eq!(compact("  a \n\t b  ", 150), "a b");
    assert_eq!(compact("abcdef", 5), "ab...");
    assert_eq!(compact("😀😀😀", 5), "😀...");
    assert_eq!(compact("\u{feff}x", 10), "x");
}

#[test]
fn extensions_follow_path_extname() {
    assert_eq!(extension("a/b.TS"), ".ts");
    assert_eq!(extension(".gitignore"), "");
    assert_eq!(extension("a/.eslintrc.js"), ".js");
    assert_eq!(extension("noext"), "");
}

#[test]
fn relative_imports_resolve_like_the_typescript_kernel() {
    let known: HashSet<String> = ["src/a.ts", "src/b/index.ts", "lib/c.tsx", "src/d.py"].iter().map(|s| s.to_string()).collect();
    assert_eq!(resolve_import("src/x.ts", "./a.js", &known).as_deref(), Some("src/a.ts"));
    assert_eq!(resolve_import("src/x.ts", "./b", &known).as_deref(), Some("src/b/index.ts"));
    assert_eq!(resolve_import("src/x.ts", "../lib/c.js", &known).as_deref(), Some("lib/c.tsx"));
    assert_eq!(resolve_import("src/x.ts", "./d", &known).as_deref(), Some("src/d.py"));
    assert_eq!(resolve_import("x.ts", "./src/a", &known).as_deref(), Some("src/a.ts"));
    assert_eq!(resolve_import("src/x.ts", "react", &known), None);
    assert_eq!(resolve_import("src/x.ts", "./missing", &known), None);
}

#[test]
fn walk_skips_ignored_folders_links_sensitive_and_large_files() {
    let root = dir("index-walk");
    write(&root, "src/a.ts", "export const A_B = 1;");
    write(&root, "node_modules/x/index.js", "x");
    write(&root, "dist/out.js", "x");
    write(&root, "src/secret-config.ts", "export const X = 1;");
    write(&root, "src/my-secrets.py", "x = 1");
    write(&root, "src/readme.md", "x");
    write(&root, "src/big.ts", &"x".repeat(MAX_INDEXABLE_FILE_BYTES as usize + 1));
    write(&root, "z/y.go", "package y");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("src/a.ts"), root.join("src/link.ts")).unwrap();
    let walk = collect(&root, &AtomicBool::new(false));
    assert!(!walk.truncated);
    assert_eq!(rels(&walk), vec!["z/y.go", "src/a.ts", "src/secret-config.ts"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn walk_honours_gitignore_files() {
    let root = dir("index-gitignore");
    write(&root, ".gitignore", "generated/\n*.gen.ts\n!keep.gen.ts\n");
    write(&root, "generated/a.ts", "x");
    write(&root, "src/b.gen.ts", "x");
    write(&root, "src/keep.gen.ts", "x");
    write(&root, "src/c.ts", "x");
    write(&root, "src/.gitignore", "local.ts\n");
    write(&root, "src/local.ts", "x");
    write(&root, "other/local.ts", "x");
    write(&root, ".git/info/exclude", "excluded.ts\n");
    write(&root, "excluded.ts", "x");
    let walk = collect(&root, &AtomicBool::new(false));
    let mut found = rels(&walk);
    found.sort();
    assert_eq!(found, vec!["other/local.ts", "src/c.ts", "src/keep.gen.ts"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn walk_stops_at_the_file_limit_and_says_so() {
    let root = dir("index-limit");
    for i in 0..(MAX_INDEXED_FILES + 5) {
        write(&root, &format!("d{}/f{i}.ts", i % 7), "x");
    }
    let walk = collect(&root, &AtomicBool::new(false));
    assert_eq!(walk.files.len(), MAX_INDEXED_FILES);
    assert!(walk.truncated);
    let exact = dir("index-limit-exact");
    for i in 0..MAX_INDEXED_FILES {
        write(&exact, &format!("f{i}.ts"), "x");
    }
    let walk = collect(&exact, &AtomicBool::new(false));
    assert_eq!(walk.files.len(), MAX_INDEXED_FILES);
    assert!(!walk.truncated);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&exact);
}

#[test]
fn a_cancelled_build_stops() {
    let root = dir("index-cancel");
    write(&root, "a.ts", "export function a() {}");
    assert!(build(&root, &HashMap::new(), false, 0, &AtomicBool::new(true)).is_none());
    let built = build(&root, &HashMap::new(), false, 0, &AtomicBool::new(false)).unwrap();
    assert_eq!(built.indexed, 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn minified_files_and_unchanged_content_are_not_reparsed() {
    let root = dir("index-minified");
    write(&root, "min.js", &format!("{}\n", "a".repeat(3000)));
    write(&root, "b.ts", "export const B_C = 2;\n");
    let first = build(&root, &HashMap::new(), false, 1, &AtomicBool::new(false)).unwrap();
    assert_eq!((first.indexed, first.touched, first.skipped), (1, 0, 0));
    let write::Change::Replace { file, symbols, .. } = &first.changes[0] else { panic!("replace expected") };
    assert_eq!(file.rel_path, "b.ts");
    assert_eq!(symbols[0].name, "B_C");
    let mut prev = file.clone();
    let existing: HashMap<String, store::FileRec> = [(prev.rel_path.clone(), prev.clone())].into();
    let again = build(&root, &existing, false, 2, &AtomicBool::new(false)).unwrap();
    assert_eq!((again.indexed, again.touched, again.skipped), (0, 0, 1));
    prev.mtime_ms -= 1;
    let existing: HashMap<String, store::FileRec> = [(prev.rel_path.clone(), prev)].into();
    let touched = build(&root, &existing, false, 3, &AtomicBool::new(false)).unwrap();
    assert_eq!((touched.indexed, touched.touched), (0, 1));
    let forced = build(&root, &existing, true, 4, &AtomicBool::new(false)).unwrap();
    assert_eq!(forced.indexed, 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// Two processes on one data folder, with a project of three files.
fn two_processes(label: &str) -> (crate::util::TestDir, crate::util::TestDir, [Shared; 2]) {
    let (data, root) = (dir(label), dir(&format!("{label}-files")));
    for name in ["a", "b", "c"] {
        write(&root, &format!("{name}.ts"), &format!("export function {name}() {{}}\n"));
    }
    let states = [0, 1].map(|_| crate::orchestrator::exit_confirm::test_state_in(&data, crate::pty::PtyManager::new));
    (data, root, states)
}

fn lock_files(data: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(data.join("local-locks")).into_iter().flatten().flatten().map(|e| e.path());
    files.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("index-"))).collect()
}

/// While another process builds this folder, a build waits; then it finds everything done.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_waits_for_the_one_of_another_process() {
    let (data, root, [ours, theirs]) = two_processes("index-two");
    let folder = root.to_string_lossy().into_owned();
    let turn = crate::local::lock::index(&data, &normalize_root(&folder)).unwrap();
    let mut waiting = tokio::spawn({
        let (state, folder) = (ours.clone(), folder.clone());
        async move { index(&state, &folder, false).await }
    });
    // Far more than a whole build of three files needs on this thread.
    for _ in 0..3000 {
        ours.db.call(|_| Ok(())).await.unwrap();
        assert!(!waiting.is_finished(), "built although it is another one's turn");
    }
    // The other one's build.
    let ws = normalize_root(&folder);
    let built = build(&root, &HashMap::new(), false, 1, &AtomicBool::new(false)).unwrap();
    let writing = write::Write::new(&ws, built.changes, built.keep, 1, false);
    store_build(&theirs, writing, tokio::time::sleep).await.unwrap();
    drop(turn);
    let done = (&mut waiting).await.unwrap().unwrap();
    assert_eq!((&done["indexedFiles"], &done["skippedFiles"], &done["totalFiles"]), (&json!(0), &json!(3), &json!(3)), "{done}");
    let rows = ours.db.call(|conn| Ok(conn.query_row("SELECT count(*) FROM repo_symbols", [], |r| r.get::<_, i64>(0))?)).await.unwrap();
    assert_eq!(rows, 3, "no row twice");
}

/// A long build leaves the lock free between two batches, for longer than SQLite's longest sleep between
/// two looks; another process that waits writes then.
#[tokio::test]
async fn another_process_writes_between_two_batches_of_a_build() {
    let (data, root, [ours, _]) = two_processes("index-fair");
    let ws = normalize_root(&root.to_string_lossy());
    let built = build(&root, &HashMap::new(), false, 1, &AtomicBool::new(false)).unwrap();
    let mut writing = write::Write::new(&ws, built.changes, built.keep, 1, false);
    (writing.hold, writing.turn) = (Duration::ZERO, Duration::ZERO);
    let other = crate::db::open_database(&data).unwrap().conn;
    other.busy_timeout(Duration::ZERO).unwrap();
    let before_the_end = std::cell::Cell::new(0);
    let rest = |pause: Duration| {
        assert!(pause > Duration::from_millis(100), "{pause:?}");
        other.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
        let mut look = crate::db::open_database(&data).unwrap().conn;
        if store::stats(&store::View::open(&mut look, &ws).unwrap()).unwrap()["fileCount"] == 0 {
            before_the_end.set(before_the_end.get() + 1);
        }
        std::future::ready(())
    };
    store_build(&ours, writing, rest).await.unwrap();
    assert!(before_the_end.get() > 3, "{}", before_the_end.get());
}

thread_local!(static WRITER: std::cell::RefCell<Option<(rusqlite::Connection, PathBuf)>> = const { std::cell::RefCell::new(None) });
thread_local!(static WAS_TAKEN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) });

/// The turn lasts until the build is stored, not only until the files are read.
#[tokio::test(flavor = "multi_thread")]
async fn a_build_keeps_its_turn_until_it_is_stored() {
    let (data, root, [ours, _]) = two_processes("index-turn");
    let folder = data.to_path_buf();
    // Another process writes; when the build waits for the write lock, it looks whose turn it is.
    let prepare = move |conn: &mut rusqlite::Connection| {
        let other = crate::db::open_database(&folder).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE")?;
        WRITER.set(Some((other, folder)));
        Ok(conn.busy_handler(Some(|_| {
            let Some((other, folder)) = WRITER.take() else { return false };
            let taken = lock_files(&folder).iter().any(|p| std::fs::File::open(p).unwrap().try_lock().is_err());
            WAS_TAKEN.set(Some(taken));
            other.execute_batch("COMMIT").is_ok()
        }))?)
    };
    ours.db.call(prepare).await.unwrap();
    let done = index(&ours, &root.to_string_lossy(), false).await.unwrap();
    assert_eq!(done["indexedFiles"], 3, "{done}");
    assert_eq!(ours.db.call(|_| Ok(WAS_TAKEN.get())).await.unwrap(), Some(true));
    assert!(lock_files(&data).iter().all(|p| std::fs::File::open(p).unwrap().try_lock().is_ok()), "given back");
}

/// Writes this kernel's parse of every candidate under `CODE_INDEX_DUMP_ROOT` to
/// `CODE_INDEX_DUMP_OUT`, for comparison with the TypeScript indexer's output. Run by hand:
/// `cargo test dump_symbols -- --ignored`.
#[test]
#[ignore]
fn dump_symbols() {
    let (Ok(root), Ok(out)) = (std::env::var("CODE_INDEX_DUMP_ROOT"), std::env::var("CODE_INDEX_DUMP_OUT")) else { return };
    let walk = collect(Path::new(&root), &AtomicBool::new(false));
    let mut result = serde_json::Map::new();
    for c in &walk.files {
        let content = std::fs::read(&c.abs_path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let (symbols, edges) = parse_file(&c.rel_path, &content, c.language);
        result.insert(
            c.rel_path.clone(),
            json!({
                "symbols": symbols.iter().map(|s| json!([s.name, s.qualified_name, s.kind, s.signature, s.start_line, s.end_line, s.exported, s.doc_summary])).collect::<Vec<_>>(),
                "edges": edges.iter().map(|e| json!([e.specifier, e.names, e.kind])).collect::<Vec<_>>(),
            }),
        );
    }
    std::fs::write(out, Value::Object(result).to_string()).unwrap();
}

/// Times a first and a forced build of `CODE_INDEX_TIME_ROOT` against a fresh database. Run by
/// hand: `cargo test --release time_builds -- --ignored --nocapture`.
#[test]
#[ignore]
fn time_builds() {
    let Ok(root) = std::env::var("CODE_INDEX_TIME_ROOT") else { return };
    let dir = dir("index-time");
    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let ws = root.as_str();
    for force in [false, true, true] {
        let t = std::time::Instant::now();
        let existing: HashMap<String, store::FileRec> =
            store::list_files(&store::View::open(&mut conn, ws).unwrap()).unwrap().into_iter().map(|f| (f.rel_path.clone(), f)).collect();
        let built = build(Path::new(ws), &existing, force, crate::util::now_ms(), &AtomicBool::new(false)).unwrap();
        let parsed = t.elapsed();
        write::apply(&mut conn, ws, built.changes, &built.keep, crate::util::now_ms(), force).unwrap();
        eprintln!("force={force} parse={parsed:?} total={:?}", t.elapsed());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
