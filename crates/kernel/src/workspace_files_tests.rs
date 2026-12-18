//! Path safety of the workspace views, ported from packages/kernel/test/workspace-boundary.test.ts
//! and extended with the cases the Rust kernel checks on its own (a symbolic link as the file
//! itself, the size bounds, Windows-style paths).

use super::*;
use crate::util;

fn fixture(name: &str) -> (util::TestDir, PathBuf, PathBuf) {
    let root = util::test_dir(name);
    let workspace = root.join("project");
    let outside = root.join("outside");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(workspace.join("src/app.ts"), "export function inside() { return 1; }\n").unwrap();
    std::fs::write(workspace.join("logo.svg"), "<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
    std::fs::write(outside.join("private.ts"), "export function outsideSecret() { return 2; }\n").unwrap();
    std::fs::write(outside.join("private.svg"), "<svg/>").unwrap();
    (root, workspace, outside)
}

fn code(result: ApiResult<impl Sized>) -> Option<&'static str> {
    result.err().and_then(|e| e.code)
}

/// What `GET /api/workspace/file` answers for `rel`: the text, or the refusal's code.
fn read(workspace: &Path, rel: &str) -> Result<String, &'static str> {
    check_relative(rel).map_err(|e| e.code.unwrap_or("?"))?;
    let target = inside(workspace, rel).map_err(|e| e.code.unwrap_or("?"))?;
    match preview(&target) {
        Preview::Text { content, .. } => Ok(content),
        Preview::Missing | Preview::NotRegular => Err("FILE_NOT_FOUND"),
    }
}

/// Runs `cmd /c <args>` in `dir` without a console window.
#[cfg(windows)]
fn cmd(dir: &Path, args: &[&str]) -> std::process::Output {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("cmd")
        .arg("/c")
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap()
}

/// The 8.3 short name the volume gave `long` in `dir` (from `dir /x`), when it gave one.
#[cfg(windows)]
fn short_name(dir: &Path, long: &str) -> Option<String> {
    let listing = cmd(dir, &["dir", "/x", "/a"]);
    String::from_utf8_lossy(&listing.stdout).lines().find_map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [.., short, name] if *name == long && short.contains('~') => Some(short.to_string()),
            _ => None,
        }
    })
}

/// A junction (no administrator rights needed, unlike a directory symbolic link).
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let parent = link.parent().unwrap();
    let name = link.file_name().unwrap().to_str().unwrap();
    let made = cmd(parent, &["mklink", "/J", name, target.to_str().unwrap()]);
    assert!(made.status.success(), "mklink /J: {}", String::from_utf8_lossy(&made.stderr));
}

#[test]
fn colons_and_segments_windows_would_trim_are_refused_on_every_platform() {
    for rel in [
        "a:b",
        "src/a:b.ts",
        ".env::$DATA",
        "conf/.env:",
        "server.key::$DATA",
        "src/app.ts::$DATA",
        "server.key.",
        "server.key. .",
        "server.key ",
        "src./app.ts",
        "src /app.ts",
        "src\\app.ts.",
        "...",
    ] {
        assert_eq!(code(check_relative(rel)), Some("PATH_FORBIDDEN"), "{rel:?}");
    }
}

#[test]
fn ordinary_names_with_spaces_dots_and_other_scripts_still_read() {
    let (_root, workspace, _) = fixture("wsfiles-names");
    let names = [
        "my notes.txt",
        "中文 文档.md",
        "a.b.c.test.ts",
        ".gitignore",
        "src/.eslintrc.json",
        "dir with space/inner file.ts",
        ".config/settings.json",
        "v1.2/readme",
    ];
    for name in names {
        let path = workspace.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("content of {name}")).unwrap();
    }
    for name in names {
        assert_eq!(read(&workspace, name), Ok(format!("content of {name}")), "{name}");
        // A backslash separates only on Windows (elsewhere it is part of a name, as before).
        if cfg!(windows) {
            assert_eq!(read(&workspace, &name.replace('/', "\\")), Ok(format!("content of {name}")), "{name}");
        }
    }
    assert!(matches!(read_asset(&inside(&workspace, "logo.svg").unwrap()), Asset::Bytes(_)));
}

