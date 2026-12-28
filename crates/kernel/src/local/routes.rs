//! `/api/local-projects`: folders that are not Git repositories, opened as projects through an
//! internal copy. The user's folder is only read here. `answer` is the only place in the kernel
//! that turns the user's click into a `UserApproval`; no member, orchestrator, scheduled task or
//! MCP tool reaches it: they get neither the session token nor a function that calls it
//! (`routes_tests.rs` reads the sources to hold that).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::{Map, Value, json};

use super::jobs::{self, Grant, NoTurn, Turn};
use super::registry::{self, Consent, LocalProject, RegistryError, Status};
use super::rules::Rules;
use super::scan::UserApproval;
use super::view::Problem;
use super::{ProjectKind, files, settle, view, volume, work};
use crate::error::{ApiError, ApiResult};
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, parse_json, read_body, to_the_end};
use crate::worktree::{Answers, Ended, NoAnswer};
use crate::{logging, util};

const GIT_CHECK_LIMIT: Duration = Duration::from_secs(8);
/// `--path-format=absolute` needs 2.31 (design 1.3).
const MIN_GIT: (u32, u32) = (2, 31);

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/local-projects", get(list).post(create))
        .route("/api/local-projects/inspect", post(inspect))
        .route("/api/local-projects/{id}", get(read).patch(change).delete(remove))
        .route("/api/local-projects/{id}/refresh", post(refresh))
        .route("/api/local-projects/{id}/cancel", post(cancel))
        .route("/api/local-projects/{id}/answer", post(answer))
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::bad_request(message, "INVALID_LOCAL_PROJECT")
}

fn not_found() -> ApiError {
    ApiError::not_found("没有这个本地文件夹项目", Some("LOCAL_PROJECT_NOT_FOUND"))
}

async fn object(headers: &HeaderMap, body: Body) -> ApiResult<Map<String, Value>> {
    let bytes = read_body(headers, body, JSON_BODY_LIMIT).await?;
    parse_json(&bytes, "本地文件夹参数无效", "INVALID_LOCAL_PROJECT")
}

fn unmerged(goals: &[String]) -> ApiError {
    ApiError::conflict(
        format!(
            "这个项目还有 {} 轮任务的成果没有写回你的文件夹（{}）。现在删除，这些成果会和程序里保存的那一份一起删掉，找不回来；你自己的文件不受影响。确定不要了，请再确认一次",
            goals.len(),
            goals.join("、")
        ),
        Some("LOCAL_PROJECT_UNMERGED"),
    )
}

/// The hash of the text the user saw: 64 lower-case hexadecimal characters.
fn text_hash(value: &Value) -> ApiResult<String> {
    value
        .as_str()
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .map(str::to_string)
        .ok_or_else(|| invalid("缺少同意记录"))
}

async fn load(state: &Shared, id: &str) -> ApiResult<LocalProject> {
    let id = id.to_string();
    state.db.call(move |conn| Ok(registry::get(conn, &id)?)).await?.ok_or_else(not_found)
}

/// The project and the turn to work on it; read again once the turn is held, so a project removed
/// meanwhile is not worked on. Refused while a run of the project works or one is being started.
async fn take(state: &Shared, id: &str, status: &'static str) -> ApiResult<(LocalProject, Turn)> {
    load(state, id).await?;
    let turn = jobs::turn(id, status)?;
    match load(state, id).await {
        Ok(row) => {
            let (turn, _) = turn.claim(state, &row, None).await?;
            Ok((row, turn))
        }
        Err(error) => {
            drop(turn);
            jobs::forget(id);
            Err(error)
        }
    }
}

fn body_of(row: &LocalProject) -> Value {
    json!({ "project": view::project(row, &jobs::live(&row.id)) })
}

/// `2.47.0.windows.1` → the version text and whether it is new enough.
fn git_version(output: &str) -> Option<(String, bool)> {
    let version = output.split_whitespace().next()?.to_string();
    let mut parts = version.split('.').map_while(|p| p.parse::<u32>().ok());
    let enough = (parts.next()?, parts.next().unwrap_or(0)) >= MIN_GIT;
    Some((version, enough))
}

