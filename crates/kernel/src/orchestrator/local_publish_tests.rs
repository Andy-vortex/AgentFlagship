//! What a passed run on a local folder does to the user's folder: written by the user's click only,
//! never over their own edits, taken back, and ended one way or the other after a crash (design 4.5).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::git_run::RunIntegration;
use super::local_run_tests::{Fixture, files, git};
use super::routing::POLICY_KEY;
use super::{recovery, recovery_ops, runs};
use crate::error::ApiError;
use crate::local::publish::FAULTS;
use crate::local::settle;
use crate::local::work;
use crate::local::writeback::{CrashPoint, TestHooks};

pub(crate) const RUN: &str = "run_plan_a";

pub(crate) fn read(path: PathBuf) -> String {
    String::from_utf8(std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap()
}

/// The files of the user's folder, by name and content.
pub(crate) fn contents(root: &Path) -> Vec<(String, Vec<u8>)> {
    files(root).into_iter().map(|(p, b, _)| (p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), b)).collect()
}

impl Fixture {
    /// A run whose member did `edit` in the candidate and whose review passed: it waits for the user.
    pub(crate) async fn delivered(&self, edit: impl Fn(&Path)) -> Value {
        self.delivered_as("plan_a", edit).await
    }

    pub(crate) async fn delivered_as(&self, plan: &str, edit: impl Fn(&Path)) -> Value {
        let id = format!("run_{plan}");
        let policy = json!({"approvedVerificationChecksByWorkspace": {self.user.to_string_lossy(): ["test"]}}).to_string();
        self.state
            .db
            .call(move |conn| {
                Ok(conn.execute(
                    "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, 1)",
                    [POLICY_KEY, &policy],
                )?)
            })
            .await
            .unwrap();
        self.card(plan, json!({})).await;
        self.approve(plan).await.unwrap();
        let run = self.run(&id).await.unwrap();
        let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
        edit(&candidate);
        git(&candidate, &["add", "-A"]).await;
        git(&candidate, &["commit", "-q", "-m", "成员"]).await;
        let sha = git(&candidate, &["rev-parse", "HEAD"]).await;
        let thread = run["taskThreads"]["t1"].as_str().unwrap().to_string();
        let tid = thread.clone();
        self.state
            .db
            .call(move |conn| runs::update_thread(conn, &tid, &json!({"status": "DONE", "receipt": {"status": "PASSED"}})))
            .await
            .unwrap();
        let from = run["originalSha"].clone();
        self.leave(
            plan,
            json!({"phase": "REVIEWED", "settled": true, "candidateSha": sha, "publishIntent": sha, "qualityRequired": false,
                "review": {"sha": sha, "passed": true, "checks": ["test"], "reasons": ["符合要求"]},
                "attempts": [{"taskId": "t1", "threadId": thread, "agentId": "codex", "input": from, "before": from, "after": sha,
                    "exitCode": 0, "exitedAt": 1, "receipt": "PASSED", "dependencies": {}, "path": candidate, "branch": ""}]}),
        )
        .await;
        self.run(&id).await.unwrap()
    }

    pub(crate) async fn preview(&self) -> Value {
        self.preview_of(RUN).await
    }

    pub(crate) async fn preview_of(&self, run: &str) -> Value {
        let run = self.run(run).await.unwrap();
        recovery::inspect(&self.state, &run, &[], false).await.map_err(|e| e.message).unwrap().preview
    }

    /// The user's click in the recovery list.
    pub(crate) async fn click(&self, action: &str) -> Result<Value, ApiError> {
        self.click_on(RUN, action).await
    }

    pub(crate) async fn click_on(&self, run: &str, action: &str) -> Result<Value, ApiError> {
        let shown = self.preview_of(run).await;
        let mut request = json!({"action": action, "revision": shown["revision"], "expectedSha": shown["expectedSha"],
            "idempotencyKey": format!("k{}", shown["revision"])});
        // As the UI does.
        if matches!(action, "publish" | "overwrite" | "resume") {
            request["shown"] = shown["shown"].clone();
        }
        recovery_ops::confirm(&self.state, &self.session, run, &request).await
    }