/// The bypasses the security review found: an alternate data stream, a name Windows trims, and an
/// 8.3 short name all reach `.env` or a key under a name the string check let through.
#[cfg(windows)]
#[test]
fn windows_aliases_of_sensitive_files_are_refused() {
    let (_root, workspace, _) = fixture("wsfiles-alias");
    for (name, body) in
        [(".env", "env-secret"), (".env.local", "envlocal-secret"), ("credentials.json", "cred-secret"), ("server.key", "key-secret")]
    {
        std::fs::write(workspace.join(name), body).unwrap();
    }
    let shorts: Vec<(&str, String)> =
        [".env", ".env.local", "credentials.json"].into_iter().filter_map(|long| short_name(&workspace, long).map(|s| (long, s))).collect();
    if shorts.is_empty() {
        eprintln!("SKIPPED short-name aliases: the volume of {} gives no 8.3 short names", workspace.display());
    }
    for (long, short) in &shorts {
        eprintln!("short-name alias checked: {short} -> {long}");
        assert_eq!(read(&workspace, short), Err("SENSITIVE_FILE_BLOCKED"), "{short} -> {long}");
        assert_eq!(code(inside(&workspace, short)), Some("SENSITIVE_FILE_BLOCKED"), "{short} -> {long}");
    }
    for rel in [
        ".env::$DATA",
        ".env:",
        ".env.local::$DATA",
        "server.key.",
        "server.key::$DATA",
        "server.key. .",
        "credentials.json::$DATA",
        "credentials.json.",
    ] {
        assert_eq!(read(&workspace, rel), Err("PATH_FORBIDDEN"), "{rel:?}");
    }
    // The legitimate file next to them is still served.
    assert!(read(&workspace, "src/app.ts").unwrap().contains("inside"));
}

#[cfg(windows)]
#[test]
fn a_junction_pointing_outside_is_refused_and_left_out_of_the_tree() {
    let (_root, workspace, outside) = fixture("wsfiles-junction");
    junction(&workspace.join("jn"), &outside);
    assert!(std::fs::read_to_string(workspace.join("jn").join("private.ts")).unwrap().contains("outsideSecret"));
    for rel in ["jn/private.ts", "jn\\private.ts", "jn/private.svg", "jn"] {
        assert_eq!(code(inside(&workspace, rel)), Some("PATH_FORBIDDEN"), "{rel}");
        assert!(read(&workspace, rel).is_err(), "{rel}");
    }
    // A junction deeper down, as an intermediate directory.
    std::fs::create_dir_all(workspace.join("src/nested")).unwrap();
    junction(&workspace.join("src/nested/out"), &outside);
    assert_eq!(code(inside(&workspace, "src/nested/out/private.ts")), Some("PATH_FORBIDDEN"));
    let nodes = tree(&workspace, 4, 300);
    let text = nodes.iter().map(Value::to_string).collect::<String>();
    assert!(!text.contains("\"jn\"") && !text.contains("\"out\"") && !text.contains("private"), "{text}");
    assert!(text.contains("src/nested"), "{text}");
}

/// A directory on the way swapped for a link to the outside after the path was checked: the read
/// does not follow it out (on Windows a junction, elsewhere a symbolic link).
#[test]
fn a_directory_swapped_for_a_link_after_the_check_is_not_followed() {
    let (root, workspace, outside) = fixture("wsfiles-swap");
    std::fs::create_dir_all(workspace.join("sub")).unwrap();
    std::fs::write(workspace.join("sub/private.ts"), "inside copy").unwrap();
    let target = inside(&workspace, "sub/private.ts").unwrap();
    std::fs::rename(workspace.join("sub"), root.join("moved")).unwrap();
    #[cfg(windows)]
    junction(&workspace.join("sub"), &outside);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, workspace.join("sub")).unwrap();
    assert!(std::fs::read_to_string(workspace.join("sub/private.ts")).unwrap().contains("outsideSecret"));
    match preview(&target) {
        Preview::Text { content, .. } => panic!("read through the swapped link: {content}"),
        Preview::Missing | Preview::NotRegular => {}
    }
}

