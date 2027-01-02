//! The lock-file preflight of a review and the prepared offline checks (`preflight`,
//! `preparedChecks` of preflight.ts), and the in-memory `prepareLock` of a run that the user let
//! prepare (the TypeScript kernel keeps it on the run's batch and never stores it either).

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::review::{self, Check};
use crate::consent::Command;
use crate::process::{self, Env, Output, Spec};
use crate::util;
use crate::worktree::{Answers, Ended, NoAnswer};

/// Lock file → package manager (`managers`), in the TypeScript kernel's key order.
const MANAGERS: [(&str, &str); 6] = [
    ("package-lock.json", "npm"),
    ("npm-shrinkwrap.json", "npm"),
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
];
const GIT_LIMIT: Duration = Duration::from_secs(8);
/// `maxBuffer: 2**21`.
const GIT_BYTES: usize = 1 << 21;
/// Each step of the prepared checks (`timeout: 90000`).
const STEP_LIMIT: Duration = Duration::from_secs(90);

pub const NOTE_UNPREPARED: &str = "离线准备未完成，请核对 npm 缓存、锁文件与候选后再确认";

fn manager_of(file: &str) -> Option<&'static str> {
    MANAGERS.iter().find(|(f, _)| *f == file).map(|(_, m)| *m)
}

/// JavaScript's `String(value)` for what JSON can hold.
fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// JavaScript truthiness of a JSON value (`undefined` is `Value::Null` here).
fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Why a plan stays as far as it got.
enum Stop {
    /// The project is not one that can be prepared; the note says so.
    No,
    /// Git gave no answer, so nothing is known about the project.
    Silent(NoAnswer),
}

impl From<NoAnswer> for Stop {
    fn from(silent: NoAnswer) -> Stop {
        Stop::Silent(silent)
    }
}

/// A file of a commit; one that is not there, or is too long, ends the plan.
async fn text_of(cwd: &Path, commit: &str, file: &str) -> Result<String, Stop> {
    let text = Answers::within(GIT_LIMIT).content(cwd, commit, file).await?;
    text.filter(|t| t.len() <= GIT_BYTES).ok_or(Stop::No)
}

/// `preflight`: whether the candidate can be checked after an offline `npm ci`. Only a single
/// npm package with one `package-lock.json` v3, no workspaces, no `.npmrc` or `node_modules`,
/// a manifest and lock unchanged between base and candidate, and every package from the npm
/// registry with a sha512 integrity is eligible. A failure leaves the plan as far as it got; when
/// git gave no answer, `unread` says that the empty lists mean nothing.
pub async fn preflight(cwd: &Path, base: &str, sha: &str) -> Value {
    look(cwd, base, sha).await.0
}

/// [`preflight`], and how git ended when it gave no answer.
async fn look(cwd: &Path, base: &str, sha: &str) -> (Value, Option<Ended>) {
    let mut plan =
        json!({"sha": sha, "manager": "未知", "scripts": [], "locks": [], "eligible": false, "note": "缺少可核对的可信清单，需人工准备"});
    let Err(Stop::Silent(silent)) = fill(cwd, base, sha, &mut plan).await else { return (plan, None) };
    plan["unread"] = json!(true);
    plan["note"] = json!(format!("{silent}，没能核对依赖清单和锁文件"));
    (plan, Some(silent.ended))
}

