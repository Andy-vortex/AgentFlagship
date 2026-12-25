//! Finding the file a program name stands for, and deciding how to start it without a shell
//! (platforms.md "Starting programs"). Pure functions with the file checks passed in, so the
//! Windows rules are tested on every system.
//!
//! - A name without a folder is looked up in the `PATH` folders only, in order. The current
//!   folder is never searched (Windows' own search looks there first, which would let a file in
//!   the workspace shadow a real tool).
//! - On Windows every `PATHEXT` extension is tried (`.COM;.EXE;.BAT;.CMD` when unset); a name
//!   that already ends in one of them is tried as is first.
//! - `.exe`/`.com` (and any file on POSIX) start directly. `.cmd`/`.bat` cannot be started
//!   without `cmd.exe`: an npm shim of the standard form is started as `node <script>` instead;
//!   any other batch file goes through the narrow `cmd.exe` path in `windows_cmd.rs`. Other
//!   kinds (`.ps1`, `.js`, `.vbs`) are refused.

use std::path::{Path, PathBuf};

/// How a resolved program is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Start the file itself with the arguments as an argv array.
    Direct(PathBuf),
    /// npm shim (`<name>.cmd` that runs `node <script> %*`): start node with the script first.
    Node { node: PathBuf, script: PathBuf },
    /// Any other `.cmd`/`.bat`: `cmd.exe /d /s /c` with a command line built by `windows_cmd`.
    Batch(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// Every folder where it could be was looked at.
    NotFound(String),
    /// It was not found, and `folder` could not be looked at.
    Unreadable {
        name: String,
        folder: PathBuf,
    },
    Unsupported(PathBuf),
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResolveError::NotFound(name) => write!(f, "找不到程序 {name}"),
            ResolveError::Unreadable { name, folder } => write!(f, "没能确认程序 {name} 在不在：读不了文件夹 {}", folder.display()),
            ResolveError::Unsupported(path) => write!(f, "无法直接启动这类文件: {}", path.display()),
        }
    }
}

/// What the resolver may ask about the file system.
pub trait Files {
    /// An existing regular file that may be run (POSIX: an execute bit is set). An error: the system did
    /// not say.
    fn is_runnable(&self, path: &Path) -> std::io::Result<bool>;
    fn read_text(&self, path: &Path) -> Option<String>;
}

/// The real file system.
pub struct RealFiles;