/// What is known about the Git of this computer (`gitState`).
enum Installed {
    Ready(String),
    TooOld(String),
    Missing,
    /// It gave no answer: there may well be a good one.
    NoAnswer(NoAnswer),
}

async fn git(state: &Shared) -> Installed {
    let version = match Answers::within(GIT_CHECK_LIMIT).version(&state.data_dir).await {
        Ok(version) => version,
        // The system has no such program: that is not said by a Git.
        Err(silent) if silent.ended == Ended::Missing => return Installed::Missing,
        Err(silent) => return Installed::NoAnswer(silent),
    };
    installed(&version)
}

/// By what `git --version` printed.
fn installed(said: &str) -> Installed {
    match git_version(said) {
        Some((version, true)) => Installed::Ready(version),
        Some((version, false)) => Installed::TooOld(version),
        None => Installed::NoAnswer(NoAnswer { ended: Ended::Exited, words: said.into() }),
    }
}

/// `gitState`, `gitVersion` and `gitReason` of an inspection.
fn shown(git: Installed) -> (&'static str, Option<String>, Option<String>) {
    match git {
        Installed::Ready(version) => ("ready", Some(version), None),
        Installed::TooOld(version) => ("tooOld", Some(version), None),
        Installed::Missing => ("missing", None, None),
        Installed::NoAnswer(silent) => ("noAnswer", None, Some(why_silent(&silent))),
    }
}

/// `gitReason` of an inspection: why Git gave no answer, for the user.
fn why_silent(silent: &NoAnswer) -> String {
    match silent.ended {
        Ended::TimedOut => format!("Git 没有在 {} 秒内回应，可能是电脑正忙", GIT_CHECK_LIMIT.as_secs()),
        _ => silent.told(),
    }
}

/// Refuses, before anything is started, when Git is missing or too old, or cannot be asked.
async fn need_git(state: &Shared) -> ApiResult<()> {
    usable(git(state).await)
}

fn usable(found: Installed) -> ApiResult<()> {
    match found {
        Installed::Ready(_) => Ok(()),
        Installed::NoAnswer(silent) => {
            let message = format!("{silent}，这次没有开始，你的文件夹没有改动，请再试一次");
            Err(ApiError::conflict(message, Some("GIT_NOT_RESPONDING")))
        }
        Installed::TooOld(version) => {
            let message = format!("这台电脑上的 Git 是 {version}，太旧了，需要先更新到 2.31 或更新的版本才能导入或刷新本地文件夹");
            Err(ApiError::conflict(message, Some("GIT_MISSING")))
        }
        Installed::Missing => Err(ApiError::conflict("需要先安装 Git（2.31 或更新）才能导入或刷新本地文件夹", Some("GIT_MISSING"))),
    }
}

/// Why `path` cannot be a project at all; reads the disk, so it runs on a blocking thread (a dead
/// network drive must not hold the database thread).
async fn unsupported(state: &Shared, path: &Path) -> ApiResult<Option<String>> {
    let (path, data) = (path.to_path_buf(), state.data_dir.clone());
    tokio::task::spawn_blocking(move || {
        if !path.is_absolute() {
            return Some(RegistryError::NotAbsolute.to_string());
        }
        let root = registry::normalize(&path);
        if !std::fs::metadata(&root).is_ok_and(|m| m.is_dir()) {
            return Some(RegistryError::NotADirectory.to_string());
        }
        let data = registry::normalize(&data);
        (root.starts_with(&data) || data.starts_with(&root)).then(|| RegistryError::DataDir.to_string())
    })
    .await
    .map_err(|e| ApiError::internal(e.to_string()))
}

/// What the API and the cards call a folder of this kind.
pub fn kind_name(kind: &ProjectKind) -> &'static str {
    match kind {
        ProjectKind::Git { .. } => "git",
        ProjectKind::LocalFolder(_) | ProjectKind::Unregistered => work::LOCAL_FOLDER,
    }
}