#[test]
fn dot_dot_absolute_and_sensitive_paths_are_refused_before_any_read() {
    for rel in ["../outside.txt", "src/../../x", "src\\..\\..\\x", "..", "/etc/hosts", "\\x"] {
        assert_eq!(code(check_relative(rel)), Some("PATH_FORBIDDEN"), "{rel}");
    }
    for rel in
        [".env", "conf/.env.local", "a/server.pem", "tls.KEY", "cert.p12", "aws_credentials", "id_rsa.pub", "id_ed25519", "my-secret.json"]
    {
        assert_eq!(code(check_relative(rel)), Some("SENSITIVE_FILE_BLOCKED"), "{rel}");
    }
    for rel in ["src/app.ts", "secret-handling.md", "secret.ts", "..hidden", "a..b/c", "./src/app.ts"] {
        assert!(check_relative(rel).is_ok(), "{rel}");
    }
}

#[cfg(windows)]
#[test]
fn windows_drive_and_unc_paths_are_refused() {
    for rel in ["C:\\Windows\\win.ini", "C:foo", "\\\\server\\share\\x"] {
        assert_eq!(code(check_relative(rel)), Some("PATH_FORBIDDEN"), "{rel}");
    }
}

#[test]
fn the_root_itself_and_lexical_escapes_are_refused() {
    let (_root, workspace, _) = fixture("wsfiles-lexical");
    assert_eq!(code(inside(&workspace, ".")), Some("PATH_FORBIDDEN"));
    assert_eq!(code(inside(&workspace, "")), Some("PATH_FORBIDDEN"));
    assert_eq!(inside(&workspace, "src/app.ts").unwrap().lexical, workspace.join("src").join("app.ts"));
    // A missing target is not an escape: it is answered as not found.
    let missing = inside(&workspace, "src/missing.ts").unwrap();
    assert!(matches!(preview(&missing), Preview::Missing));
}

#[cfg(unix)]
#[test]
fn a_symlinked_directory_pointing_outside_is_refused() {
    let (_root, workspace, outside) = fixture("wsfiles-dirlink");
    std::os::unix::fs::symlink(&outside, workspace.join("linked")).unwrap();
    assert!(matches!(preview(&inside(&workspace, "src/app.ts").unwrap()), Preview::Text { content, .. } if content.contains("inside")));
    for rel in ["linked/private.ts", "linked/private.svg", "linked"] {
        assert_eq!(code(inside(&workspace, rel)), Some("PATH_FORBIDDEN"), "{rel}");
    }
}

#[cfg(unix)]
#[test]
fn a_symlinked_file_is_never_read_even_inside_the_workspace() {
    let (_root, workspace, outside) = fixture("wsfiles-filelink");
    std::os::unix::fs::symlink(outside.join("private.ts"), workspace.join("out.ts")).unwrap();
    std::os::unix::fs::symlink(workspace.join("src/app.ts"), workspace.join("in.ts")).unwrap();
    std::os::unix::fs::symlink(workspace.join("logo.svg"), workspace.join("in.svg")).unwrap();
    // Outside: refused by the real path. Inside: a link is still not a regular file.
    assert_eq!(code(inside(&workspace, "out.ts")), Some("PATH_FORBIDDEN"));
    assert!(matches!(preview(&inside(&workspace, "in.ts").unwrap()), Preview::NotRegular));
    assert!(matches!(read_asset(&inside(&workspace, "in.svg").unwrap()), Asset::Missing));
    // A link to the root itself resolves inside but is not a file either.
    std::os::unix::fs::symlink(&workspace, workspace.join("self")).unwrap();
    assert!(matches!(preview(&inside(&workspace, "self").unwrap()), Preview::NotRegular));
}