    pub(crate) async fn seen_of(&self, path: &str) -> String {
        let res = crate::local::conflict_view::conflict_content(&self.state, &self.session, RUN, path).await.unwrap();
        res["seen"].as_str().unwrap().to_string()
    }

    pub(crate) async fn click_overwrite(&self, decisions: Value) -> Result<Value, ApiError> {
        let shown = self.preview_of(RUN).await;
        let request = json!({
            "action": "overwrite",
            "revision": shown["revision"],
            "expectedSha": shown["expectedSha"],
            "idempotencyKey": format!("k{}-ow-{}", shown["revision"], crate::util::hex(&crate::util::random_bytes::<4>())),
            "shown": shown["shown"],
            "decisions": decisions,
        });
        recovery_ops::confirm(&self.state, &self.session, RUN, &request).await
    }

    pub(crate) async fn undo(&self) -> Result<Value, String> {
        let run = self.run(RUN).await.unwrap();
        let input = json!({"revision": run["revision"], "writeBackId": run["writeBack"]["id"]});
        recovery_ops::undo_write_back(&self.state, &self.session, RUN, &input).await
    }

    pub(crate) fn faults(&self, hooks: TestHooks) {
        // The folder as the registry spells it.
        let root = self.user.to_path_buf();
        let mut all = FAULTS.lock().unwrap();
        all.insert(crate::local::registry::normalize(&root), hooks.clone());
        all.insert(root, hooks);
    }

    /// What a kernel does when it starts again, up to the point where anyone can click.
    pub(crate) async fn restart(&self) {
        self.faults(TestHooks::default());
        settle::recover_all(&self.state.data_dir, &self.state.db).await.unwrap();
        self.state.db.call(runs::recover).await.unwrap();
        recovery_ops::reconcile(&self.state).await;
    }

    pub(crate) async fn finished(self) {
        if let Some(run) = self.run(RUN).await
            && let Some(path) = run["candidatePath"].as_str().filter(|p| Path::new(p).exists())
        {
            let dir = Path::new(path).parent().unwrap().to_path_buf();
            std::fs::remove_dir_all(dir).unwrap();
        }
        self.end().await;
    }
}

pub(crate) fn three(candidate: &Path) {
    std::fs::write(candidate.join("说明.txt"), "成员写的\r\n").unwrap();
    std::fs::create_dir_all(candidate.join("新/里")).unwrap();
    std::fs::write(candidate.join("新/里/页.txt"), "新页\n").unwrap();
    std::fs::remove_file(candidate.join("别的.txt")).unwrap();
}

