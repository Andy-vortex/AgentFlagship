use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::local::mirror::Source;
use crate::local::scan::{CLOUD_ATTRIBUTES, Native, Probe, Thresholds};
use crate::server::{AppState, Hub};

static LIMITS: LazyLock<Mutex<HashMap<PathBuf, Thresholds>>> = LazyLock::new(Mutex::default);

/// The size tiers `jobs` uses for this folder in a test; `None` means the real ones.
pub fn limits_for(root: &Path) -> Option<Thresholds> {
    LIMITS.lock().unwrap().get(root).copied()
}

const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn put(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

#[cfg(windows)]
fn link_dir(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J", link.file_name().unwrap().to_str().unwrap(), target.to_str().unwrap()])
        .current_dir(link.parent().unwrap())
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[cfg(not(windows))]
fn link_dir(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Every entry below `root`: kind, size, modification time, read-only flag, content hash or link target.
fn snapshot(root: &Path) -> BTreeMap<String, (String, u64, Option<SystemTime>, bool)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let meta = fs::symlink_metadata(&dir).unwrap();
        out.insert(format!("{prefix}/"), ("dir".into(), 0, meta.modified().ok(), meta.permissions().readonly()));
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let rel = format!("{prefix}/{}", entry.file_name().to_string_lossy());
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            if meta.file_type().is_symlink() {
                out.insert(rel, (format!("link {:?}", fs::read_link(entry.path()).unwrap()), 0, None, false));
            } else if meta.is_dir() {
                stack.push((entry.path(), rel));
            } else {
                let hash = util::hex(&Sha256::digest(fs::read(entry.path()).unwrap()));
                out.insert(rel, (hash, meta.len(), meta.modified().ok(), meta.permissions().readonly()));
            }
        }
    }
    out
}

/// A kernel state with its real router (Host, Origin and token checks included) on a real port.
struct World {
    state: Shared,
    base: String,
    events: UnboundedReceiver<Value>,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<io::Result<()>>,
    data: util::TestDir,
}

impl Drop for World {
    fn drop(&mut self) {
        self.server.abort();
        self.state.db.close();
    }
}

async fn world(label: &str) -> World {
    let data = util::test_dir(&format!("local-routes-{label}-data"));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hub = Arc::new(Hub::default());
    let events = hub.tap_for_test();
    let state: Shared = Arc::new(AppState {
        access: crate::access::Access::new(port, false),
        db: crate::db::Db::start(crate::db::open_database(&data).unwrap().conn),
        secrets: Arc::new(crate::secret::SecretBox::new(data.join("secret.key"))),
        pty: crate::pty::PtyManager::new(crate::server::pty_events(hub.clone())),
        hub,
        installs: crate::install::Installs::default(),
        home: data.to_path_buf(),
        data_dir: data.to_path_buf(),
        workspace: data.to_string_lossy().into_owned(),
        ui: None,
        cli_store: RwLock::new(Vec::new()),
        first_installed_cli: "claude".into(),
        orchestrator: crate::orchestrator::Orchestrator::default(),
        quotas: crate::quota::Tracker::load(&data),
        skills: crate::skills::Library::open(&data),
        relays: crate::relays::Cache::default(),
        code_index: crate::code_index::Indexer::default(),
    });
    let app = crate::server::router(state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    World { state, base: format!("http://127.0.0.1:{port}"), events, client, server, data }
}

impl World {
    async fn send(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut request = self.client.request(method, format!("{}{path}", self.base)).bearer_auth(self.state.access.token());
        if !body.is_null() {
            request = request.header("content-type", "application/json").body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        (status, serde_json::from_str(&response.text().await.unwrap()).unwrap_or(Value::Null))
    }

    async fn create(&self, root: &Path, extra: Value) -> (u16, Value) {
        let mut body = json!({ "path": root.to_string_lossy(), "consent": { "accepted": true, "textHash": HASH } });
        for (key, value) in extra.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        self.send("POST", "/api/local-projects", body).await
    }

    /// The next event of project `id` that shows no running operation. 60 s guard a hang only.
    async fn settled(&mut self, id: &str) -> Value {
        self.until(id, |p| p["progress"].is_null()).await.pop().unwrap()
    }

    async fn until(&mut self, id: &str, done: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(60), self.events.recv()).await.expect("an event").expect("open hub");
            if event["type"] == "LOCAL_PROJECT_UPDATED" && event["id"] == id {
                seen.push(event["project"].clone());
                if done(seen.last().unwrap()) {
                    return seen;
                }
            }
        }
    }

    /// Creates a project for `root` and waits until its first import has ended.
    async fn import(&mut self, root: &Path, extra: Value) -> Value {
        let (status, body) = self.create(root, extra).await;
        assert_eq!(status, 202, "{body}");
        let id = body["project"]["id"].as_str().unwrap().to_string();
        self.settled(&id).await
    }

    fn project_dir(&self, project: &Value) -> PathBuf {
        self.data.join("local").join(project["id"].as_str().unwrap())
    }
}