async fn fill(cwd: &Path, base: &str, sha: &str, plan: &mut Value) -> Result<(), Stop> {
    let answers = Answers::of_one_check(GIT_LIMIT);
    let listing = answers.root(cwd, base).await?;
    let files: Vec<&str> = listing.iter().map(String::as_str).collect();
    let locks: Vec<&str> = files.iter().copied().filter(|f| manager_of(f).is_some()).collect();
    plan["locks"] = json!(locks);
    let manifest_text = review::cached_manifest(&answers, cwd, base).await?.filter(|t| t.len() <= GIT_BYTES).ok_or(Stop::No)?;
    let manifest: Value = serde_json::from_str(&manifest_text).map_err(|_| Stop::No)?;
    // `manifest.packageManager` of `null` throws in the TypeScript kernel.
    if manifest.is_null() {
        return Err(Stop::No);
    }
    // `String(manifest.packageManager ?? '').split('@')[0]`.
    let declared_raw = manifest.get("packageManager").filter(|v| !v.is_null()).map(js_string).unwrap_or_default();
    let declared = declared_raw.split('@').next().unwrap_or("");
    let mut names: Vec<&str> = Vec::new();
    for name in locks.iter().filter_map(|f| manager_of(f)).chain((!declared.is_empty()).then_some(declared)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let manager = match names.as_slice() {
        [one] if MANAGERS.iter().any(|(_, m)| m == one) => one.to_string(),
        _ => "未知或冲突".into(),
    };
    plan["manager"] = json!(manager);
    let scripts: Vec<&str> = ["test", "typecheck", "build"]
        .into_iter()
        .filter(|k| manifest["scripts"][*k].as_str().is_some_and(|s| !js_trim(s).is_empty()))
        .collect();
    plan["scripts"] = json!(scripts);
    plan["note"] = json!("仅支持单包 npm、唯一 package-lock v3，其他项目需人工准备");
    if manager != "npm"
        || locks != ["package-lock.json"]
        || js_truthy(manifest.get("workspaces").unwrap_or(&Value::Null))
        || files.iter().any(|f| *f == ".npmrc" || *f == "node_modules")
    {
        return Err(Stop::No);
    }
    let lock = text_of(cwd, base, "package-lock.json").await?;
    plan["lockHash"] = json!(util::hex(&Sha256::digest(lock.as_bytes())));
    plan["note"] = json!("清单、锁或安装配置变化，需重新确认基线");
    let fixed = |file: &str| {
        let is = |name: &str| file == name || file.strip_prefix(name).is_some_and(|rest| rest.starts_with('/'));
        ["package.json", ".npmrc", "node_modules"].into_iter().chain(MANAGERS.iter().map(|(f, _)| *f)).any(is)
    };
    if answers.changed(cwd, base, sha).await?.iter().any(|f| fixed(f)) {
        return Err(Stop::No);
    }
    let parsed: Value = serde_json::from_str(&lock).map_err(|_| Stop::No)?;
    if parsed.is_null() {
        return Err(Stop::No);
    }
    let packages = parsed.get("packages").unwrap_or(&Value::Null);
    if parsed.get("lockfileVersion").and_then(Value::as_f64) != Some(3.0)
        || !js_truthy(packages.get("").unwrap_or(&Value::Null))
        || js_truthy(parsed.get("dependencies").unwrap_or(&Value::Null))
    {
        return Err(Stop::No);
    }
    let name_ok = regex::Regex::new(r"^node_modules/(?:@[A-Za-z0-9_.-]+/)?[A-Za-z0-9_-][A-Za-z0-9_.-]*$").expect("valid pattern");
    let registry = regex::Regex::new(r"^https://registry\.npmjs\.org/").expect("valid pattern");
    let integrity = regex::Regex::new(r"^sha512-[a-zA-Z0-9+/]{86}==$").expect("valid pattern");
    for (name, entry) in packages.as_object().ok_or(Stop::No)? {
        if name.is_empty() {
            continue;
        }
        // `entry.link` of `null` throws in the TypeScript kernel, which also leaves the plan ineligible.
        if entry.is_null()
            || !name_ok.is_match(name)
            || js_truthy(entry.get("link").unwrap_or(&Value::Null))
            || !registry.is_match(&field(entry, "resolved"))
            || !integrity.is_match(&field(entry, "integrity"))
        {
            return Err(Stop::No);
        }
    }
    plan["eligible"] = json!(true);
    plan["note"] = json!("可批准离线准备，需本机 npm 已缓存锁定包");
    Ok(())
}

/// `String(entry[key])`, with a missing key as `"undefined"`.
fn field(entry: &Value, key: &str) -> String {
    entry.get(key).map_or_else(|| "undefined".into(), js_string)
}

/// npm's own default cache directory (`defaultNpmCache` of preflight.ts):
/// `%LOCALAPPDATA%\npm-cache` on Windows (falling back to `<home>\npm-cache` when `LOCALAPPDATA`
/// is unset or empty), and `<home>/.npm` elsewhere.
fn default_npm_cache(windows: bool, local_app_data: Option<&OsStr>, home: &Path) -> PathBuf {
    if windows {
        let base = local_app_data.filter(|v| !v.is_empty()).map(Path::new).unwrap_or(home);
        base.join("npm-cache")
    } else {
        home.join(".npm")
    }
}

/// The environment of the prepared steps: nothing of the user's setup but `PATH`, and the
/// kernel user's own npm cache (`%LOCALAPPDATA%\npm-cache` on Windows, `<home>/.npm` elsewhere),
/// where the locked packages must already be.
fn prepare_env(home: &Path) -> Vec<(String, String)> {
    let windows = cfg!(windows);
    let base = process::env::from_kernel(&Vec::new());
    let text = home.to_string_lossy().to_string();
    let mut env: Vec<(String, String)> = Vec::new();
    // PATHEXT is not in the TypeScript kernel's list; without it npm.cmd is not found on Windows.
    for key in ["PATH", "SYSTEMROOT", "PATHEXT"] {
        if let Some(value) = process::env::lookup(&base, key, windows) {
            env.push((key.into(), value.to_string_lossy().to_string()));
        }
    }
    for (key, value) in [
        ("HOME", text.as_str()),
        ("USERPROFILE", text.as_str()),
        ("TMPDIR", text.as_str()),
        ("CI", "1"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("npm_config_update_notifier", "false"),
    ] {
        env.push((key.into(), value.into()));
    }
    if windows {
        // Node's temp folder on Windows is TEMP or TMP; keep it inside the scratch home too.
        env.push(("TEMP".into(), text.clone()));
        env.push(("TMP".into(), text));
    }
    let cache = default_npm_cache(windows, process::env::lookup(&base, "LOCALAPPDATA", windows), &crate::fsutil::home_dir());
    env.push(("npm_config_cache".into(), cache.to_string_lossy().to_string()));
    env
}

/// Why the prepared checks did not run.
#[derive(Debug, PartialEq)]
pub enum Unprepared {
    /// The packages or the candidate do not allow it (`Err` of the TypeScript kernel).
    Failed(String),
    /// A step did not come to its own end; the sentence is for the user. With the `blockReason` when it was git's.
    NoAnswer(String, Option<&'static str>),
}

impl From<String> for Unprepared {
    fn from(reason: String) -> Self {
        Unprepared::Failed(reason)
    }
}

async fn step(spec: Spec, cwd: &Path, is_git: bool) -> Result<(), Unprepared> {
    let name = format!("{} {}", spec.program, spec.args.first().map_or("", String::as_str));
    let unanswered = |told: String, ended: Ended| Err(Unprepared::NoAnswer(told, is_git.then(|| review::git_reason(ended))));
    match process::run(spec.cwd(cwd).time_limit(STEP_LIMIT).output(Output::Capture(64 * 1024))).await {
        Ok(done) if done.success() => Ok(()),
        Ok(done) if done.timed_out => unanswered(format!("离线准备没有在时限内完成（{name}），检查没有运行，请重试。"), Ended::TimedOut),
        Ok(done) if done.stopped => unanswered("程序正在退出，离线准备没有做完，检查没有运行。".into(), Ended::Stopped),
        Ok(done) => Err(Unprepared::Failed(format!("{name}: {}", done.stderr.trim()))),
        Err(e) if Ended::of_start(&e) == Ended::Missing => Err(Unprepared::Failed(e.to_string())),
        // It may well be there: nothing is known about the dependencies.
        Err(e) => unanswered(format!("离线准备没能开始（{name}：{e}），检查没有运行，请重试。"), Ended::of_start(&e)),
    }
}

/// `preparedChecks`: installs the locked packages offline in a fresh clone of the candidate, outside
/// every existing work tree, and runs the trusted checks there. The clone is removed afterwards.
pub async fn prepared_checks(
    cwd: &Path,
    candidate: &str,
    base: &str,
    names: &[String],
    approved: impl Fn(&[Command]) -> bool,
    limit: Duration,
    lock_hash: &str,
) -> Result<Vec<Check>, Unprepared> {
    let home: PathBuf = std::env::temp_dir().join(format!("af-prepare-{}", util::uuid_prefix(12)));
    std::fs::create_dir(&home).map_err(|e| e.to_string())?;
    let result = async {
        let home = super::git_run::realpath(&home).map_err(|e| e.to_string())?;
        let copy = home.join("copy");
        let env = Env::Exact(prepare_env(&home));
        let source = cwd.to_string_lossy().to_string();
        let target = copy.to_string_lossy().to_string();
        step(process::git::spec(["clone", "--no-local", "--no-checkout", "--", &source, &target], env.clone()), &home, true).await?;
        step(process::git::spec(["checkout", "--detach", candidate], env.clone()), &copy, true).await?;
        let (plan, silent) = look(&copy, base, candidate).await;
        if let Some(ended) = silent {
            let told = format!("{}。检查没有运行，请重试。", plan["note"].as_str().unwrap_or_default());
            return Err(Unprepared::NoAnswer(told, Some(review::git_reason(ended))));
        }
        if plan["eligible"] != true || plan["lockHash"] != lock_hash {
            return Err(Unprepared::Failed("清单或锁已变化".into()));
        }
        let exclude = copy.join(".git").join("info");
        std::fs::create_dir_all(&exclude).map_err(|e| e.to_string())?;
        use std::io::Write;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(exclude.join("exclude"))
            .and_then(|mut f| f.write_all(b"\n/node_modules/\n"))
            .map_err(|e| e.to_string())?;
        let install = ["ci", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", "--no-workspaces"];
        step(Spec::new("npm", install).env(env).contain_subtree(), &copy, false).await?;
        Ok(review::run_trusted_checks(&copy, candidate, base, names, names, approved, limit).await)
    }
    .await;
    let _ = std::fs::remove_dir_all(&home);
    result
}

/// Run id → the lock hash the user approved an offline preparation for (`prepareLock`).
static PREPARE_LOCKS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// The `prepare` recovery: the run's next review prepares the locked packages first.
pub fn set_prepare_lock(run_id: &str, lock_hash: &str) {
    PREPARE_LOCKS.lock().unwrap_or_else(|e| e.into_inner()).insert(run_id.into(), lock_hash.into());
}

/// Any other dispatch of the run reviews without preparing.
pub fn clear_prepare_lock(run_id: &str) {
    PREPARE_LOCKS.lock().unwrap_or_else(|e| e.into_inner()).remove(run_id);
}

/// The lock of the run's prepared review, taken once by that review.
pub fn take_prepare_lock(run_id: &str) -> Option<String> {
    PREPARE_LOCKS.lock().unwrap_or_else(|e| e.into_inner()).remove(run_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::pretend::{End, in_dir, pretend};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path) -> String {
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.name=Fixture", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "t"]);
        git(dir, &["rev-parse", "HEAD"])
    }

    const INTEGRITY: &str = "sha512-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==";

    fn lock(packages: Value) -> String {
        let mut all = json!({"": {"name": "x"}});
        for (k, v) in packages.as_object().unwrap() {
            all[k] = v.clone();
        }
        json!({"lockfileVersion": 3, "packages": all}).to_string()
    }

    /// A repository with `files` at the base and the same files at the candidate plus one change.
    async fn plan_of(label: &str, files: &[(&str, String)]) -> Value {
        let dir = util::test_dir(label);
        git(&dir, &["init", "-q"]);
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let base = commit(&dir);
        std::fs::write(dir.join("src.txt"), "changed").unwrap();
        let sha = commit(&dir);
        preflight(&dir, &base, &sha).await
    }

    fn manifest() -> String {
        json!({"name": "x", "scripts": {"test": "node t", "build": "  ", "typecheck": 1}}).to_string()
    }

    #[tokio::test]
    async fn a_single_npm_package_with_a_registry_lock_is_eligible() {
        let text = lock(
            json!({"node_modules/@scope/a.b": {"resolved": "https://registry.npmjs.org/@scope/a.b/-/a.b-1.0.0.tgz", "integrity": INTEGRITY}}),
        );
        let plan = plan_of("preflight-ok", &[("package.json", manifest()), ("package-lock.json", text.clone())]).await;
        assert_eq!(plan["eligible"], true, "{plan}");
        assert_eq!(plan["manager"], "npm");
        assert_eq!(plan["locks"], json!(["package-lock.json"]));
        assert_eq!(plan["scripts"], json!(["test"]));
        assert_eq!(plan["note"], "可批准离线准备，需本机 npm 已缓存锁定包");
        assert_eq!(plan["lockHash"], json!(util::hex(&Sha256::digest(text.as_bytes()))));
        // The acceptance fixture: a lock with only the root package.
        let bare = plan_of(
            "preflight-bare",
            &[
                ("package.json", r#"{"scripts":{"test":"node test"}}"#.into()),
                ("package-lock.json", r#"{"lockfileVersion":3,"packages":{"":{}}}"#.into()),
            ],
        )
        .await;
        assert_eq!(bare["eligible"], true, "{bare}");
    }

    /// A label, the files of the base commit and the manager the plan names.
    type Case = (&'static str, Vec<(&'static str, String)>, &'static str);

    #[tokio::test]
    async fn other_managers_workspaces_and_foreign_packages_are_not_eligible() {
        let good = |name: &str| json!({name: {"resolved": "https://registry.npmjs.org/a/-/a-1.tgz", "integrity": INTEGRITY}});
        let cases: Vec<Case> = vec![
            ("pnpm", vec![("package.json", manifest()), ("pnpm-lock.yaml", "lockfileVersion: 9\n".into())], "pnpm"),
            (
                "two-locks",
                vec![("package.json", manifest()), ("package-lock.json", lock(json!({}))), ("yarn.lock", "\n".into())],
                "未知或冲突",
            ),
            (
                "declared",
                vec![("package.json", json!({"packageManager": "pnpm@9.0.0"}).to_string()), ("package-lock.json", lock(json!({})))],
                "未知或冲突",
            ),
            ("workspaces", vec![("package.json", json!({"workspaces": []}).to_string()), ("package-lock.json", lock(json!({})))], "npm"),
            ("npmrc", vec![("package.json", manifest()), ("package-lock.json", lock(json!({}))), (".npmrc", "x=1\n".into())], "npm"),
            (
                "v2",
                vec![("package.json", manifest()), ("package-lock.json", json!({"lockfileVersion": 2, "packages": {"": {}}}).to_string())],
                "npm",
            ),
            (
                "legacy",
                vec![
                    ("package.json", manifest()),
                    ("package-lock.json", json!({"lockfileVersion": 3, "packages": {"": {}}, "dependencies": {}}).to_string()),
                ],
                "npm",
            ),
            (
                "foreign",
                vec![
                    ("package.json", manifest()),
                    (
                        "package-lock.json",
                        lock(json!({"node_modules/a": {"resolved": "https://example.test/a.tgz", "integrity": INTEGRITY}})),
                    ),
                ],
                "npm",
            ),
            (
                "sha1",
                vec![
                    ("package.json", manifest()),
                    (
                        "package-lock.json",
                        lock(json!({"node_modules/a": {"resolved": "https://registry.npmjs.org/a/-/a-1.tgz", "integrity": "sha1-abc="}})),
                    ),
                ],
                "npm",
            ),
            (
                "link",
                vec![
                    ("package.json", manifest()),
                    (
                        "package-lock.json",
                        lock(
                            json!({"node_modules/a": {"link": true, "resolved": "https://registry.npmjs.org/a/-/a-1.tgz", "integrity": INTEGRITY}}),
                        ),
                    ),
                ],
                "npm",
            ),
            ("nested-path", vec![("package.json", manifest()), ("package-lock.json", lock(good("packages/a")))], "npm"),
            ("broken-json", vec![("package.json", manifest()), ("package-lock.json", "{".into())], "npm"),
        ];
        // Each case is its own repository; they run side by side.
        let runs: Vec<_> = cases
            .into_iter()
            .map(|(label, files, manager)| {
                let files: Vec<(&'static str, String)> = files;
                tokio::spawn(async move { (label, manager, plan_of(&format!("preflight-{label}"), &files).await) })
            })
            .collect();
        for run in runs {
            let (label, manager, plan) = run.await.unwrap();
            assert_eq!(plan["eligible"], false, "{label}: {plan}");
            assert_eq!(plan["manager"], manager, "{label}");
        }
        let unicode =
            plan_of("preflight-unicode", &[("package.json", manifest()), ("package-lock.json", lock(good("node_modules/é")))]).await;
        assert_eq!(unicode["eligible"], false, "\\w is ASCII only");
    }

    #[tokio::test]
    async fn a_changed_manifest_or_lock_needs_a_new_baseline() {
        let dir = util::test_dir("preflight-drift");
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("package.json"), manifest()).unwrap();
        std::fs::write(dir.join("package-lock.json"), lock(json!({}))).unwrap();
        let base = commit(&dir);
        std::fs::write(dir.join("package-lock.json"), "{}").unwrap();
        let sha = commit(&dir);
        let plan = preflight(&dir, &base, &sha).await;
        assert_eq!((plan["eligible"].clone(), plan["note"].clone()), (json!(false), json!("清单、锁或安装配置变化，需重新确认基线")));
        assert!(plan["lockHash"].is_string(), "the hash of the base lock is kept");
        let missing = preflight(&dir, &"0".repeat(40), &sha).await;
        assert_eq!((&missing["eligible"], &missing["unread"]), (&json!(false), &json!(true)), "an error of git says nothing: {missing}");
        assert!(missing["note"].as_str().unwrap().contains("没能核对依赖清单和锁文件"), "{missing}");
    }

    #[test]
    fn javascript_string_and_truthiness_of_json() {
        assert_eq!(js_string(&json!(["https://registry.npmjs.org/a", null])), "https://registry.npmjs.org/a,");
        assert_eq!(
            (js_string(&json!(3)), js_string(&json!({"a": 1})), js_string(&json!(true))),
            ("3".into(), "[object Object]".into(), "true".into())
        );
        assert!(js_truthy(&json!([])) && js_truthy(&json!({})) && !js_truthy(&json!("")) && !js_truthy(&json!(0)));
    }

    #[test]
    fn default_npm_cache_matches_platform_and_local_app_data() {
        let home = Path::new("/users/alice");
        assert_eq!(
            default_npm_cache(true, Some(OsStr::new("C:\\Users\\alice\\AppData\\Local")), home),
            Path::new("C:\\Users\\alice\\AppData\\Local").join("npm-cache")
        );
        assert_eq!(default_npm_cache(true, None, home), home.join("npm-cache"));
        assert_eq!(default_npm_cache(true, Some(OsStr::new("")), home), home.join("npm-cache"));
        assert_eq!(default_npm_cache(false, Some(OsStr::new("/ignored")), home), home.join(".npm"));
        assert_eq!(default_npm_cache(false, None, home), home.join(".npm"));
    }

    #[test]
    fn a_prepare_lock_is_taken_once_and_cleared_by_any_other_dispatch() {
        set_prepare_lock("run_a", "h1");
        assert_eq!(take_prepare_lock("run_a").as_deref(), Some("h1"));
        assert_eq!(take_prepare_lock("run_a"), None);
        set_prepare_lock("run_b", "h2");
        clear_prepare_lock("run_b");
        assert_eq!(take_prepare_lock("run_b"), None);
    }

    #[tokio::test]
    async fn a_changed_lock_stops_the_prepared_checks_before_installing() {
        let dir = util::test_dir("prepared-drift");
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("package.json"), manifest()).unwrap();
        std::fs::write(dir.join("package-lock.json"), lock(json!({}))).unwrap();
        let base = commit(&dir);
        std::fs::write(dir.join("src.txt"), "changed").unwrap();
        let sha = commit(&dir);
        let plan = preflight(&dir, &base, &sha).await;
        assert_eq!(plan["eligible"], true, "{plan}");
        let names = vec!["test".to_string()];
        let wrong = prepared_checks(&dir, &sha, &base, &names, |_| true, Duration::from_secs(10), "0").await;
        assert_eq!(wrong.unwrap_err(), Unprepared::Failed("清单或锁已变化".into()));
        let bad = prepared_checks(&dir, &"0".repeat(40), &base, &names, |_| true, Duration::from_secs(10), "0").await;
        assert!(matches!(bad, Err(Unprepared::Failed(_))), "an unknown candidate cannot be checked out: {bad:?}");
    }

    async fn eligible_repo(label: &str) -> (util::TestDir, String, String) {
        let dir = util::test_dir(label);
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("package.json"), manifest()).unwrap();
        std::fs::write(dir.join("package-lock.json"), lock(json!({}))).unwrap();
        std::fs::write(dir.join(label), "").unwrap();
        let base = commit(&dir);
        std::fs::write(dir.join("src.txt"), "changed").unwrap();
        let sha = commit(&dir);
        (dir, base, sha)
    }

    // GT1: git's silence is no property of the project.
    #[tokio::test]
    async fn a_silent_git_is_not_a_project_that_needs_manual_preparation() {
        let (dir, base, sha) = eligible_repo("preflight-silent").await;
        for words in
            [&["--name-only", "ls-tree"][..], &["ls-tree", "package.json"], &["cat-file"], &["ls-tree", "package-lock.json"], &["diff"]]
        {
            let silence = pretend(End::TimedOut, in_dir(&dir, words));
            let plan = preflight(&dir, &base, &sha).await;
            assert_eq!(silence.hits(), 1, "{words:?}");
            assert_eq!((&plan["eligible"], &plan["unread"]), (&json!(false), &json!(true)), "{words:?}: {plan}");
            assert_eq!(plan["note"], "git 没有及时回应，没能核对依赖清单和锁文件", "{words:?}");
        }
        let plan = preflight(&dir, &base, &sha).await;
        assert_eq!((&plan["eligible"], plan.get("unread")), (&json!(true), None), "{plan}");
        // A project without a manifest really needs manual preparation.
        let bare = plan_of("preflight-really-bare", &[("a.txt", "a".into())]).await;
        assert_eq!((&bare["note"], bare.get("unread")), (&json!("缺少可核对的可信清单，需人工准备"), None));
    }

    #[tokio::test]
    async fn a_preparation_that_ran_out_of_time_is_not_a_missing_dependency() {
        let label = "prepared-silent";
        let (dir, base, sha) = eligible_repo(label).await;
        let hash = preflight(&dir, &base, &sha).await["lockHash"].as_str().unwrap().to_string();
        let names = vec!["test".to_string()];
        let prepared = async || prepared_checks(&dir, &sha, &base, &names, |_| true, Duration::from_secs(10), &hash).await;
        let source = dir.to_string_lossy().to_string();
        let mine = move |s: &Spec| s.cwd.as_ref().is_some_and(|c| c.join(label).is_file());
        type When = Box<dyn Fn(&Spec) -> bool + Send + Sync>;
        let steps: [(&str, When); 3] = [
            ("clone", Box::new(move |s: &Spec| s.args.iter().any(|a| a == "clone") && s.args.contains(&source))),
            ("清单", Box::new(move |s: &Spec| mine(s) && s.args.iter().any(|a| a == "ls-tree"))),
            ("npm ci", Box::new(move |s: &Spec| mine(s) && s.program == "npm" && s.args.iter().any(|a| a == "ci"))),
        ];
        for (step, when) in steps {
            let silence = pretend(End::TimedOut, when);
            let got = prepared().await;
            assert_eq!(silence.hits(), 1, "{step}");
            let Err(Unprepared::NoAnswer(told, git)) = got else { panic!("{step}: {got:?}") };
            // Only git's own silence is told as git's.
            assert_eq!(git, (step != "npm ci").then_some(review::GIT_SILENT), "{step}");
            assert!(told.contains(step) && told.contains("检查没有运行，请重试"), "{step}: {told}");
        }
        // A Git that could not be started, or not be looked for, says nothing of the dependencies; one that is not there does.
        for (end, known) in [(End::NotStarted, false), (End::Unreadable, false), (End::NotFound, true)] {
            let source = dir.to_string_lossy().to_string();
            let silence = pretend(end, move |s: &Spec| s.args.iter().any(|a| a == "clone") && s.args.contains(&source));
            let got = prepared().await;
            assert_eq!(silence.hits(), 1, "{end:?}");
            match got {
                Err(Unprepared::Failed(_)) if known => {}
                Err(Unprepared::NoAnswer(told, git)) if !known => {
                    assert!(told.contains("检查没有运行，请重试"), "{told}");
                    assert_eq!(git, Some(review::GIT_FAILED), "{end:?}");
                }
                got => panic!("{end:?}: {got:?}"),
            }
        }
        // The program is on its way out: that is no fault of the project.
        let source = dir.to_string_lossy().to_string();
        let _stopped = pretend(End::Stopped, move |s: &Spec| s.args.iter().any(|a| a == "clone") && s.args.contains(&source));
        let got = prepared().await;
        assert!(matches!(&got, Err(Unprepared::NoAnswer(told, _)) if told.contains("程序正在退出")), "{got:?}");
    }

    /// See `in_git_hook`: the exact list has no git variable of the kernel's environment.
    #[tokio::test]
    async fn an_offline_install_does_not_get_the_git_variables_of_a_hook() {
        let Some(probe) = crate::process::git::tests::in_git_hook(concat!(
            module_path!(),
            "::an_offline_install_does_not_get_the_git_variables_of_a_hook"
        ))
        .await
        else {
            return;
        };
        let spec = Spec::new(probe.cli(), Vec::<String>::new()).cwd(probe.own()).env(Env::Exact(prepare_env(&probe.own())));
        assert!(process::run(spec).await.unwrap().success());
        probe.check(&probe.own(), false);
    }
}