/// `POST /api/local-projects/inspect` → `LocalFolderInspection`. Writes nothing.
async fn inspect(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let request = object(&headers, body).await?;
    let path = PathBuf::from(
        request.get("path").and_then(Value::as_str).filter(|p| !p.trim().is_empty()).ok_or_else(|| invalid("缺少文件夹路径"))?,
    );
    let reason = unsupported(&state, &path).await?;
    let mut project = None;
    let mut kind = "unsupported";
    if reason.is_none() {
        let asked = path.clone();
        let found = state.db.call(move |conn| Ok(super::classify(conn, &asked)?)).await?;
        kind = kind_name(&found);
        if let ProjectKind::LocalFolder(row) = &found {
            project = Some(view::project(row, &jobs::live(&row.id)));
        }
    }
    let (git_state, version, git_reason) = shown(git(&state).await);
    // A network drive that does not answer must not hold up the other requests.
    let data_dir = state.data_dir.clone();
    let volume =
        tokio::task::spawn_blocking(move || volume::look(&path, &data_dir)).await.map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(json_response(
        StatusCode::OK,
        json!({
            "kind": kind,
            "reason": reason,
            "gitAvailable": git_state == "ready",
            "gitState": git_state,
            "gitVersion": version,
            "gitReason": git_reason,
            "project": project,
            "dataDir": state.data_dir.to_string_lossy(),
            "volume": volume::json(&volume, None),
        }),
    ))
}

/// `GET /api/local-projects` → `{ projects }`, oldest first.
async fn list(State(state): State<Shared>) -> ApiResult<Response> {
    let rows = state.db.call(|conn| Ok(registry::list(conn)?)).await?;
    let projects: Vec<Value> = rows.iter().map(|row| view::project(row, &jobs::live(&row.id))).collect();
    Ok(json_response(StatusCode::OK, json!({ "projects": projects })))
}

fn refused(error: RegistryError) -> ApiError {
    let message = error.to_string();
    match error {
        RegistryError::AlreadyRegistered { .. } => ApiError::conflict(message, Some("LOCAL_PROJECT_EXISTS")),
        RegistryError::InsideGitWorkTree { .. } => ApiError::conflict(message, Some("LOCAL_FOLDER_IS_GIT")),
        RegistryError::Sql(e) => e.into(),
        _ => invalid(message),
    }
}

/// `POST /api/local-projects` → 202 `{ project }`: the user agreed to an internal copy of this
/// folder. Registers it and starts the import.
async fn create(State(state): State<Shared>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let request = object(&headers, body).await?;
    let path = PathBuf::from(
        request.get("path").and_then(Value::as_str).filter(|p| !p.trim().is_empty()).ok_or_else(|| invalid("缺少文件夹路径"))?,
    );
    let consent = request.get("consent").cloned().unwrap_or_default();
    if consent["accepted"] != json!(true) {
        return Err(invalid("需要你先同意程序保存一份这个文件夹"));
    }
    let hash = text_hash(&consent["textHash"])?;
    let mut rules = Rules::default();
    rules.change(&request).map_err(invalid)?;
    if let Some(reason) = unsupported(&state, &path).await? {
        return Err(invalid(reason));
    }
    need_git(&state).await?;
    // Registered and started in one piece: a row without its import would block the folder's next try.
    to_the_end(register(state, path, hash, rules)).await?
}

async fn register(state: Shared, path: PathBuf, hash: String, rules: Rules) -> ApiResult<Response> {
    let data_dir = state.data_dir.clone();
    let row = state
        .db
        .call(move |conn| {
            let tx = conn.transaction()?;
            let row = registry::register(&tx, &data_dir, &path, Consent { at: util::now_ms(), text_hash: &hash }).map_err(refused)?;
            registry::set_rules(&tx, &row.id, &rules.ignore, &rules.limits(&row.limits))?;
            let row = registry::get(&tx, &row.id)?.ok_or_else(|| ApiError::internal("registered project vanished"))?;
            tx.commit()?;
            Ok(row)
        })
        .await?;
    let (turn, _) = jobs::turn(&row.id, "SCANNING")?.claim(&state, &row, None).await?;
    let begun = jobs::start(&state, row, turn, None);
    Ok(json_response(StatusCode::ACCEPTED, json!({ "project": begun })))
}