fn url(project: &Value, tail: &str) -> String {
    format!("/api/local-projects/{}{tail}", project["id"].as_str().unwrap())
}

fn code(answer: &(u16, Value)) -> (u16, &str) {
    (answer.0, answer.1["code"].as_str().unwrap_or(""))
}

fn limit(root: &Path, direct: u64, confirm: u64) {
    LIMITS.lock().unwrap().insert(root.to_path_buf(), Thresholds { direct_files: direct, confirm_files: confirm, ..Thresholds::V1 });
}

fn paths(list: &Value) -> Vec<&str> {
    list["items"].as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap()).collect()
}

// R1
#[tokio::test]
async fn inspect_tells_git_from_local_and_writes_nothing() {
    let w = world("inspect").await;
    let plain = util::test_dir("local-routes-inspect-plain");
    put(&plain, "a.txt", b"a");
    let repo = util::test_dir("local-routes-inspect-git");
    put(&repo, ".git/HEAD", b"ref: refs/heads/main\n");
    put(&repo, "sub/a.txt", b"a");
    let before = (snapshot(&plain), snapshot(&repo));
    let w = &w;
    let inspect = |path: String| async move { w.send("POST", "/api/local-projects/inspect", json!({ "path": path })).await };

    for (path, kind) in [(repo.to_path_buf(), "git"), (repo.join("sub"), "git"), (plain.to_path_buf(), "localFolder")] {
        let (status, body) = inspect(path.to_string_lossy().into_owned()).await;
        assert_eq!((status, body["kind"].as_str().unwrap(), &body["reason"], &body["project"]), (200, kind, &Value::Null, &Value::Null));
        assert_eq!(body["gitAvailable"], true);
        assert_eq!(
            body["volume"],
            json!({ "fileSystem": null, "writeBack": "unknown", "freeBytes": null, "neededBytes": null, "enough": null })
        );
    }
    let data = w.data.to_path_buf();
    for path in
        [plain.join("missing"), plain.join("a.txt"), PathBuf::from("relative"), data.clone(), data.join("x"), data.parent().unwrap().into()]
    {
        let (status, body) = inspect(path.to_string_lossy().into_owned()).await;
        assert_eq!((status, body["kind"].as_str().unwrap()), (200, "unsupported"), "{path:?}");
        assert!(body["reason"].as_str().is_some_and(|r| !r.is_empty()), "{path:?}");
    }
    assert_eq!(code(&w.send("POST", "/api/local-projects/inspect", json!({})).await), (400, "INVALID_LOCAL_PROJECT"));
    assert_eq!(w.send("GET", "/api/local-projects", Value::Null).await, (200, json!({ "projects": [] })));
    assert!(!data.join("local").exists(), "nothing was written");
    assert_eq!((snapshot(&plain), snapshot(&repo)), before);
}