#[cfg(unix)]
#[test]
fn a_workspace_reached_through_a_symlink_still_serves_its_own_files() {
    let (root, workspace, _) = fixture("wsfiles-rootlink");
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&workspace, &alias).unwrap();
    assert!(matches!(preview(&inside(&alias, "src/app.ts").unwrap()), Preview::Text { .. }));
}

#[test]
fn previews_and_assets_are_bounded() {
    let (_root, workspace, _) = fixture("wsfiles-bounds");
    let at = |rel: &str| inside(&workspace, rel).unwrap();
    std::fs::write(workspace.join("big.txt"), format!("a{}", "é".repeat(30_000))).unwrap();
    let Preview::Text { content, truncated } = preview(&at("big.txt")) else { panic!("preview") };
    assert!(truncated);
    // 40 KiB cut through a two-byte character: one replacement character at the end.
    assert_eq!(content.chars().filter(|c| *c == 'é').count(), 20_479);
    assert!(content.ends_with('\u{FFFD}'));
    let exact = vec![b'a'; PREVIEW_BYTES as usize];
    std::fs::write(workspace.join("exact.txt"), &exact).unwrap();
    assert!(matches!(preview(&at("exact.txt")), Preview::Text { truncated: false, .. }));

    let file = std::fs::File::create(workspace.join("huge.png")).unwrap();
    file.set_len(ASSET_BYTES + 1).unwrap();
    assert!(matches!(read_asset(&at("huge.png")), Asset::TooLarge));
    assert!(matches!(read_asset(&at("logo.svg")), Asset::Bytes(b) if b.starts_with(b"<svg")));
    assert!(matches!(preview(&at("src")), Preview::NotRegular));
}

#[test]
fn asset_types_follow_the_extension_only() {
    assert_eq!(asset_type("logo.PNG"), Some("image/png"));
    assert_eq!(asset_type("a/b.svg"), Some("image/svg+xml"));
    assert_eq!(asset_type("page.htm"), Some("text/html; charset=utf-8"));
    assert_eq!(asset_type("doc.pdf"), Some("application/pdf"));
    assert_eq!(asset_type("src/math.ts"), None);
    assert_eq!(asset_type(".png"), None);
    assert_eq!(asset_type("png"), None);
}

#[test]
fn the_tree_hides_ignored_sensitive_and_linked_entries_and_lists_directories_first() {
    let (_root, workspace, _) = fixture("wsfiles-tree");
    std::fs::write(workspace.join(".env"), "SECRET=1\n").unwrap();
    std::fs::create_dir_all(workspace.join("node_modules/x")).unwrap();
    std::fs::write(workspace.join("B.md"), "").unwrap();
    std::fs::write(workspace.join("a.md"), "").unwrap();
    // A link to the fixture's folder outside the workspace (Unix only, like the other link cases).
    #[cfg(unix)]
    {
        let outside = workspace.parent().unwrap().join("outside");
        std::os::unix::fs::symlink(&outside, workspace.join("linked")).unwrap();
    }
    let nodes = tree(&workspace, 4, 300);
    let names: Vec<&str> = nodes.iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["src", "a.md", "B.md", "logo.svg"]);
    assert_eq!(nodes[0]["children"][0]["path"], "src/app.ts");
    // The limit counts nested entries too: `src` and `src/app.ts` use it up.
    assert_eq!(tree(&workspace, 4, 2).len(), 1);
    assert!(tree(&workspace.join("nope"), 4, 300).is_empty());
    // Depth: a directory at the last level keeps an empty child list.
    std::fs::create_dir_all(workspace.join("d1/d2/d3/d4/d5")).unwrap();
    let deep = tree(&workspace, 4, 300);
    let d4 = &deep[0]["children"][0]["children"][0]["children"][0];
    assert_eq!(d4["name"], "d4");
    assert_eq!(d4["children"], json!([]));
}