impl Files for RealFiles {
    fn is_runnable(&self, path: &Path) -> std::io::Result<bool> {
        use std::io::ErrorKind::{InvalidFilename, NotADirectory, NotFound};
        let meta = match std::fs::metadata(path) {
            Ok(meta) => meta,
            // Nothing can be under such a name.
            Err(e) if matches!(e.kind(), NotFound | NotADirectory | InvalidFilename) => return Ok(false),
            Err(e) => return Err(e),
        };
        if !meta.is_file() {
            return Ok(false);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            Ok(meta.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        Ok(true)
    }

    fn read_text(&self, path: &Path) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        // A shim is a few hundred bytes; anything large is not one.
        if meta.len() > 64 * 1024 {
            return None;
        }
        std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// The search rules of one system.
#[derive(Debug, Clone)]
pub struct Rules {
    pub windows: bool,
    pub path: Vec<PathBuf>,
    /// Lower-case extensions with the dot, in `PATHEXT` order (Windows only).
    pub extensions: Vec<String>,
}

impl Rules {
    /// The rules of the running system, from a child environment's `PATH`/`PATHEXT`.
    pub fn from_env(path: Option<&std::ffi::OsStr>, pathext: Option<&std::ffi::OsStr>) -> Rules {
        let windows = cfg!(windows);
        let path = path.map(|p| std::env::split_paths(p).filter(|d| !d.as_os_str().is_empty()).collect()).unwrap_or_default();
        Rules { windows, path, extensions: if windows { parse_pathext(pathext.and_then(|p| p.to_str())) } else { Vec::new() } }
    }
}

pub fn parse_pathext(value: Option<&str>) -> Vec<String> {
    let value = value.filter(|v| !v.trim().is_empty()).unwrap_or(".COM;.EXE;.BAT;.CMD");
    let mut out: Vec<String> = Vec::new();
    for ext in value.split(';').map(|e| e.trim().to_ascii_lowercase()).filter(|e| e.starts_with('.') && e.len() > 1) {
        if !out.contains(&ext) {
            out.push(ext);
        }
    }
    out
}

fn extension_of(path: &Path) -> Option<String> {
    path.extension().and_then(|e| e.to_str()).map(|e| format!(".{}", e.to_ascii_lowercase()))
}

fn has_folder(name: &str, windows: bool) -> bool {
    name.contains('/') || (windows && (name.contains('\\') || name.contains(':')))
}

fn candidates(base: &Path, rules: &Rules) -> Vec<PathBuf> {
    if !rules.windows {
        return vec![base.to_path_buf()];
    }
    let mut list = Vec::new();
    if extension_of(base).is_some_and(|e| rules.extensions.contains(&e)) {
        list.push(base.to_path_buf());
    }
    for ext in &rules.extensions {
        let mut name = base.as_os_str().to_owned();
        name.push(ext);
        list.push(PathBuf::from(name));
    }
    list
}

/// The file `program` names, by the rules above.
pub fn find(program: &str, rules: &Rules, files: &dyn Files) -> Result<PathBuf, ResolveError> {
    if program.is_empty() || program.contains('\0') {
        return Err(ResolveError::NotFound(program.to_string()));
    }
    let path = Path::new(program);
    let places = if has_folder(program, rules.windows) || path.is_absolute() {
        vec![path.to_path_buf()]
    } else {
        rules.path.iter().map(|dir| dir.join(program)).collect()
    };
    let mut unread = None;
    for place in places {
        for candidate in candidates(&place, rules) {
            match files.is_runnable(&candidate) {
                Ok(true) => return Ok(candidate),
                Ok(false) => {}
                Err(_) => unread = unread.or(place.parent().map(Path::to_path_buf)),
            }
        }
    }
    Err(match unread {
        Some(folder) => ResolveError::Unreadable { name: program.into(), folder },
        None => ResolveError::NotFound(program.into()),
    })
}

/// The script an npm `.cmd` shim runs with node, relative to the shim's folder, when the shim
/// has one of the standard forms written by npm's cmd-shim:
///
/// ```text
/// endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\x\bin\x.js" %*
/// "%~dp0\node.exe"  "%~dp0\..\x\bin\x.js" %*
/// ```
///
/// Anything else (other programs, extra arguments, `%` in the path) is not treated as a shim.
pub fn npm_shim_script(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    let runs_node = if line.contains("\"%_prog%\"") {
        // The `_prog` form must set the program to node and nothing else.
        let sets: Vec<&str> = text.lines().map(str::trim).filter(|l| l.to_ascii_uppercase().starts_with("SET \"_PROG=")).collect();
        !sets.is_empty()
            && sets.iter().all(|l| {
                let lower = l.to_ascii_lowercase();
                lower == "set \"_prog=node\"" || lower == "set \"_prog=%dp0%\\node.exe\""
            })
    } else {
        line.to_ascii_lowercase().starts_with("\"%~dp0\\node.exe\"") || line.to_ascii_lowercase().starts_with("@\"%~dp0\\node.exe\"")
    };
    if !runs_node {
        return None;
    }
    let rest = line.strip_suffix("%*")?.trim_end();
    let quoted = rest.strip_suffix('"')?;
    let start = quoted.rfind('"')?;
    let inner = &quoted[start + 1..];
    let relative = inner.strip_prefix("%dp0%\\").or_else(|| inner.strip_prefix("%~dp0\\"))?;
    if relative.is_empty() || relative.contains('%') || relative.contains('"') || relative.contains('!') {
        return None;
    }
    // The part between the program and the script must be blank: no extra arguments.
    let before = &quoted[..start];
    let program_end = before.rfind('"')?;
    if !before[program_end + 1..].trim().is_empty() {
        return None;
    }
    Some(relative.to_string())
}

/// How to start a found file. `node` is looked up only for an npm shim without its own node.exe.
pub fn launch_for(found: PathBuf, rules: &Rules, files: &dyn Files) -> Result<Launch, ResolveError> {
    if !rules.windows {
        return Ok(Launch::Direct(found));
    }
    match extension_of(&found).as_deref() {
        Some(".exe") | Some(".com") => Ok(Launch::Direct(found)),
        Some(".cmd") | Some(".bat") => {
            let folder = found.parent().map(Path::to_path_buf).unwrap_or_default();
            if let Some(relative) = files.read_text(&found).as_deref().and_then(npm_shim_script) {
                let script = relative.split('\\').filter(|p| !p.is_empty()).fold(folder.clone(), |p, part| p.join(part));
                if files.read_text(&script).is_some() || files.is_runnable(&script).unwrap_or(false) {
                    let own_node = folder.join("node.exe");
                    let node = if files.is_runnable(&own_node).unwrap_or(false) { Ok(own_node) } else { find("node", rules, files) };
                    if let Ok(node) = node {
                        return Ok(Launch::Node { node, script });
                    }
                }
            }
            Ok(Launch::Batch(found))
        }
        _ => Err(ResolveError::Unsupported(found)),
    }
}

/// `find` then `launch_for`.
pub fn resolve(program: &str, rules: &Rules, files: &dyn Files) -> Result<Launch, ResolveError> {
    let found = find(program, rules, files)?;
    launch_for(found, rules, files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Both separators read as `/`, so Windows paths joined on a POSIX test machine compare equal.
    fn norm(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    /// A pretend file system: path text → content.
    struct Fake(HashMap<String, String>);

    impl Fake {
        fn new(entries: &[(&str, &str)]) -> Fake {
            Fake(entries.iter().map(|(p, c)| (norm(Path::new(p)), c.to_string())).collect())
        }
    }

    impl Files for Fake {
        fn is_runnable(&self, path: &Path) -> std::io::Result<bool> {
            Ok(self.0.contains_key(&norm(path)))
        }
        fn read_text(&self, path: &Path) -> Option<String> {
            self.0.get(&norm(path)).cloned()
        }
    }

    fn found(result: Result<PathBuf, ResolveError>) -> Result<String, ResolveError> {
        result.map(|p| norm(&p))
    }

    fn launched(result: Result<Launch, ResolveError>) -> Result<Launch, ResolveError> {
        result
            .map_err(|e| match e {
                ResolveError::Unsupported(p) => ResolveError::Unsupported(norm(&p).into()),
                other => other,
            })
            .map(|l| match l {
                Launch::Direct(p) => Launch::Direct(norm(&p).into()),
                Launch::Batch(p) => Launch::Batch(norm(&p).into()),
                Launch::Node { node, script } => Launch::Node { node: norm(&node).into(), script: norm(&script).into() },
            })
    }

    fn windows(path: &[&str]) -> Rules {
        Rules { windows: true, path: path.iter().map(PathBuf::from).collect(), extensions: parse_pathext(None) }
    }

    fn posix(path: &[&str]) -> Rules {
        Rules { windows: false, path: path.iter().map(PathBuf::from).collect(), extensions: vec![] }
    }

    const NPM_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
    const OLD_SHIM: &str = "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\..\\pkg\\cli.js\" %*\r\n) ELSE (\r\n  @SETLOCAL\r\n  @SET PATHEXT=%PATHEXT:;.JS;=;%\r\n  node  \"%~dp0\\..\\pkg\\cli.js\" %*\r\n)";

    #[test]
    fn pathext_defaults_and_order() {
        assert_eq!(parse_pathext(None), vec![".com", ".exe", ".bat", ".cmd"]);
        assert_eq!(parse_pathext(Some(".EXE;.CMD;;.exe;bad")), vec![".exe", ".cmd"]);
    }

    #[test]
    fn table_of_lookups() {
        let files = Fake::new(&[
            ("/usr/bin/git", ""),
            ("/opt/bin/git", ""),
            ("C:\\Tools\\git.exe", ""),
            ("C:\\Tools\\tool.cmd", "@echo off\r\necho hi %*"),
            ("C:\\npm\\tool.exe", ""),
            ("C:\\npm\\codex.cmd", NPM_SHIM),
            ("C:\\npm\\run.ps1", ""),
        ]);
        let cases: Vec<(Rules, &str, Result<&str, ResolveError>)> = vec![
            (posix(&["/usr/bin", "/opt/bin"]), "git", Ok("/usr/bin/git")),
            (posix(&["/opt/bin", "/usr/bin"]), "git", Ok("/opt/bin/git")),
            (posix(&["/usr/bin"]), "/opt/bin/git", Ok("/opt/bin/git")),
            (posix(&["/usr/bin"]), "missing", Err(ResolveError::NotFound("missing".into()))),
            (posix(&[]), "git", Err(ResolveError::NotFound("git".into()))),
            (windows(&["C:\\Tools"]), "git", Ok("C:/Tools/git.exe")),
            (windows(&["C:\\Tools"]), "git.exe", Ok("C:/Tools/git.exe")),
            // PATH order wins over PATHEXT order.
            (windows(&["C:\\Tools", "C:\\npm"]), "tool", Ok("C:/Tools/tool.cmd")),
            (windows(&["C:\\npm", "C:\\Tools"]), "tool", Ok("C:/npm/tool.exe")),
            // .ps1 is not in PATHEXT.
            (windows(&["C:\\npm"]), "run", Err(ResolveError::NotFound("run".into()))),
            (windows(&["C:\\Tools"]), "C:\\Tools\\git", Ok("C:/Tools/git.exe")),
            (windows(&["C:\\Tools"]), "", Err(ResolveError::NotFound("".into()))),
        ];
        for (rules, name, expected) in cases {
            assert_eq!(found(find(name, &rules, &files)), expected.map(str::to_string), "{name} with {:?}", rules.path);
        }
    }

    // A program that is there, in a folder nobody may read: "not found" would send the user to install it again.
    #[test]
    fn a_folder_that_cannot_be_read_is_not_a_missing_program() {
        let (open, shut) = (crate::util::test_dir("resolve-open"), crate::util::test_dir("resolve-shut"));
        let name = if cfg!(windows) { "tool.exe" } else { "tool" };
        let rules = |dirs: &[&Path]| {
            let path = std::env::join_paths(dirs).unwrap();
            Rules::from_env(Some(&path), None)
        };
        let put = |dir: &Path| {
            std::fs::write(dir.join(name), "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        };
        put(&shut);
        assert_eq!(find("tool", &rules(&[&open]), &RealFiles), Err(ResolveError::NotFound("tool".into())));
        let denied = crate::util::NoEntry::new(&shut);
        let unsure = ResolveError::Unreadable { name: "tool".into(), folder: shut.to_path_buf() };
        assert_eq!(find("tool", &rules(&[&shut, &open]), &RealFiles), Err(unsure.clone()));
        let whole = shut.join("tool").to_string_lossy().into_owned();
        assert!(matches!(find(&whole, &rules(&[]), &RealFiles), Err(ResolveError::Unreadable { folder, .. }) if folder == *shut));
        // Another one that can be read is taken.
        put(&open);
        assert_eq!(find("tool", &rules(&[&shut, &open]), &RealFiles), Ok(open.join(name)));
        drop(denied);
        assert_eq!(find("tool", &rules(&[&shut, &open]), &RealFiles), Ok(shut.join(name)));
        let told = crate::worktree::Ended::of_start(&crate::process::SpawnError::Resolve(unsure));
        assert_eq!(told, crate::worktree::Ended::Unsure);
    }

    #[test]
    fn npm_shims_start_node_with_the_script() {
        assert_eq!(npm_shim_script(NPM_SHIM).as_deref(), Some("node_modules\\@openai\\codex\\bin\\codex.js"));
        assert_eq!(npm_shim_script(OLD_SHIM), None, "the old form ends in a parenthesis line");
        assert_eq!(npm_shim_script("\"%~dp0\\node.exe\"  \"%~dp0\\..\\pkg\\cli.js\" %*").as_deref(), Some("..\\pkg\\cli.js"));
        for not_a_shim in [
            "@echo off\r\necho hi %*",
            "\"%~dp0\\python.exe\" \"%~dp0\\x.py\" %*",
            "\"%~dp0\\node.exe\" --inspect \"%~dp0\\x.js\" %*",
            "\"%~dp0\\node.exe\" \"%~dp0\\%EVIL%.js\" %*",
            "\"%~dp0\\node.exe\" \"%~dp0\\x.js\"",
            &NPM_SHIM.replace("SET \"_prog=node\"", "SET \"_prog=python\""),
        ] {
            assert_eq!(npm_shim_script(not_a_shim), None, "{not_a_shim}");
        }

        let files = Fake::new(&[
            ("C:\\npm\\codex.cmd", NPM_SHIM),
            ("C:\\npm\\node_modules\\@openai\\codex\\bin\\codex.js", "// js"),
            ("C:\\node\\node.exe", ""),
            ("C:\\npm\\plain.bat", "@echo off\r\necho %1"),
            ("C:\\npm\\broken.cmd", &NPM_SHIM.replace("codex.js", "gone.js")),
            ("C:\\npm\\x.ps1", ""),
        ]);
        let rules = windows(&["C:\\node", "C:\\npm"]);
        assert_eq!(
            launched(resolve("codex", &rules, &files)),
            Ok(Launch::Node { node: "C:/node/node.exe".into(), script: "C:/npm/node_modules/@openai/codex/bin/codex.js".into() })
        );
        assert_eq!(launched(resolve("plain", &rules, &files)), Ok(Launch::Batch("C:/npm/plain.bat".into())));
        // A shim whose script is missing falls back to the narrow cmd.exe path.
        assert_eq!(launched(resolve("broken", &rules, &files)), Ok(Launch::Batch("C:/npm/broken.cmd".into())));
        // A .ps1 is not in the default PATHEXT, so it is not found; where a user added it, it is
        // found and refused.
        assert_eq!(resolve("C:\\npm\\x.ps1", &rules, &files), Err(ResolveError::NotFound("C:\\npm\\x.ps1".into())));
        let mut with_ps1 = rules.clone();
        with_ps1.extensions = parse_pathext(Some(".EXE;.CMD;.PS1"));
        assert_eq!(launched(resolve("x", &with_ps1, &files)), Err(ResolveError::Unsupported("C:/npm/x.ps1".into())));
        // A shim next to its own node.exe uses that one.
        let own = Fake::new(&[
            ("C:\\npm\\codex.cmd", NPM_SHIM),
            ("C:\\npm\\node.exe", ""),
            ("C:\\npm\\node_modules\\@openai\\codex\\bin\\codex.js", ""),
        ]);
        assert!(
            matches!(launched(resolve("codex", &windows(&["C:\\npm"]), &own)), Ok(Launch::Node { node, .. }) if node == Path::new("C:/npm/node.exe"))
        );
        // POSIX starts whatever it found.
        let files = Fake::new(&[("/bin/codex.cmd", NPM_SHIM)]);
        assert_eq!(resolve("codex.cmd", &posix(&["/bin"]), &files), Ok(Launch::Direct("/bin/codex.cmd".into())));
    }

    // TS: program-launch.test.ts — Windows programs: a bare name is looked up on PATH only, never in the current folder
    #[test]
    fn bare_windows_program_ignores_current_folder_decoy() {
        let files = Fake::new(&[("codex.cmd", NPM_SHIM), ("C:\\npm\\codex.cmd", NPM_SHIM)]);
        assert_eq!(found(find("codex", &windows(&[]), &files)), Err(ResolveError::NotFound("codex".into())));
        assert_eq!(found(find("codex", &windows(&["C:\\npm"]), &files)), Ok("C:/npm/codex.cmd".into()));
    }

    // TS: cli-launch.test.ts — Windows starts an npm shim as node with its script, never through cmd.exe
    #[test]
    fn npm_shim_without_node_falls_back_to_batch_at_resolve_layer() {
        // Intentional layering difference from TS: Rust's resolve layer returns `Launch::Batch`
        // when neither PATH nor the shim folder has `node.exe`, and the launch layer (process/pty)
        // enforces the narrow cmd.exe / refusal policy.
        let files = Fake::new(&[("C:\\npm\\codex.cmd", NPM_SHIM), ("C:\\npm\\node_modules\\@openai\\codex\\bin\\codex.js", "// js")]);
        let rules = windows(&["C:\\Tools", "C:\\npm"]);
        assert_eq!(launched(resolve("codex", &rules, &files)), Ok(Launch::Batch("C:/npm/codex.cmd".into())));
    }
}