// R2
#[tokio::test]
async fn a_folder_is_imported_with_progress_and_the_users_folder_is_untouched() {
    let mut w = world("import").await;
    let user = util::test_dir("local-routes-import");
    let outside = util::test_dir("local-routes-import-outside");
    put(&user, "说明 书.txt", b"hello\r\n");
    put(&user, "src/main.rs", b"fn main() {}\n");
    put(&user, ".env", b"KEY=1");
    put(&user, "my-secret-plan.txt", b"plan");
    put(&user, "big.bin", &[7u8; 64]);
    put(&user, "node_modules/x/index.js", b"x");
    put(&user, "nested/.git/HEAD", b"x");
    put(&user, "nested/a.txt", b"n");
    link_dir(&user.join("shortcut"), &outside);
    let before = snapshot(&user);

    let (status, body) = w.create(&user, json!({ "singleFileBytes": 32 })).await;
    assert_eq!((status, body["project"]["status"].as_str().unwrap()), (202, "SCANNING"));
    let id = body["project"]["id"].as_str().unwrap().to_string();
    let seen = w.until(&id, |p| p["progress"].is_null()).await;
    let mut statuses: Vec<&str> = seen.iter().map(|p| p["status"].as_str().unwrap()).collect();
    statuses.dedup();
    assert_eq!(statuses, ["SCANNING", "COPYING", "RECORDING", "READY"]);
    let recording = seen.iter().find(|p| p["status"] == "RECORDING").unwrap();
    assert_eq!((&recording["progress"]["files"], &recording["progress"]["totalFiles"]), (&json!(3), &json!(3)));
    let project = seen.last().unwrap();
    assert_eq!((&project["hasCopy"], &project["problem"], &project["ask"]), (&json!(true), &Value::Null, &Value::Null));

    let (status, detail) = w.send("GET", &url(project, ""), Value::Null).await;
    assert_eq!(status, 200);
    let left = &detail["report"]["leftOut"];
    assert_eq!(paths(&left["sensitive"]), [".env", "my-secret-plan.txt"]);
    assert_eq!(left["sensitive"]["include"], "tick");
    assert_eq!(left["tooLarge"], json!({ "total": 1, "items": [{ "path": "big.bin", "bytes": 64 }], "include": "raiseLimit" }));
    assert_eq!(left["links"], json!({ "total": 1, "items": [{ "path": "shortcut" }], "include": "no" }));
    assert_eq!((left["cloudOnly"]["total"].as_u64(), left["unreadable"]["total"].as_u64()), (Some(0), Some(0)));
    assert_eq!(paths(&detail["report"]["notes"]["nestedRepos"]), ["nested"]);
    assert_eq!((&detail["report"]["totalFiles"], &detail["volume"]["enough"]), (&json!(3), &Value::Null));
    let content = detail["report"]["totalBytes"].as_u64().unwrap();
    assert_eq!(detail["volume"]["neededBytes"], json!(content * 3 + 2 * 1024 * 1024 * 1024));

    let mirror = w.project_dir(project).join("mirror");
    assert_eq!(fs::read(mirror.join("说明 书.txt")).unwrap(), b"hello\r\n");
    for absent in [".env", "my-secret-plan.txt", "big.bin", "node_modules", "shortcut"] {
        assert!(!mirror.join(absent).exists(), "{absent}");
    }
    assert_eq!(snapshot(&user), before);
    // The same folder twice, and a folder inside a Git repository.
    assert_eq!(code(&w.create(&user, json!({})).await), (409, "LOCAL_PROJECT_EXISTS"));
    assert_eq!(code(&w.create(&user.join("nested"), json!({})).await), (409, "LOCAL_FOLDER_IS_GIT"));
    // The report is there after a restart (the live table is empty then).
    jobs::forget(&id);
    let (_, again) = w.send("GET", &url(project, ""), Value::Null).await;
    assert_eq!((&again["report"], again["project"]["status"].as_str()), (&detail["report"], Some("READY")));
}

// R3
#[tokio::test]
async fn sensitive_files_come_in_one_by_one_and_rules_reach_the_copy() {
    let mut w = world("tick").await;
    let user = util::test_dir("local-routes-tick");
    put(&user, "a.txt", b"a");
    put(&user, "docs/[草稿] {a} secret!.txt", b"1");
    put(&user, "docs/other-secret.txt", b"2");
    put(&user, "secrets/readme.txt", b"3");
    put(&user, "secrets/server.key", b"4");
    put(&user, ".env", b"5");
    let project = w.import(&user, json!({})).await;
    let before = snapshot(&user);
    let mirror = w.project_dir(&project).join("mirror");
    let odd = "docs/[草稿] {a} secret!.txt";

    let (_, detail) = w.send("GET", &url(&project, ""), Value::Null).await;
    assert_eq!(paths(&detail["report"]["leftOut"]["sensitive"]), [".env", odd, "docs/other-secret.txt", "secrets/"]);
    let (status, body) = w.send("PATCH", &url(&project, ""), json!({ "include": [odd, "secrets/"], "ignore": ["later/"] })).await;
    assert_eq!((status, &body["project"]["include"]), (200, &json!([odd, "secrets/"])));
    assert!(!mirror.join(odd).exists(), "the copy changes at the next refresh");
    assert_eq!(w.send("POST", &url(&project, "/refresh"), Value::Null).await.0, 202);
    let id = project["id"].as_str().unwrap();
    // Events up to here: the PATCH (idle), then the refresh.
    w.until(id, |p| !p["progress"].is_null()).await;
    assert_eq!(w.settled(id).await["status"], "READY");
    assert_eq!(fs::read(mirror.join(odd)).unwrap(), b"1");
    assert_eq!(fs::read(mirror.join("secrets/readme.txt")).unwrap(), b"3");
    for absent in ["docs/other-secret.txt", "secrets/server.key", ".env"] {
        assert!(!mirror.join(absent).exists(), "{absent} was not ticked");
    }
    let (_, detail) = w.send("GET", &url(&project, ""), Value::Null).await;
    assert_eq!(paths(&detail["report"]["leftOut"]["sensitive"]), [".env", "docs/other-secret.txt", "secrets/server.key"]);
    let exclude = fs::read_to_string(mirror.join(".git/info/exclude")).unwrap();
    assert!(exclude.contains("later/\n"), "a rule set after the import is in the copy's exclude file");

    for bad in [
        json!({ "ignore": ["!.env*"] }),
        json!({ "ignore": [" !*secret*"] }),
        json!({ "include": ["../x"] }),
        json!({ "include": ["/etc/passwd"] }),
        json!({ "include": [""] }),
        json!({ "disabledRules": [".git"] }),
        json!({ "disabledRules": ["nothing/"] }),
        json!({ "singleFileBytes": 209_715_201 }),
        json!({ "singleFileBytes": 0 }),
        json!({ "ignore": "x" }),
    ] {
        assert_eq!(code(&w.send("PATCH", &url(&project, ""), bad.clone()).await), (400, "INVALID_LOCAL_PROJECT"), "{bad}");
    }
    let (_, detail) = w.send("GET", &url(&project, ""), Value::Null).await;
    assert_eq!(detail["project"]["ignore"], json!(["later/"]), "a refused change changes nothing");
    assert_eq!(snapshot(&user), before);
}