/// The candidate of a run after its member did `three` in it, and the commit of that.
pub(crate) async fn worked(opened: &RunIntegration) -> (RunIntegration, String) {
    three(&opened.execution_path);
    git(&opened.execution_path, &["add", "-A"]).await;
    git(&opened.execution_path, &["commit", "-q", "-m", "成员"]).await;
    let sha = git(&opened.execution_path, &["rev-parse", "HEAD"]).await;
    let base = super::git_run::Base {
        workspace: opened.workspace.to_string_lossy().into_owned(),
        repository: opened.repository.clone(),
        original_branch: opened.original_branch.clone(),
        original_sha: opened.original_head.clone(),
    };
    (RunIntegration::reconnect(&base, &opened.execution_path, &opened.candidate_branch, &sha).await.unwrap(), sha)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_click_writes_the_result_and_an_undo_takes_it_back() {
    let f = Fixture::new("l6-write").await;
    let before = contents(&f.user);
    let run = f.delivered(three).await;
    assert_eq!(contents(&f.user), before, "written before the click");
    assert!(f.preview().await["actions"].as_array().unwrap().contains(&json!("publish")));
    f.click("publish").await.unwrap();
    assert_eq!(
        contents(&f.user),
        [("新/里/页.txt".to_string(), "新页\n".as_bytes().to_vec()), ("说明.txt".to_string(), "成员写的\r\n".as_bytes().to_vec())]
    );
    assert_eq!(json!(f.head().await), run["candidateSha"], "the copy did not follow");
    let run = f.run(RUN).await.unwrap();
    assert_eq!((&run["phase"], &run["writeBack"]["state"]), (&json!("PUBLISHED"), &json!("written")));
    let told = run["writeBack"]["message"].as_str().unwrap();
    assert!(told.starts_with("已写回你的文件夹：改了 1 个文件、新建 1 个、删除 1 个。"), "{told}");
    let receipt = super::delivery::live(&run).await;
    assert_eq!((&receipt["writeBack"]["undoAvailable"], &receipt["canCheck"]), (&json!(true), &json!(false)), "{receipt}");

    f.undo().await.unwrap();
    assert_eq!(contents(&f.user), before);
    assert!(!f.user.join("新").exists(), "an empty folder was left");
    // The copy went on, to what the folder has now: nothing is left to sync.
    assert_ne!(json!(f.head().await), run["candidateSha"]);
    let project = work::find(&f.state, &f.user.to_string_lossy()).await.unwrap().unwrap();
    let drifted = crate::local::jobs::drifted(&f.state.data_dir, &project, &Default::default()).await.unwrap();
    assert!(drifted.is_empty(), "{drifted:?}");
    let run = f.run(RUN).await.unwrap();
    assert_eq!(super::delivery::live(&run).await["writeBack"]["undoAvailable"], false);
    assert_eq!(f.undo().await.unwrap()["duplicate"], true);
    f.finished().await;
}

// Forward-moving actions (publish, overwrite) are blocked when git is too old, missing or silent; cleanup (undo, end) is not.
#[tokio::test(flavor = "multi_thread")]
async fn git_version_blocks_write_back_and_overwrite_but_allows_undo_and_end() {
    let f = Fixture::new("l6-git").await;
    let run = f.delivered(three).await;
    let before = files(&f.user);
    let before_contents = contents(&f.user);
    for (git, said) in [
        (Some("git version 2.35.9"), "这台电脑上的 Git 是 2.35.9，版本太旧，至少要 2.36。"),
        (None, "这台电脑上没有找到 Git"),
        (Some("no tools"), "没有问到这台电脑上 Git 的版本（它回答的是：no tools）"),
    ] {
        let _other = crate::git_version::pretend::git(&f.state.data_dir, git);
        for action in ["publish", "overwrite"] {
            let mut req =
                json!({ "action": action, "revision": run["revision"], "expectedSha": run["candidateSha"], "idempotencyKey": action });
            if action == "overwrite" {
                req["decisions"] = json!([{ "path": "说明.txt", "choice": "keepMine" }]);
            }
            let refused = recovery_ops::confirm(&f.state, &f.session, RUN, &req).await.unwrap_err();
            assert_eq!((refused.status.as_u16(), refused.code), (409, Some("RECOVERY_CONFLICT")), "{action}: {refused:?}");
            assert!(refused.message.starts_with(said), "{action}: {}", refused.message);
        }
        assert!(files(&f.user) == before && f.run(RUN).await.unwrap() == run, "{said}: something changed");
    }

    // Write back with real git, then undo while git version is unknown: cleanup must not be blocked.
    f.click("publish").await.unwrap();
    assert_ne!(contents(&f.user), before_contents);
    {
        let _unknown = crate::git_version::pretend::git(&f.state.data_dir, Some("no tools"));
        f.undo().await.unwrap();
    }
    assert_eq!(contents(&f.user), before_contents);
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_the_user_changed_too_stops_the_whole_write_back() {
    let f = Fixture::new("l6-conflict").await;
    let run = f.delivered(three).await;
    std::fs::write(f.user.join("说明.txt"), "用户写的\r\n").unwrap();
    let before = files(&f.user);
    let refused = f.click("publish").await.unwrap_err();
    assert_eq!(refused.code, Some("WRITEBACK_CONFLICT"), "{}", refused.message);
    assert!(refused.message.contains("说明.txt：你也改了它"), "{}", refused.message);
    assert_eq!(files(&f.user), before, "something was written");
    assert_eq!(json!(f.head().await), run["originalSha"], "the copy moved");
    let shown = f.preview().await;
    assert_eq!(shown["phase"], "REVIEWED");
    assert!(shown["actions"].as_array().unwrap().contains(&json!("overwrite")), "{shown}");
    assert!(shown["writeBack"]["conflicts"][0].get("hash").is_none());

    let old_seen = f.seen_of("说明.txt").await;
    // Changed once more after it was shown: that version was never agreed to be replaced.
    std::fs::write(f.user.join("说明.txt"), "用户又写的\r\n").unwrap();
    assert_eq!(
        f.click_overwrite(json!([{"path": "说明.txt", "choice": "useMember", "seen": old_seen}])).await.unwrap_err().code,
        Some("OVERWRITE_SEEN_STALE")
    );
    assert_eq!(read(f.user.join("说明.txt")), "用户又写的\r\n");

    let fresh_seen = f.seen_of("说明.txt").await;
    f.click_overwrite(json!([{"path": "说明.txt", "choice": "useMember", "seen": fresh_seen}])).await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
    let run = f.run(RUN).await.unwrap();
    let kept = PathBuf::from(run["writeBack"]["replaced"].as_str().unwrap());
    assert!(files(&kept).iter().any(|(_, bytes, _)| bytes == "用户又写的\r\n".as_bytes()), "the user's version was not kept");
    f.undo().await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "用户又写的\r\n");
    assert_eq!(read(f.user.join("别的.txt")), "别的\n");
    assert_eq!(read(f.mirror.join("说明.txt")), "用户又写的\r\n");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_changed_elsewhere_stays_and_is_named() {
    let f = Fixture::new("l6-elsewhere").await;
    f.delivered(|c| std::fs::write(c.join("说明.txt"), "成员写的\r\n").unwrap()).await;
    std::fs::write(f.user.join("别的.txt"), "用户同期改的\n").unwrap();
    std::fs::write(f.user.join("用户新建.txt"), "新\n").unwrap();
    f.click("publish").await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
    assert_eq!(read(f.user.join("别的.txt")), "用户同期改的\n");
    let record = f.run(RUN).await.unwrap()["writeBack"].clone();
    assert_eq!(record["userChangedElsewhere"], json!(["别的.txt", "用户新建.txt"]), "{record}");
    let told = record["message"].as_str().unwrap();
    assert!(told.contains("检查和复核针对的是你改动之前的版本") && told.contains("别的.txt"), "{told}");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_the_user_removed_is_a_conflict() {
    let f = Fixture::new("l6-parent").await;
    std::fs::create_dir(f.user.join("章")).unwrap();
    std::fs::write(f.user.join("章/一.txt"), "一\n").unwrap();
    f.delivered(|c| std::fs::write(c.join("章/二.txt"), "二\n").unwrap()).await;
    std::fs::remove_dir_all(f.user.join("章")).unwrap();
    let refused = f.click("publish").await.unwrap_err();
    assert_eq!(refused.code, Some("WRITEBACK_CONFLICT"));
    assert!(refused.message.contains("“章”已经不在了"), "{}", refused.message);
    assert!(!f.user.join("章").exists());
    let seen = f.seen_of("章/二.txt").await;
    f.click_overwrite(json!([{"path": "章/二.txt", "choice": "useMember", "seen": seen}])).await.unwrap();
    assert_eq!(read(f.user.join("章/二.txt")), "二\n");
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_leaves_alone_what_the_user_changed_since() {
    let f = Fixture::new("l6-undo-part").await;
    f.delivered(three).await;
    f.click("publish").await.unwrap();
    std::fs::write(f.user.join("说明.txt"), "写回以后又改\r\n").unwrap();
    let told = f.undo().await.unwrap();
    assert_eq!(told["writeBack"]["undo"]["kept"], json!(["说明.txt"]), "{told}");
    assert_eq!(read(f.user.join("说明.txt")), "写回以后又改\r\n");
    assert_eq!(read(f.user.join("别的.txt")), "别的\n");
    assert!(!f.user.join("新").exists());
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_a_member_made_is_refused_in_words() {
    let f = Fixture::new("l6-link").await;
    let run = f.delivered(three).await;
    // Made in git: this machine may not allow links.
    let candidate = PathBuf::from(run["candidatePath"].as_str().unwrap());
    std::fs::write(f.data.join("to"), "说明.txt").unwrap();
    let to = f.data.join("to").to_string_lossy().into_owned();
    let blob = git(&candidate, &["hash-object", "-w", &to]).await;
    git(&candidate, &["update-index", "--add", "--cacheinfo", &format!("120000,{blob},链接")]).await;
    git(&candidate, &["commit", "-q", "-m", "链接"]).await;
    git(&candidate, &["reset", "-q", "--hard"]).await;
    let sha = git(&candidate, &["rev-parse", "HEAD"]).await;
    let mut changed = run.clone();
    for path in ["candidateSha", "publishIntent"] {
        changed[path] = json!(sha);
    }
    changed["review"]["sha"] = json!(sha);
    changed["attempts"][0]["after"] = json!(sha);
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &changed)).await.unwrap();
    let before = files(&f.user);
    let refused = f.click("publish").await.unwrap_err();
    assert!(refused.message.contains("链接：成员新建的是链接"), "{}", refused.message);
    assert_eq!(files(&f.user), before);
    f.finished().await;
}

// Cut off with the journal on disk, or after every single file: nobody touched the folder, so the next
// start finishes it, and the copy and the run follow.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_back_that_was_cut_off_is_finished_by_the_next_start() {
    let points =
        [CrashPoint::AfterJournal, CrashPoint::AfterOp(0), CrashPoint::AfterOp(1), CrashPoint::AfterOp(2), CrashPoint::BeforeFinish];
    for (n, point) in points.into_iter().enumerate() {
        let f = Fixture::new(&format!("l6-crash-{n}")).await;
        let run = f.delivered(three).await;
        let refused = f.cut_off(TestHooks { crash: Some(point), ..Default::default() }).await;
        assert!(!refused.message.contains("保持原样"), "{n}: {}", refused.message);
        let mut stored = f.run(RUN).await.unwrap();
        // As a killed kernel leaves it: the claim is there, the answer was never stored.
        stored["phase"] = json!("PUBLISHING");
        stored["settled"] = json!(false);
        stored["writeBack"]["state"] = json!("writing");
        f.state.db.call(move |conn| runs::save_run(conn, RUN, &stored)).await.unwrap();
        f.restart().await;
        assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n", "{n}");
        assert_eq!(read(f.user.join("新/里/页.txt")), "新页\n", "{n}");
        assert!(!f.user.join("别的.txt").exists(), "{n}");
        assert_eq!(json!(f.head().await), run["candidateSha"], "{n}: the copy did not follow");
        let now = f.run(RUN).await.unwrap();
        assert_eq!((&now["phase"], &now["settled"]), (&json!("PUBLISHED"), &json!(true)), "{n}: {now}");
        assert!(now["summary"].as_str().unwrap().contains("上次写回被中断"), "{n}: {now}");
        assert!(now["writeBack"]["message"].as_str().unwrap().contains("上次写回被中断"), "{n}: {now}");
        f.undo().await.unwrap();
        assert_eq!(read(f.user.join("别的.txt")), "别的\n", "{n}");
        f.finished().await;
    }
}

// The user came first: what was written goes back, their file stays, and nothing is said to be written.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_write_back_gives_way_to_the_user() {
    let f = Fixture::new("l6-crash-user").await;
    let run = f.delivered(three).await;
    f.cut_off(TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() }).await;
    let mut stored = f.run(RUN).await.unwrap();
    stored["phase"] = json!("PUBLISHING");
    stored["settled"] = json!(false);
    f.state.db.call(move |conn| runs::save_run(conn, RUN, &stored)).await.unwrap();
    std::fs::write(f.user.join("说明.txt"), "停电以后用户写的\r\n").unwrap();
    f.restart().await;
    assert_eq!(read(f.user.join("说明.txt")), "停电以后用户写的\r\n");
    assert_eq!(read(f.user.join("别的.txt")), "别的\n");
    assert!(!f.user.join("新").exists());
    assert_eq!(json!(f.head().await), run["originalSha"]);
    let shown = f.preview().await;
    assert_eq!(shown["phase"], "REVIEWED", "{shown}");
    assert!(shown["reason"].as_str().unwrap().contains("内容都恢复成写回之前的了"), "{shown}");
    assert!(shown["actions"].as_array().unwrap().contains(&json!("publish")));
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_undo_that_was_cut_off_is_finished_by_the_next_start() {
    let f = Fixture::new("l6-crash-undo").await;
    let before = contents(&f.user);
    let run = f.delivered(three).await;
    f.click("publish").await.unwrap();
    f.faults(TestHooks { crash: Some(CrashPoint::AfterOp(0)), ..Default::default() });
    let told = f.undo().await.unwrap_err();
    assert!(!told.contains("保持原样"), "{told}");
    f.restart().await;
    assert_eq!(contents(&f.user), before);
    assert_ne!(json!(f.head().await), run["candidateSha"], "the copy was not told");
    assert_eq!(read(f.mirror.join("说明.txt")), "第一版\r\n");
    let undo = f.run(RUN).await.unwrap()["writeBack"]["undo"].clone();
    assert_eq!((&undo["state"], undo.get("copyBehind")), (&json!("undone"), None), "{undo}");
    f.finished().await;
}

// Written, but the copy could not follow: the next click only moves the copy, whatever the user did to
// the files since.
#[tokio::test(flavor = "multi_thread")]
async fn a_result_that_is_written_is_never_written_twice() {
    let f = Fixture::new("l6-behind").await;
    let run = f.delivered(three).await;
    let stray = f.written_but_behind().await;
    assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
    std::fs::remove_file(&stray).unwrap();
    std::fs::write(f.user.join("说明.txt"), "第一版\r\n").unwrap();
    f.click("publish").await.unwrap();
    assert_eq!(read(f.user.join("说明.txt")), "第一版\r\n", "written a second time");
    assert_eq!(json!(f.head().await), run["candidateSha"]);
    f.finished().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_open_elsewhere_is_named_and_nothing_is_written() {
    let f = Fixture::new("l6-busy").await;
    f.delivered(three).await;
    let before = files(&f.user);
    f.faults(TestHooks {
        fail_attempt: Some(std::sync::Arc::new(|k, _| {
            (k == 1).then(|| std::io::Error::from_raw_os_error(if cfg!(windows) { 32 } else { 26 }))
        })),
        ..Default::default()
    });
    let refused = f.click("publish").await.unwrap_err();
    assert_eq!(refused.code, Some("WRITEBACK_FILE_BUSY"), "{}", refused.message);
    assert!(refused.message.contains("正被其他程序打开"), "{}", refused.message);
    assert_eq!(files(&f.user).len(), before.len());
    assert_eq!(
        contents(&f.user),
        before.into_iter().map(|(p, b, _)| (p.strip_prefix(&*f.user).unwrap().to_string_lossy().replace('\\', "/"), b)).collect::<Vec<_>>()
    );
    f.faults(TestHooks::default());
    f.click("publish").await.unwrap();
    f.finished().await;
}

// The end of a run by itself: a plan the user approved is written, one that started without asking
// waits for a click, and so does one whose member was named directly.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_plan_the_user_approved_is_written_without_a_further_click() {
    for approved in [true, false] {
        let f = Fixture::new(&format!("l6-consent-{approved}")).await;
        if approved {
            f.card("plan_a", json!({})).await;
            f.approve("plan_a").await.unwrap();
        } else {
            let sid = f.session.clone();
            f.state
                .db
                .call(move |conn| Ok(conn.execute("UPDATE sessions SET require_plan_approval = 0 WHERE id = ?1", [sid])?))
                .await
                .unwrap();
            super::plans::propose(&f.state, super::local_run_tests::proposal(&f)).await.unwrap();
        }
        let (live, _) = f.state.orchestrator.registry().all().remove(0);
        let mut run = live.lock().await;
        let opened = run.integration.clone().unwrap();
        let (candidate, sha) = worked(&opened).await;
        run.candidate_sha = sha.clone();
        let before = contents(&f.user);
        let (phase, told) = super::batch_review::write_back(&f.state, &mut run, &candidate, &Default::default()).await;
        if approved {
            assert_eq!(phase, "PUBLISHED", "{told}");
            assert_eq!(read(f.user.join("说明.txt")), "成员写的\r\n");
            assert_eq!(run.evidence["writeBack"]["state"], "written");
        } else {
            assert_eq!(phase, "REVIEWED", "{told}");
            assert!(told.contains("写回要你点头"), "{told}");
            assert_eq!(contents(&f.user), before, "written without the user");
            assert_ne!(f.head().await, sha);
        }
        candidate.close(false).await.unwrap();
        let id = run.run_id.clone();
        drop(run);
        f.state.orchestrator.registry().remove(&id);
        f.end().await;
    }
}
