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
    let store::Change::Replace { file, symbols, .. } = &first.changes[0] else { panic!("replace expected") };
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
            store::list_files(&conn, ws).unwrap().into_iter().map(|f| (f.rel_path.clone(), f)).collect();
        let built = build(Path::new(ws), &existing, force, crate::util::now_ms(), &AtomicBool::new(false)).unwrap();
        let parsed = t.elapsed();
        store::apply(&mut conn, ws, built.changes, &built.keep, crate::util::now_ms(), force).unwrap();
        eprintln!("force={force} parse={parsed:?} total={:?}", t.elapsed());
    }
    let _ = std::fs::remove_dir_all(&dir);
}