// R4
#[tokio::test]
async fn one_yes_is_for_one_folder_and_one_import() {
    let mut w = world("ask").await;
    let (first, second) = (util::test_dir("local-routes-ask-1"), util::test_dir("local-routes-ask-2"));
    for user in [&first, &second] {
        put(user, "a.txt", b"a");
        put(user, "b.txt", b"b");
        limit(user, 1, 5);
    }
    let one = w.import(&first, json!({})).await;
    let two = w.import(&second, json!({})).await;
    for project in [&one, &two] {
        assert_eq!((project["status"].as_str(), project["ask"]["files"].as_u64()), (Some("NEEDS_APPROVAL"), Some(2)));
        assert!(!w.project_dir(project).exists(), "nothing is written before the user's yes");
    }
    let yes = |ask: &Value| json!({ "askId": ask["ask"]["id"], "accepted": true, "textHash": HASH });
    // The yes to the second folder does not open the first, and does not use up its question.
    assert_eq!(code(&w.send("POST", &url(&one, "/answer"), yes(&two)).await), (409, "LOCAL_PROJECT_ASK_GONE"));
    let ask = one["ask"]["id"].clone();
    for bad in [
        json!({ "askId": ask, "textHash": HASH }),
        json!({ "askId": ask, "accepted": false, "textHash": HASH }),
        json!({ "askId": ask, "accepted": "true", "textHash": HASH }),
        json!({ "askId": ask, "accepted": true }),
        json!({ "askId": ask, "accepted": true, "textHash": "x" }),
        json!({ "accepted": true, "textHash": HASH }),
    ] {
        assert_eq!(code(&w.send("POST", &url(&one, "/answer"), bad.clone()).await), (400, "INVALID_LOCAL_PROJECT"), "{bad}");
    }
    assert_eq!(w.send("POST", &url(&one, "/answer"), yes(&one)).await.0, 202);
    let id = one["id"].as_str().unwrap();
    let done = w.settled(id).await;
    assert_eq!((done["status"].as_str(), &done["ask"]), (Some("READY"), &Value::Null));
    assert!(!w.project_dir(&two).exists(), "the other folder still waits");
    // Used up: the same yes again, and the next refresh asks anew.
    assert_eq!(code(&w.send("POST", &url(&one, "/answer"), yes(&one)).await), (409, "LOCAL_PROJECT_ASK_GONE"));
    assert_eq!(w.send("POST", &url(&one, "/refresh"), Value::Null).await.0, 202);
    let again = w.settled(id).await;
    assert_eq!((again["status"].as_str(), &again["hasCopy"]), (Some("NEEDS_APPROVAL"), &json!(true)));
    assert_ne!(again["ask"]["id"], ask);
    // Changing the rules drops the question; so does cancelling.
    let (_, changed) = w.send("PATCH", &url(&one, ""), json!({ "ignore": ["b.txt"] })).await;
    assert_eq!((&changed["project"]["ask"], changed["project"]["status"].as_str()), (&Value::Null, Some("READY")));
    assert_eq!(code(&w.send("POST", &url(&one, "/answer"), yes(&again)).await), (409, "LOCAL_PROJECT_ASK_GONE"));
    let (_, dropped) = w.send("POST", &url(&two, "/cancel"), Value::Null).await;
    assert_eq!(dropped["project"]["problem"]["code"], "LOCAL_PROJECT_CANCELLED");
    assert_eq!(code(&w.send("POST", &url(&two, "/answer"), yes(&two)).await), (409, "LOCAL_PROJECT_ASK_GONE"));
}