/// `GET /api/local-projects/{id}` → `LocalProjectDetail`.
async fn read(State(state): State<Shared>, UrlPath(id): UrlPath<String>) -> ApiResult<Response> {
    let row = load(&state, &id).await?;
    let worker = state.clone();
    let root = row.root_path.clone();
    let (report, volume) =
        tokio::task::spawn_blocking(move || (jobs::report(&worker.data_dir, &id), volume::look(&root, &worker.data_dir)))
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
    let content = report.as_ref().and_then(|r| r["totalBytes"].as_u64());
    let mut answer = body_of(&row);
    answer["report"] = report.unwrap_or(Value::Null);
    answer["volume"] = volume::json(&volume, content);
    answer["defaultRules"] = view::default_rules();
    Ok(json_response(StatusCode::OK, answer))
}

/// `PATCH /api/local-projects/{id}` → `{ project }`. Stores the choices; the copy changes at the
/// next refresh.
async fn change(State(state): State<Shared>, UrlPath(id): UrlPath<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let request = object(&headers, body).await?;
    load(&state, &id).await?;
    if jobs::live(&id).running.is_some() {
        return Err(jobs::busy());
    }
    let target = id.clone();
    // Read, changed and stored in one go on the database thread: two changes at once both count.
    let row = state
        .db
        .call(move |conn| {
            let row = registry::get(conn, &target)?.ok_or_else(not_found)?;
            let mut rules = Rules::of(&row);
            rules.change(&request).map_err(invalid)?;
            registry::set_rules(conn, &target, &rules.ignore, &rules.limits(&row.limits))?;
            registry::get(conn, &target)?.ok_or_else(not_found)
        })
        .await?;
    jobs::rules_changed(&id);
    jobs::announce(&state, &row);
    Ok(json_response(StatusCode::OK, body_of(&row)))
}

/// `POST /api/local-projects/{id}/refresh` → 202 `{ project }`: reads the folder again; imports it
/// when there is no copy yet. A large folder asks again only when it has more files or more bytes
/// than the user agreed to before.
async fn refresh(State(state): State<Shared>, UrlPath(id): UrlPath<String>) -> ApiResult<Response> {
    load(&state, &id).await?;
    need_git(&state).await?;
    let (row, turn) = take(&state, &id, "SCANNING").await?;
    let begun = jobs::start(&state, row, turn, None);
    Ok(json_response(StatusCode::ACCEPTED, json!({ "project": begun })))
}

/// `POST /api/local-projects/{id}/cancel` → `{ project }`. Nothing to cancel is not an error.
async fn cancel(State(state): State<Shared>, UrlPath(id): UrlPath<String>) -> ApiResult<Response> {
    let row = load(&state, &id).await?;
    jobs::cancel(&id);
    jobs::announce(&state, &row);
    Ok(json_response(StatusCode::OK, body_of(&row)))
}