// R5
#[tokio::test]
async fn a_folder_that_grew_asks_again_and_a_refused_one_is_refused_whatever_was_answered() {
    let mut w = world("grew").await;
    let user = util::test_dir("local-routes-grew");
    put(&user, "a.txt", b"a");
    put(&user, "b.txt", b"b");
    limit(&user, 1, 3);
    let project = w.import(&user, json!({})).await;
    let id = project["id"].as_str().unwrap();
    let yes = |p: &Value| json!({ "askId": p["ask"]["id"], "accepted": true, "textHash": HASH });

    put(&user, "c.txt", b"c");
    assert_eq!(w.send("POST", &url(&project, "/answer"), yes(&project)).await.0, 202);
    let grown = w.settled(id).await;
    assert_eq!((grown["status"].as_str(), grown["ask"]["files"].as_u64()), (Some("NEEDS_APPROVAL"), Some(3)));

    put(&user, "big/d.txt", b"d");
    assert_eq!(w.send("POST", &url(&project, "/answer"), yes(&grown)).await.0, 202);
    let refused = w.settled(id).await;
    assert_eq!((refused["status"].as_str(), &refused["ask"]), (Some("TOO_LARGE"), &Value::Null));
    assert_eq!(refused["problem"]["code"], "LOCAL_PROJECT_TOO_LARGE");
    assert_eq!(code(&w.send("POST", &url(&project, "/answer"), yes(&grown)).await), (409, "LOCAL_PROJECT_ASK_GONE"));
    let (_, detail) = w.send("GET", &url(&project, ""), Value::Null).await;
    assert_eq!((detail["report"]["tier"].as_str(), &detail["report"]["largestDirs"][0]["path"]), (Some("refused"), &json!("big/")));
    assert!(!w.project_dir(&project).exists(), "nothing was ever written");
    // Still so after a restart.
    jobs::forget(id);
    let (_, detail) = w.send("GET", &url(&project, ""), Value::Null).await;
    assert_eq!(detail["project"]["status"], "TOO_LARGE");
}

// R6
#[tokio::test]
async fn an_answer_opens_only_the_project_and_folder_it_was_given_for() {
    let mut w = world("grant").await;
    let (first, second) = (util::test_dir("local-routes-grant-1"), util::test_dir("local-routes-grant-2"));
    for user in [&first, &second] {
        put(user, "a.txt", b"a");
        put(user, "b.txt", b"b");
        limit(user, 1, 5);
    }
    let one = w.import(&first, json!({})).await;
    let two = w.import(&second, json!({})).await;
    let (id, ask_id) = (one["id"].as_str().unwrap(), one["ask"]["id"].as_str().unwrap());
    let (ask, turn) = jobs::take_ask(id, ask_id).unwrap();
    drop(turn);
    let approval = UserApproval::from_user_answer(ask.report(), HASH).unwrap();
    let grant = Grant::new(ask, approval);
    let other = load(&w.state, two["id"].as_str().unwrap()).await.unwrap();
    let turn = jobs::begin(&other.id, "SCANNING").unwrap();
    jobs::run(&w.state, other.clone(), turn, Some(grant), &Native).await;
    assert_eq!(w.settled(&other.id).await["status"], "NEEDS_APPROVAL");
    assert!(!w.project_dir(&two).exists());
    // The right id with another folder behind it.
    assert_eq!(w.send("POST", &url(&one, "/refresh"), Value::Null).await.0, 202);
    let one = w.settled(id).await;
    let (ask, turn) = jobs::take_ask(id, one["ask"]["id"].as_str().unwrap()).unwrap();
    drop(turn);
    let approval = UserApproval::from_user_answer(ask.report(), HASH).unwrap();
    let grant = Grant::new(ask, approval);
    let mut moved = load(&w.state, id).await.unwrap();
    moved.root_path = second.to_path_buf();
    let turn = jobs::begin(id, "SCANNING").unwrap();
    jobs::run(&w.state, moved, turn, Some(grant), &Native).await;
    assert!(!w.project_dir(&one).exists());
}

// R7
#[tokio::test]
async fn deleting_removes_only_the_copy() {
    let mut w = world("delete").await;
    let (user, other) = (util::test_dir("local-routes-delete"), util::test_dir("local-routes-delete-other"));
    put(&user, "a.txt", b"a");
    put(&user, "sub/b.txt", b"b");
    put(&other, "c.txt", b"c");
    let project = w.import(&user, json!({})).await;
    let kept = w.import(&other, json!({})).await;
    let (before, before_other) = (snapshot(&user), snapshot(&other));
    // A link inside the copy that leads to the user's folder is removed, not followed.
    link_dir(&w.project_dir(&project).join("mirror").join("into-user"), &user);
    assert_eq!(w.send("DELETE", &url(&project, ""), Value::Null).await, (200, json!({ "ok": true })));
    assert!(!w.project_dir(&project).exists());
    let id = project["id"].as_str().unwrap();
    assert_eq!(w.until(id, Value::is_null).await.last(), Some(&Value::Null), "the removal is announced");
    assert_eq!(code(&w.send("GET", &url(&project, ""), Value::Null).await), (404, "LOCAL_PROJECT_NOT_FOUND"));
    assert_eq!((snapshot(&user), snapshot(&other)), (before.clone(), before_other.clone()));
    assert!(w.project_dir(&kept).join("mirror/c.txt").exists(), "the other project keeps its copy");

    // The copy's folder replaced by a link to the user's folder: refused, nothing deleted.
    let dir = w.project_dir(&kept);
    fs::rename(&dir, w.data.join("moved-away")).unwrap();
    link_dir(&dir, &other);
    assert_eq!(code(&w.send("DELETE", &url(&kept, ""), Value::Null).await), (409, "LOCAL_PROJECT_DELETE_FAILED"));
    assert_eq!(snapshot(&other), before_other);
    let (_, detail) = w.send("GET", &url(&kept, ""), Value::Null).await;
    assert_eq!(detail["project"]["problem"]["code"], "LOCAL_PROJECT_DELETE_FAILED");
    // A link to a folder that is nobody's project, first at the project's place, then at `local`.
    let (id, trap) = (kept["id"].as_str().unwrap(), util::test_dir("local-routes-delete-trap"));
    put(&trap, &format!("{id}/theirs.txt"), b"theirs");
    let before_trap = snapshot(&trap);
    let local = w.data.join("local");
    fs::rename(&local, w.data.join("local-away")).unwrap();
    fs::create_dir(&local).unwrap();
    link_dir(&local.join(id), &trap.join(id));
    assert!(files::remove_copy(&w.data, id, &other).is_err());
    fs::rename(&local, w.data.join("local-away-2")).unwrap();
    link_dir(&local, &trap);
    assert!(files::remove_copy(&w.data, id, &other).is_err());
    assert_eq!(snapshot(&trap), before_trap);
    for bad in ["", "..", "../../x", "ABCDEF012345", "0123456789abc"] {
        assert!(files::remove_copy(&w.data, bad, &other).is_err(), "{bad:?}");
    }
}

// R8
#[tokio::test]
async fn every_route_needs_the_session_token() {
    let w = world("token").await;
    let ops: Vec<&str> = crate::server::CONTRACT_OPERATIONS.iter().copied().filter(|op| op.contains("/api/local-projects")).collect();
    assert_eq!(ops.len(), 9);
    for op in ops {
        let (method, path) = op.split_once(' ').unwrap();
        let method = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let url = format!("{}{}", w.base, path.replace("{id}", "0123456789ab"));
        for token in [None, Some("wrong")] {
            let mut request = w.client.request(method.clone(), &url).header("content-type", "application/json").body("{}");
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
            assert_eq!(request.send().await.unwrap().status().as_u16(), 401, "{op}");
        }
    }
}