/// `POST /api/local-projects/{id}/answer` → 202 `{ project }`: the user's own yes to the question
/// this project has open. The question is used up by the import this starts. The size the user saw
/// is kept for this folder: whenever it has grown past that, an import or refresh stops and asks
/// again; until then it does not.
async fn answer(State(state): State<Shared>, UrlPath(id): UrlPath<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let request = object(&headers, body).await?;
    let ask_id = request.get("askId").and_then(Value::as_str).unwrap_or_default();
    if request.get("accepted") != Some(&json!(true)) || ask_id.is_empty() {
        return Err(invalid("需要你确认后才能导入"));
    }
    let hash = text_hash(request.get("textHash").unwrap_or(&Value::Null))?;
    let row = load(&state, &id).await?;
    need_git(&state).await?;
    let gone = || ApiError::conflict("这个确认已经用过或过期了，请重新导入", Some("LOCAL_PROJECT_ASK_GONE"));
    let (ask, turn) = jobs::take_ask(&id, ask_id).map_err(|e| match e {
        NoTurn::Busy => jobs::busy(),
        NoTurn::NoSuchAsk => gone(),
    })?;
    let (turn, ask) = turn.claim(&state, &row, Some(ask)).await?;
    let ask = ask.ok_or_else(gone)?;
    let approval = UserApproval::from_user_answer(ask.report(), &hash).ok_or_else(gone)?;
    let (kept, project) = (approval.clone(), row.clone());
    if let Err(e) = state.db.call(move |conn| Ok(registry::record_size_consent(conn, &project, &kept, util::now_ms())?)).await {
        turn.refuse(Some(ask));
        return Err(e);
    }
    logging::info(
        "LOCAL",
        "用户确认导入较大的文件夹",
        json!({ "project": id, "files": approval.files(), "bytes": approval.bytes(), "textHash": approval.consent_text_hash() }),
    );
    let begun = jobs::start(&state, row, turn, Some(Grant::new(ask, approval)));
    Ok(json_response(StatusCode::ACCEPTED, json!({ "project": begun })))
}

/// `DELETE /api/local-projects/{id}` → `{ ok }`: deletes the internal copy, then the record. The
/// user's folder is not touched. Refused while a run of the project works or one is being started.
async fn remove(
    State(state): State<Shared>,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Response> {
    let discard = query.get("discardUnmerged").is_some_and(|v| v == "true");
    to_the_end(delete(state, id, discard)).await?
}

/// `discard`: the user was told which results are not in their folder yet, and deletes them too.
async fn delete(state: Shared, id: String, discard: bool) -> ApiResult<Response> {
    let ask = async |row: &LocalProject| -> ApiResult<()> {
        let goals = if discard { vec![] } else { work::undecided(&state, row).await.map_err(ApiError::internal)? };
        if goals.is_empty() { Ok(()) } else { Err(unmerged(&goals)) }
    };
    // Asked before the turn, which would drop an open question, and again once nothing can change it.
    ask(&load(&state, &id).await?).await?;
    let (row, turn) = take(&state, &id, "DELETING").await?;
    ask(&row).await?;
    settle::before_deletion(&state, &row, discard).await?;
    jobs::announce(&state, &row);
    let (data_dir, target, root) = (state.data_dir.clone(), id.clone(), row.root_path.clone());
    let removed = tokio::task::spawn_blocking(move || files::remove_copy(&data_dir, &target, &root))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let target = id.clone();
    if let Err(e) = removed {
        logging::error("LOCAL", "删除内部副本失败", json!({ "project": id, "error": e.to_string() }));
        let problem = Problem::new("LOCAL_PROJECT_DELETE_FAILED", "程序里保存的那一份没有删干净，请再删一次");
        let stored = problem.stored();
        let failed = state
            .db
            .call(move |conn| {
                registry::set_status(conn, &target, Status::Failed, &stored)?;
                Ok(registry::get(conn, &target)?)
            })
            .await;
        drop(turn);
        jobs::announce(&state, &failed.ok().flatten().unwrap_or(row));
        return Err(ApiError::conflict(problem.message, Some("LOCAL_PROJECT_DELETE_FAILED")));
    }
    state.db.call(move |conn| Ok(registry::remove(conn, &target)?)).await?;
    super::lock::forget_project(&state.data_dir, &id);
    drop(turn);
    jobs::forget(&id);
    state.hub.broadcast(&json!({ "type": "LOCAL_PROJECT_UPDATED", "id": id, "project": null }));
    Ok(json_response(StatusCode::OK, json!({ "ok": true })))
}

#[cfg(test)]
#[path = "routes_tests.rs"]
pub mod tests;