fn sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push((path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"), fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out
}

// R9: no member, orchestrator, scheduled task or MCP tool can answer for the user.
#[test]
fn only_the_answer_route_says_yes_and_nothing_else_reaches_it() {
    let files = sources();
    let text = |rel: &str| files.iter().find(|(r, _)| r == rel).unwrap_or_else(|| panic!("{rel}")).1.as_str();
    let routes = text("local/routes.rs");
    let count = |text: &str, what: &str| text.matches(what).count();
    // Built once, inside `answer`; `answer` is mounted once and called by nobody.
    assert_eq!(count(routes, "from_user_answer"), 1);
    let start = routes.find("async fn answer(").unwrap();
    let body = &routes[start..start + routes[start..].find("\n}\n").unwrap()];
    assert!(body.contains("UserApproval::from_user_answer(ask.report(), &hash)"));
    assert!(body.contains("jobs::take_ask(&id, ask_id)"));
    assert_eq!((count(routes, "post(answer)"), count(routes, "answer(")), (1, 2), "the definition and the builder's name only");
    assert_eq!((count(routes, "jobs::take_ask("), count(routes, "Grant::new(")), (1, 1));
    // Nobody outside this module names the routes, the question or the grant.
    let outside = |rel: &str| !rel.starts_with("local/");
    for word in ["take_ask", "UserApproval", "local::jobs::Grant", "jobs::Grant", "/api/local-projects", "local::routes"] {
        let users: Vec<&str> = files.iter().filter(|(r, t)| outside(r) && t.contains(word)).map(|(r, _)| r.as_str()).collect();
        let allowed: &[&str] = match word {
            "/api/local-projects" => &["server.rs"],
            "local::routes" => &["routes.rs"],
            _ => &[],
        };
        assert_eq!(users, allowed, "{word}");
    }
    assert!(files.iter().filter(|(r, _)| r.starts_with("mcp/")).all(|(_, t)| !t.contains("local::")), "no MCP tool uses this module");
    // The session token is handed to the desktop shell in `main.rs` and to nobody else, so a
    // member's process has nothing to call the route with.
    let mut holders: Vec<&str> =
        files.iter().filter(|(r, t)| t.contains("access.token()") && !r.ends_with("_tests.rs")).map(|(r, _)| r.as_str()).collect();
    holders.sort_unstable();
    assert_eq!(holders, ["access.rs", "main.rs"]);
}

// R10
#[test]
fn no_mcp_tool_is_about_local_projects() {
    // `mcp::schema` holds that the tools served are exactly these.
    let listed: Value = serde_json::from_str(include_str!("../../../../docs/kernel-contract/mcp-tools.json")).unwrap();
    let names: Vec<&str> = listed["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names.len(), 11, "a new tool must be looked at here: {names:?}");
    let text = listed.to_string().to_lowercase();
    for word in ["local-project", "local_project", "localproject", "import_folder", "askid", "ask_id", "consent"] {
        assert!(!text.contains(word), "{word}");
    }
}

// R11
#[test]
fn only_files_rs_and_the_mirror_write() {
    let files = sources();
    const WRITES: [&str; 14] = [
        "fs::write",
        "fs::rename",
        "fs::remove",
        "remove_dir",
        "remove_file",
        "create_dir",
        "File::create",
        "File::options",
        "OpenOptions",
        "set_permissions",
        "set_modified",
        "fs::copy",
        "hard_link(",
        "Command",
    ];
    for rel in ["local/routes.rs", "local/jobs.rs", "local/view.rs", "local/rules.rs", "local/volume.rs", "local/registry.rs"] {
        let text = &files.iter().find(|(r, _)| r == rel).unwrap().1;
        for word in WRITES {
            assert!(!text.contains(word), "{rel} contains {word}");
        }
    }
    let text = &files.iter().find(|(r, _)| r == "local/files.rs").unwrap().1;
    for (word, times) in [("fs::write", 1), ("fs::rename", 1), ("fs::remove_dir_all(&base)", 1), ("remove_", 3), ("create", 0)] {
        assert_eq!(text.matches(word).count(), times, "{word}");
    }
}

// R12
#[tokio::test]
async fn one_operation_at_a_time_and_an_interrupted_import_can_be_repeated() {
    let mut w = world("busy").await;
    let user = util::test_dir("local-routes-busy");
    put(&user, "a.txt", b"a");
    // As a kernel that was killed during the first import leaves it: registered, nothing running.
    let (data, root) = (w.data.to_path_buf(), user.to_path_buf());
    let row = w
        .state
        .db
        .call(move |conn| registry::register(conn, &data, &root, Consent { at: 1, text_hash: HASH }).map_err(refused))
        .await
        .unwrap();
    let (_, detail) = w.send("GET", &format!("/api/local-projects/{}", row.id), Value::Null).await;
    let project = detail["project"].clone();
    assert_eq!((project["status"].as_str(), project["problem"]["code"].as_str()), (Some("FAILED"), Some("LOCAL_PROJECT_INTERRUPTED")));
    assert_eq!(detail["report"], Value::Null);

    let turn = jobs::begin(&row.id, "SCANNING").unwrap();
    for (method, tail, body) in [("POST", "/refresh", Value::Null), ("PATCH", "", json!({ "ignore": [] })), ("DELETE", "", Value::Null)] {
        assert_eq!(code(&w.send(method, &url(&project, tail), body).await), (409, "LOCAL_PROJECT_BUSY"), "{method} {tail}");
    }
    assert_eq!(w.send("GET", &url(&project, ""), Value::Null).await.1["project"]["status"], "SCANNING");
    // Cancelled before the first file: nothing is written, and the project says so.
    assert_eq!(w.send("POST", &url(&project, "/cancel"), Value::Null).await.0, 200);
    jobs::run(&w.state, row.clone(), turn, None, &Native).await;
    let stopped = w.until(&row.id, |p| p["progress"].is_null()).await.pop().unwrap();
    assert_eq!((stopped["status"].as_str(), stopped["problem"]["code"].as_str()), (Some("FAILED"), Some("LOCAL_PROJECT_CANCELLED")));
    assert!(!w.project_dir(&project).exists());

    assert_eq!(w.send("POST", &url(&project, "/refresh"), Value::Null).await.0, 202);
    assert_eq!(w.settled(&row.id).await["status"], "READY");
    // The folder goes away: the copy stays, the problem is told.
    fs::rename(user.join("a.txt"), user.parent().unwrap().join(format!("{}-a.txt", row.id))).unwrap();
    fs::remove_dir(&*user).unwrap();
    assert_eq!(w.send("POST", &url(&project, "/refresh"), Value::Null).await.0, 202);
    let gone = w.settled(&row.id).await;
    assert_eq!((gone["status"].as_str(), gone["problem"]["code"].as_str()), (Some("READY"), Some("LOCAL_FOLDER_MISSING")));
    assert!(w.project_dir(&project).join("mirror/a.txt").exists());
    // Another folder put in its place through a link is not the folder the user agreed to.
    let other = util::test_dir("local-routes-busy-other");
    put(&other, "foreign.txt", b"x");
    link_dir(&user, &other);
    assert_eq!(w.send("POST", &url(&project, "/refresh"), Value::Null).await.0, 202);
    assert_eq!(w.settled(&row.id).await["problem"]["code"], "LOCAL_FOLDER_MISSING");
    assert!(!w.project_dir(&project).join("mirror/foreign.txt").exists());
    fs::remove_dir(&*user).or_else(|_| fs::remove_file(&*user)).unwrap();
    let _ = fs::remove_file(user.parent().unwrap().join(format!("{}-a.txt", row.id)));
}

/// `cloud.txt` is a cloud placeholder, `late.txt` becomes one after the scan, `locked.txt` cannot be opened.
struct Odd {
    late: std::cell::Cell<u32>,
}

impl Probe for Odd {
    fn attributes(&self, path: &Path, _meta: &fs::Metadata) -> u32 {
        match path.file_name().unwrap().to_str().unwrap() {
            "cloud.txt" => CLOUD_ATTRIBUTES,
            "late.txt" => {
                self.late.set(self.late.get() + 1);
                if self.late.get() > 1 { CLOUD_ATTRIBUTES } else { 0 }
            }
            _ => 0,
        }
    }

    fn open(&self, path: &Path) -> io::Result<()> {
        if path.ends_with("locked.txt") { Err(io::ErrorKind::PermissionDenied.into()) } else { Ok(()) }
    }
}

impl Source for Odd {}

// R13
#[tokio::test]
async fn cloud_and_unreadable_files_have_lists_of_their_own() {
    let mut w = world("odd").await;
    let user = util::test_dir("local-routes-odd");
    for name in ["a.txt", "cloud.txt", "late.txt", "locked.txt"] {
        put(&user, name, name.as_bytes());
    }
    let (data, root) = (w.data.to_path_buf(), user.to_path_buf());
    let row = w
        .state
        .db
        .call(move |conn| registry::register(conn, &data, &root, Consent { at: 1, text_hash: HASH }).map_err(refused))
        .await
        .unwrap();
    let turn = jobs::begin(&row.id, "SCANNING").unwrap();
    jobs::run(&w.state, row.clone(), turn, None, &Odd { late: std::cell::Cell::new(0) }).await;
    let project = w.settled(&row.id).await;
    assert_eq!(project["status"], "READY");
    let (_, detail) = w.send("GET", &url(&project, ""), Value::Null).await;
    let left = &detail["report"]["leftOut"];
    assert_eq!((paths(&left["cloudOnly"]), left["cloudOnly"]["include"].as_str()), (vec!["cloud.txt", "late.txt"], Some("no")));
    assert_eq!(left["unreadable"]["items"], json!([{ "path": "locked.txt", "reason": "没有读取权限" }]));
}

// R14
#[test]
fn small_rules() {
    use crate::local::rules::include_rule;
    assert_eq!(git_version("git version 2.47.0.windows.1\n"), Some(("2.47.0.windows.1".into(), true)));
    assert_eq!(git_version("git version 2.31"), Some(("2.31".into(), true)));
    assert_eq!(git_version("git version 2.30.9 (Apple Git-1)"), Some(("2.30.9".into(), false)));
    assert_eq!(git_version("git version 3.0.0"), Some(("3.0.0".into(), true)));
    assert_eq!((git_version(""), git_version("xcode-select: note")), (None, None));

    assert_eq!(include_rule("a b/[x]*.txt"), r"!/a\ b/\[x\]\*.txt");

    let stored = json!({ "singleFileBytes": 7, "include": ["a"], "other": 1 });
    assert_eq!(Rules::default().limits(&stored), json!({ "other": 1 }), "defaults are not stored");
    let own = Rules { disabled: vec!["dist/".into()], single_file_bytes: 8, ..Rules::default() };
    assert_eq!(own.limits(&json!({})), json!({ "disabledRules": ["dist/"], "singleFileBytes": 8 }));

    let v1 = Thresholds::V1;
    assert_eq!(jobs::lowered(v1, Some("3,6")), Thresholds { direct_files: 3, confirm_files: 6, ..v1 });
    assert_eq!(jobs::lowered(v1, Some("99999999,99999999")), v1, "never raised");
    for text in [None, Some(""), Some("5"), Some("a,b"), Some("-1,2")] {
        assert_eq!(jobs::lowered(v1, text), v1, "{text:?}");
    }

    let gib = 1u64 << 30;
    assert_eq!(volume::needed_bytes(gib), 5 * gib);
    assert_eq!((volume::enough(Some(5 * gib), Some(gib)), volume::enough(Some(5 * gib - 1), Some(gib))), (Some(true), Some(false)));
    assert_eq!((volume::enough(None, Some(1)), volume::enough(Some(1), None)), (None, None));
}

#[path = "refresh_tests.rs"]
mod refresh;
