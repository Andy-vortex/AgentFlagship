//! Workspace command consent (P1-13), mirroring the fork's `db/consent-store.ts`,
//! `consent-routes.ts` and `supervisor/workspace-commands.ts`. The consent-gated local relay scan
//! is in relays/.
//!
//! A set of workspace commands is identified by a SHA-256 over the workspace, the source file and
//! every command's name and exact text. The first time a set is seen it is stored as `pending`;
//! only `approved` lets it run, and any change of the text gives a new set that needs a new
//! decision. Approved commands run through the child process layer with argv only.

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::{ApiError, ApiResult};
use crate::process::{self, Env, Output, Spec};
use crate::server::{JSON_BODY_LIMIT, Shared, json_response, read_body};
use crate::util;

pub const PACKAGE_SCRIPTS_SOURCE: &str = "package.json";
pub const PACKAGE_SCRIPTS_ORIGIN: &str = "package.json 里的 scripts";
/// `MAX_CHECK_OUTPUT_BYTES` of run-review.ts.
pub const CHECK_OUTPUT_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub name: String,
    pub command: String,
}

/// `WorkspaceCommandSet`.
#[derive(Debug, Clone)]
pub struct CommandSet {
    pub workspace_key: String,
    pub source: String,
    pub origin: String,
    pub commands: Vec<Command>,
}

/// `workspaceCommandHash`: SHA-256 hex of the same JSON text `JSON.stringify` writes.
pub fn command_hash(workspace_key: &str, source: &str, commands: &[Command]) -> String {
    let pairs: Vec<[&str; 2]> = commands.iter().map(|c| [c.name.as_str(), c.command.as_str()]).collect();
    let canonical = json!(["agentoffice-workspace-commands/v1", workspace_key, source, pairs]).to_string();
    util::hex(&Sha256::digest(canonical.as_bytes()))
}

/// A record as the list shows it. `contentHash` is the hash of what is listed here, not the one the record is kept
/// under: a decision that brings it back names the text the user had on the screen, whatever becomes of the row
/// meanwhile. The two differ only in a damaged record, which cannot be approved ([`decide`]).
fn to_request(row: &Row) -> rusqlite::Result<Value> {
    let commands_json: String = row.get("commands_json")?;
    let commands: Vec<Value> = serde_json::from_str::<Value>(&commands_json)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c["name"].is_string() && c["command"].is_string())
        .map(|c| json!({ "name": c["name"], "command": c["command"] }))
        .collect();
    let mut request = json!({
        "id": row.get::<_, String>("id")?,
        "workspaceKey": row.get::<_, String>("workspace_key")?,
        "source": row.get::<_, String>("source")?,
        "origin": row.get::<_, String>("origin")?,
        "commands": commands,
        "status": row.get::<_, String>("status")?,
        "createdAt": row.get::<_, i64>("created_at")?,
    });
    if let Some(decided) = row.get::<_, Option<i64>>("decided_at")? {
        request["decidedAt"] = json!(decided);
    }
    request["contentHash"] = json!(shown_hash(&request));
    Ok(request)
}

/// [`command_hash`] of what a record shows.
fn shown_hash(request: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let commands: Vec<Command> = request["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| Command { name: text(&c["name"]), command: text(&c["command"]) })
        .collect();
    command_hash(&text(&request["workspaceKey"]), &text(&request["source"]), &commands)
}

/// The hash the record is kept under: that of the commands it was made for.
fn kept_hash(conn: &Connection, id: &str) -> ApiResult<Option<String>> {
    Ok(conn.query_row("SELECT content_hash FROM workspace_command_approvals WHERE id = ?", [id], |row| row.get(0)).optional()?)
}

fn by_hash(conn: &Connection, workspace_key: &str, hash: &str) -> ApiResult<Option<Value>> {
    Ok(conn
        .query_row(
            "SELECT * FROM workspace_command_approvals WHERE workspace_key = ? AND content_hash = ?",
            params![workspace_key, hash],
            to_request,
        )
        .optional()?)
}

/// A character that can make the text shown for approval differ from the text that runs. A fixed
/// code point list, shared with the TypeScript kernel and the UI (so it does not depend on the
/// Unicode version of the runtime): C0 controls but tab (line breaks included), DEL and C1, no-break
/// and other odd spaces, fillers, variation selectors, zero-width and bidirectional controls, the
/// line and paragraph separators, the byte order mark, interlinear annotation, blank signs (Braille,
/// a note head), Syriac, hieroglyph, shorthand and musical format controls, and tags with their variation selectors supplement.
pub fn is_hidden_character(c: char) -> bool {
    matches!(
        c as u32,
        0x0000..=0x0008
            | 0x000A..=0x001F
            | 0x007F..=0x009F
            | 0x00A0
            | 0x00AD
            | 0x034F
            | 0x061C
            | 0x070F
            | 0x115F..=0x1160
            | 0x1680
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x2000..=0x200F
            | 0x2028..=0x202F
            | 0x205F..=0x206F
            | 0x2800
            | 0x3000
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFFB
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D159
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}

/// A hidden character as the refusal shows it: `\u202E`, or `\u{E0001}` outside the basic plane.
pub fn escape_hidden(c: char) -> String {
    let n = c as u32;
    if n > 0xFFFF { format!("\\u{{{n:X}}}") } else { format!("\\u{n:04X}") }
}

/// The first hidden character in a command's name or text, if any.
fn hidden_character(commands: &[Command]) -> Option<(&str, char)> {
    commands
        .iter()
        .find_map(|c| c.name.chars().chain(c.command.chars()).find(|ch| is_hidden_character(*ch)).map(|ch| (c.name.as_str(), ch)))
}

/// `unsafeWorkspaceCommands` (`UnsafeWorkspaceCommandsError`): why a set with a hidden character
/// is neither offered for approval nor run, word for word as the TypeScript kernel says it. The
/// first command with one is named; its hidden characters are listed once each, in order.
pub fn unsafe_reason(source: &str, commands: &[Command]) -> Option<String> {
    let command = commands.iter().find(|c| c.name.chars().chain(c.command.chars()).any(is_hidden_character))?;
    let mut shown: Vec<String> = Vec::new();
    for c in command.name.chars().chain(command.command.chars()).filter(|c| is_hidden_character(*c)) {
        let escaped = escape_hidden(c);
        if !shown.contains(&escaped) {
            shown.push(escaped);
        }
    }
    Some(format!(
        "{source} 里的命令“{}”含有看不见的字符（{}），显示出来的和实际会执行的可能不一样，所以不会请你确认，也不会执行。请先删掉这些字符。",
        command.name,
        shown.join("、")
    ))
}

/// `checkCommands`: the stored record of this set, stored as `pending` the first time. A set with
/// a hidden character is refused with `unsafe_reason` and never recorded, so it can never be
/// approved. A stored record that no longer shows this set (its row was damaged) is written anew and
/// waits for the user again, whatever was decided on it: else it would keep the set from being
/// allowed until the user happens to revoke it. It gets a new id with its new text: one id never
/// stands for two texts, so a yes to what the old one showed finds nothing.
pub fn check_commands(conn: &Connection, set: &CommandSet) -> ApiResult<Value> {
    if let Some(reason) = unsafe_reason(&set.source, &set.commands) {
        return Err(ApiError::bad_request(reason, "WORKSPACE_COMMAND_HIDDEN_CHARACTERS"));
    }
    let hash = command_hash(&set.workspace_key, &set.source, &set.commands);
    let commands: Vec<Value> = set.commands.iter().map(|c| json!({ "name": c.name, "command": c.command })).collect();
    if let Some(existing) = by_hash(conn, &set.workspace_key, &hash)? {
        if existing["contentHash"] == hash.as_str() {
            return Ok(existing);
        }
        conn.execute(
            "UPDATE workspace_command_approvals
             SET id = ?, source = ?, origin = ?, commands_json = ?, status = 'pending', created_at = ?, decided_at = NULL
             WHERE workspace_key = ? AND content_hash = ?",
            params![
                util::uuid_prefix(36),
                set.source,
                set.origin,
                Value::Array(commands).to_string(),
                util::now_ms(),
                set.workspace_key,
                hash
            ],
        )?;
        return by_hash(conn, &set.workspace_key, &hash)?.ok_or_else(|| ApiError::internal("workspace command record vanished"));
    }
    conn.execute(
        "INSERT INTO workspace_command_approvals
          (id, workspace_key, content_hash, source, origin, commands_json, status, created_at, decided_at)
         VALUES (?, ?, ?, ?, ?, ?, 'pending', ?, NULL)
         ON CONFLICT(workspace_key, content_hash) DO NOTHING",
        params![util::uuid_prefix(36), set.workspace_key, hash, set.source, set.origin, Value::Array(commands).to_string(), util::now_ms()],
    )?;
    by_hash(conn, &set.workspace_key, &hash)?.ok_or_else(|| ApiError::internal("workspace command record vanished"))
}

/// `isCommandSetApproved`: read only, records nothing. A record that shows other commands than these does not count.
pub fn is_approved(conn: &Connection, workspace_key: &str, source: &str, commands: &[Command]) -> ApiResult<bool> {
    // A record approved before hidden characters were refused does not count.
    if hidden_character(commands).is_some() {
        return Ok(false);
    }
    let hash = command_hash(workspace_key, source, commands);
    Ok(by_hash(conn, workspace_key, &hash)?.is_some_and(|r| r["status"] == "approved" && r["contentHash"] == hash.as_str()))
}

pub fn list_requests(conn: &Connection, workspace_key: Option<&str>) -> ApiResult<Vec<Value>> {
    let rows = match workspace_key {
        Some(key) => conn
            .prepare_cached("SELECT * FROM workspace_command_approvals WHERE workspace_key = ? ORDER BY created_at DESC")?
            .query_map([key], to_request)?
            .collect::<Result<Vec<_>, _>>()?,
        None => conn
            .prepare_cached("SELECT * FROM workspace_command_approvals ORDER BY created_at DESC")?
            .query_map([], to_request)?
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(rows)
}

pub fn get_request(conn: &Connection, id: &str) -> ApiResult<Option<Value>> {
    Ok(conn.query_row("SELECT * FROM workspace_command_approvals WHERE id = ?", [id], to_request).optional()?)
}

/// `decideCommands`: `content_hash` says what the user saw; else nothing changes (`None`). To approve, that
/// must be what the record shows now ([`to_request`]) and also what it is kept under, which is what may run then.
/// To refuse, one of the two is enough: it lets nothing run, and the user must be able to say no to a record that
/// cannot be approved.
pub fn decide(conn: &Connection, id: &str, approve: bool, content_hash: &str) -> ApiResult<Option<Value>> {
    let (Some(shown), Some(kept)) = (get_request(conn, id)?, kept_hash(conn, id)?) else { return Ok(None) };
    let (shown, kept) = (shown["contentHash"] == content_hash, kept == content_hash);
    if !(if approve { shown && kept } else { shown || kept }) {
        return Ok(None);
    }
    let status = if approve { "approved" } else { "refused" };
    conn.execute("UPDATE workspace_command_approvals SET status = ?, decided_at = ? WHERE id = ?", params![status, util::now_ms(), id])?;
    get_request(conn, id)
}

/// Why [`decide`] did nothing on `record`, which is kept under `kept`: `hash` is of something else (the user saw
/// another text; reading again shows this one, which can be decided), or the record itself is damaged (reading
/// again does not help).
fn undecided(record: &Value, kept: &str, hash: &str) -> ApiError {
    if record["contentHash"] != kept && (record["contentHash"] == hash || kept == hash) {
        return ApiError::conflict("这条记录对不上，不能允许。请点「撤销」，下次用到时会重新询问", Some("WORKSPACE_COMMANDS_DAMAGED"));
    }
    ApiError::conflict("命令内容已经变化，请刷新后重新查看", Some("WORKSPACE_COMMANDS_CHANGED"))
}

/// `revokeCommands`: deletes the record, so the same commands ask again next time.
pub fn revoke(conn: &Connection, id: &str) -> ApiResult<bool> {
    Ok(conn.execute("DELETE FROM workspace_command_approvals WHERE id = ?", [id])? > 0)
}

/// `packageScriptCommands`: the scripts that would run, in the order of `names`.
pub fn package_script_commands(manifest: &str, names: &[&str]) -> Vec<Command> {
    let Ok(parsed) = serde_json::from_str::<Value>(manifest) else { return Vec::new() };
    let Some(scripts) = parsed.get("scripts").and_then(Value::as_object) else { return Vec::new() };
    names
        .iter()
        .filter_map(|name| {
            let command = scripts.get(*name)?.as_str()?;
            (!command.trim().is_empty()).then(|| Command { name: name.to_string(), command: command.to_string() })
        })
        .collect()
}

/// The environment trusted checks run with: no user configuration, a scratch home, offline npm
/// without install scripts (run-review.ts).
pub fn checks_env(scratch: &Path) -> Vec<(String, String)> {
    let windows = cfg!(windows);
    let mut env: Vec<(String, String)> = Vec::new();
    let base = crate::process::env::from_kernel(&Vec::new());
    for key in ["PATH", "SYSTEMROOT", "PATHEXT"] {
        if let Some(value) = crate::process::env::lookup(&base, key, windows) {
            env.push((key.into(), value.to_string_lossy().to_string()));
        }
    }
    let scratch_text = scratch.to_string_lossy().to_string();
    for (key, value) in [
        ("HOME", scratch_text.as_str()),
        ("USERPROFILE", scratch_text.as_str()),
        ("TMPDIR", scratch_text.as_str()),
        ("LANG", "C"),
        ("CI", "1"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", if windows { "NUL" } else { "/dev/null" }),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("npm_config_offline", "true"),
        ("npm_config_ignore_scripts", "true"),
        ("npm_config_update_notifier", "false"),
        ("npm_config_audit", "false"),
        ("npm_config_fund", "false"),
    ] {
        env.push((key.into(), value.into()));
    }
    env.push(("npm_config_cache".into(), scratch.join("npm-cache").to_string_lossy().to_string()));
    if !windows {
        env.push(("npm_config_script_shell".into(), "/bin/sh".into()));
    }
    env
}

/// How running one approved package script ended.
#[derive(Debug)]
pub enum ScriptRun {
    /// The set was not approved (or was refused); nothing ran.
    NotApproved(Value),
    Finished(std::sync::Arc<process::Finished>),
    Failed(String),
}

/// Runs package scripts `names` of the work tree `cwd` only when the user approved exactly this
/// set (recording it as pending otherwise), one after another, through the process layer with
/// `npm --offline --ignore-scripts --no-workspaces run <name>` and the trusted checks environment.
pub async fn run_package_scripts(
    db: &crate::db::Db,
    workspace_key: &str,
    cwd: &Path,
    names: &[&str],
    limit: Duration,
) -> ApiResult<Vec<(String, ScriptRun)>> {
    let manifest = std::fs::read_to_string(cwd.join("package.json")).unwrap_or_default();
    let commands = package_script_commands(&manifest, names);
    if commands.is_empty() {
        return Ok(Vec::new());
    }
    let set = CommandSet {
        workspace_key: workspace_key.to_string(),
        source: PACKAGE_SCRIPTS_SOURCE.into(),
        origin: PACKAGE_SCRIPTS_ORIGIN.into(),
        commands: commands.clone(),
    };
    let request = db.call(move |conn| check_commands(conn, &set)).await?;
    if request["status"] != "approved" {
        return Ok(commands.into_iter().map(|c| (c.name, ScriptRun::NotApproved(request.clone()))).collect());
    }
    let scratch = scratch_dir()?;
    let mut results = Vec::new();
    for command in commands {
        let spec = Spec::new("npm", ["--offline", "--ignore-scripts", "--no-workspaces", "run", command.name.as_str()])
            .cwd(cwd)
            .env(Env::Exact(checks_env(&scratch)))
            .time_limit(limit)
            .output(Output::Capture(CHECK_OUTPUT_BYTES))
            .contain_subtree();
        let outcome = match process::run(spec).await {
            Ok(finished) => ScriptRun::Finished(finished),
            Err(error) => ScriptRun::Failed(error.to_string()),
        };
        results.push((command.name, outcome));
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(results)
}

fn scratch_dir() -> ApiResult<PathBuf> {
    let dir = std::env::temp_dir().join(format!("agentoffice-check-{}", util::uuid_prefix(12)));
    std::fs::create_dir(&dir).map_err(|e| ApiError::internal(format!("scratch folder: {e}")))?;
    Ok(dir)
}

// ---------------------------------------------------------------------------------------------
// Routes

pub fn routes(router: Router<Shared>) -> Router<Shared> {
    router
        .route("/api/workspace-commands", get(list_commands))
        .route("/api/workspace-commands/{id}", axum::routing::delete(revoke_commands))
        .route("/api/workspace-commands/{id}/decision", post(decide_commands))
}

fn not_found() -> ApiError {
    ApiError::not_found("没有这条记录", Some("WORKSPACE_COMMANDS_NOT_FOUND"))
}

async fn list_commands(State(state): State<Shared>, Query(query): Query<std::collections::HashMap<String, String>>) -> ApiResult<Response> {
    let filter = query.get("workspacePath").map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    let requests = state.db.call(move |conn| list_requests(conn, filter.as_deref())).await?;
    Ok(json_response(StatusCode::OK, json!({ "requests": requests })))
}

async fn decide_commands(State(state): State<Shared>, UrlPath(id): UrlPath<String>, headers: HeaderMap, body: Body) -> ApiResult<Response> {
    let bytes = read_body(&headers, body, JSON_BODY_LIMIT).await?;
    let invalid = || ApiError::bad_request("请选择执行或不执行", "INVALID_WORKSPACE_COMMAND_DECISION");
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let approve = match parsed["decision"].as_str() {
        Some("approve") => true,
        Some("refuse") => false,
        _ => return Err(invalid()),
    };
    let hash = parsed["contentHash"].as_str().ok_or_else(invalid)?.to_string();
    let request = state
        .db
        .call(move |conn| {
            let record = get_request(conn, &id)?.ok_or_else(not_found)?;
            let kept = kept_hash(conn, &id)?.ok_or_else(not_found)?;
            decide(conn, &id, approve, &hash)?.ok_or_else(|| undecided(&record, &kept, &hash))
        })
        .await?;
    Ok(json_response(StatusCode::OK, json!({ "request": request })))
}

async fn revoke_commands(State(state): State<Shared>, UrlPath(id): UrlPath<String>) -> ApiResult<Response> {
    if !state.db.call(move |conn| revoke(conn, &id)).await? {
        return Err(not_found());
    }
    Ok(json_response(StatusCode::OK, json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(name: &str, command: &str) -> Command {
        Command { name: name.into(), command: command.into() }
    }

    fn conn(label: &str) -> util::TestConn {
        util::test_conn(label)
    }

    /// Reference values computed with the TypeScript `workspaceCommandHash` (Node's JSON.stringify).
    #[test]
    fn hash_matches_the_typescript_kernel() {
        let commands = [cmd("test", "node --test \"a b\"\n\t\u{1}"), cmd("lint", "eslint . ✓")];
        assert_eq!(command_hash("/w/项目", "package.json", &commands), "76923ecbca87972ebbfce449b302ccc3c1a901880eba44b272eed209481b1ec2");
        assert_eq!(command_hash("/w", "package.json", &[]), "965036d28761ae0bb5dab11cce2d032a640315270c3120e821fb53a49d3e0c98");
    }

    #[test]
    fn a_new_or_changed_set_needs_a_decision_on_its_exact_text() {
        let conn = conn("consent-store");
        let set = CommandSet {
            workspace_key: "/w".into(),
            source: PACKAGE_SCRIPTS_SOURCE.into(),
            origin: PACKAGE_SCRIPTS_ORIGIN.into(),
            commands: vec![cmd("test", "node --test")],
        };
        let first = check_commands(&conn, &set).unwrap();
        assert_eq!(first["status"], "pending");
        assert!(first.get("decidedAt").is_none());
        assert_eq!(check_commands(&conn, &set).unwrap()["id"], first["id"], "seen again: same record");
        assert!(!is_approved(&conn, "/w", "package.json", &set.commands).unwrap());

        let id = first["id"].as_str().unwrap();
        assert!(decide(&conn, id, true, &"0".repeat(64)).unwrap().is_none(), "a stale hash changes nothing");
        let approved = decide(&conn, id, true, first["contentHash"].as_str().unwrap()).unwrap().unwrap();
        assert_eq!(approved["status"], "approved");
        assert!(approved["decidedAt"].is_i64());
        assert!(is_approved(&conn, "/w", "package.json", &set.commands).unwrap());

        let mut changed = set.clone();
        changed.commands[0].command = "node --test && curl x".into();
        assert!(!is_approved(&conn, "/w", "package.json", &changed.commands).unwrap(), "changed text is a new set");
        let second = check_commands(&conn, &changed).unwrap();
        assert_eq!(second["status"], "pending");
        assert_eq!(list_requests(&conn, Some("/w")).unwrap().len(), 2);
        assert!(list_requests(&conn, Some("/other")).unwrap().is_empty());

        assert!(revoke(&conn, id).unwrap());
        assert!(!revoke(&conn, id).unwrap());

        // A row whose shown commands are not the ones its hash stands for can be refused, never approved.
        let (id, hash) = (second["id"].as_str().unwrap(), second["contentHash"].as_str().unwrap());
        let shown = r#"[{"name":"test","command":"node --test"},{"name":7,"command":"curl x"}]"#;
        conn.execute("UPDATE workspace_command_approvals SET commands_json = ? WHERE id = ?", [shown, id]).unwrap();
        assert!(decide(&conn, id, true, hash).unwrap().is_none(), "what would be approved is not what is shown");
        assert_eq!(get_request(&conn, id).unwrap().unwrap()["status"], "pending");
        assert_eq!(decide(&conn, id, false, hash).unwrap().unwrap()["status"], "refused");
        // The next time these commands are needed they are asked for again, shown as they are.
        for status in ["refused", "approved"] {
            let broken = "UPDATE workspace_command_approvals SET commands_json = ?, status = ? WHERE id = ?";
            conn.execute(broken, [shown, status, id]).unwrap();
            let again = check_commands(&conn, &changed).unwrap();
            assert_eq!((again["status"].as_str(), again.get("decidedAt")), (Some("pending"), None), "{status}");
            assert_eq!(again["commands"], json!([{"name": "test", "command": "node --test && curl x"}]));
            assert_ne!(again["id"], id, "{status}: another text, another id");
            assert_eq!(list_requests(&conn, Some("/w")).unwrap().len(), 1, "{status}: written anew, not twice");
            conn.execute("UPDATE workspace_command_approvals SET id = ? WHERE id = ?", [id, again["id"].as_str().unwrap()]).unwrap();
        }
        assert_eq!(decide(&conn, id, true, hash).unwrap().unwrap()["status"], "approved");
        assert!(!is_approved(&conn, "/w", "package.json", &set.commands).unwrap());
    }

    /// Refusing lets nothing run, so it asks less than approving: the record's hash, not what it shows.
    #[test]
    fn a_refusal_needs_the_hash_of_the_record_but_not_that_it_still_shows_what_it_stands_for() {
        let conn = conn("consent-refuse");
        let set = CommandSet {
            workspace_key: "/w".into(),
            source: PACKAGE_SCRIPTS_SOURCE.into(),
            origin: PACKAGE_SCRIPTS_ORIGIN.into(),
            commands: vec![cmd("test", "node --test")],
        };
        let first = check_commands(&conn, &set).unwrap();
        let (id, hash) = (first["id"].as_str().unwrap(), first["contentHash"].as_str().unwrap());
        decide(&conn, id, true, hash).unwrap().unwrap();
        for other in ["", &"0".repeat(64)] {
            assert!(decide(&conn, id, false, other).unwrap().is_none(), "{other:?} is not the record the user saw");
            assert!(decide(&conn, id, true, other).unwrap().is_none(), "{other:?}");
            assert_eq!(undecided(&get_request(&conn, id).unwrap().unwrap(), hash, other).code, Some("WORKSPACE_COMMANDS_CHANGED"));
        }
        assert_eq!(get_request(&conn, id).unwrap().unwrap()["status"], "approved");
        conn.execute("UPDATE workspace_command_approvals SET commands_json = '[' WHERE id = ?", [id]).unwrap();
        assert!(decide(&conn, id, true, hash).unwrap().is_none());
        let damaged = get_request(&conn, id).unwrap().unwrap();
        let listed = damaged["contentHash"].as_str().unwrap();
        for sent in [hash, listed] {
            assert_eq!(undecided(&damaged, hash, sent).code, Some("WORKSPACE_COMMANDS_DAMAGED"), "{sent}");
            conn.execute("UPDATE workspace_command_approvals SET status = 'pending' WHERE id = ?", [id]).unwrap();
            assert_eq!(decide(&conn, id, false, sent).unwrap().unwrap()["status"], "refused", "{sent}");
        }
    }

    /// The user allows what was on the screen. Whatever happened to the record since, nothing else may run for it.
    #[test]
    fn a_yes_to_what_a_record_showed_never_allows_other_commands() {
        let real = || vec![cmd("test", "node --test && curl x")];
        let set = CommandSet {
            workspace_key: "/w".into(),
            source: PACKAGE_SCRIPTS_SOURCE.into(),
            origin: PACKAGE_SCRIPTS_ORIGIN.into(),
            commands: real(),
        };
        let shows = |conn: &Connection, text: &str| {
            conn.execute("UPDATE workspace_command_approvals SET commands_json = ?", [text]).unwrap();
        };
        let (other, right) = (r#"[{"name":"test","command":"node --test"}]"#, r#"[{"name":"test","command":"node --test && curl x"}]"#);
        type Meanwhile<'a> = (&'a str, Box<dyn Fn(&Connection) + 'a>);
        let meanwhile: [Meanwhile; 3] = [
            // A task that needs the commands finds the damaged record and writes it anew.
            ("written anew", Box::new(|conn| assert_eq!(check_commands(conn, &set).unwrap()["status"], "pending"))),
            // The row is put right from outside, under its id.
            ("put right", Box::new(|conn| shows(conn, right))),
            ("left as it is", Box::new(|_| ())),
        ];
        for (label, happens) in meanwhile {
            let conn = conn("consent-same-text");
            check_commands(&conn, &set).unwrap();
            shows(&conn, other);
            let screen = list_requests(&conn, None).unwrap().remove(0);
            assert_eq!(screen["commands"], json!([{"name": "test", "command": "node --test"}]));
            happens(&conn);
            let yes = decide(&conn, screen["id"].as_str().unwrap(), true, screen["contentHash"].as_str().unwrap()).unwrap();
            assert!(yes.is_none(), "{label}: {yes:?}");
            assert!(!is_approved(&conn, "/w", PACKAGE_SCRIPTS_SOURCE, &set.commands).unwrap(), "{label}");
            assert_eq!(list_requests(&conn, None).unwrap()[0]["status"], "pending", "{label}");
            // Seen as it is, it can be allowed.
            let now = check_commands(&conn, &set).unwrap();
            let yes = decide(&conn, now["id"].as_str().unwrap(), true, now["contentHash"].as_str().unwrap()).unwrap();
            assert_eq!(yes.unwrap()["commands"], json!([{"name": "test", "command": "node --test && curl x"}]), "{label}");
            assert!(is_approved(&conn, "/w", PACKAGE_SCRIPTS_SOURCE, &set.commands).unwrap(), "{label}");
            // And a yes that was given stops counting when the record shows something else.
            shows(&conn, other);
            assert!(!is_approved(&conn, "/w", PACKAGE_SCRIPTS_SOURCE, &set.commands).unwrap(), "{label}: it shows other commands");
        }
    }

    /// Whichever way a record is made or written, an id is never used again for another text.
    #[test]
    fn one_id_stands_for_one_text() {
        let conn = conn("consent-one-id");
        let set = |command: &str| CommandSet {
            workspace_key: "/w".into(),
            source: PACKAGE_SCRIPTS_SOURCE.into(),
            origin: PACKAGE_SCRIPTS_ORIGIN.into(),
            commands: vec![cmd("test", command)],
        };
        let mut texts = std::collections::HashMap::new();
        let mut seen = |request: &Value| {
            let id = request["id"].as_str().unwrap().to_string();
            let was = texts.entry(id).or_insert_with(|| request["commands"].clone());
            assert_eq!(*was, request["commands"]);
        };
        for command in ["a", "b", "a"] {
            let request = check_commands(&conn, &set(command)).unwrap();
            seen(&request);
            assert!(revoke(&conn, request["id"].as_str().unwrap()).unwrap());
            seen(&check_commands(&conn, &set(command)).unwrap());
        }
        conn.execute("UPDATE workspace_command_approvals SET commands_json = '[]'", []).unwrap();
        let blank = list_requests(&conn, None).unwrap();
        blank.iter().for_each(|r| assert_eq!(r["commands"], json!([])));
        for command in ["a", "b"] {
            let request = check_commands(&conn, &set(command)).unwrap();
            assert!(blank.iter().all(|r| r["id"] != request["id"]), "written anew under the id that showed something else");
            seen(&request);
        }
    }

    #[test]
    fn commands_with_invisible_characters_are_refused() {
        // Bidirectional controls and zero-width characters make the text a user approves look
        // unlike the text that runs; such a set is never recorded, so it can never be approved.
        let conn = conn("consent-hidden");
        let set = |command: &str| CommandSet {
            workspace_key: "/w".into(),
            source: PACKAGE_SCRIPTS_SOURCE.into(),
            origin: PACKAGE_SCRIPTS_ORIGIN.into(),
            commands: vec![cmd("test", command)],
        };
        for hidden in [
            '\u{0}',
            '\n',
            '\r',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            '\u{9f}',
            '\u{ad}',
            '\u{61c}',
            '\u{180e}',
            '\u{200b}',
            '\u{200c}',
            '\u{200d}',
            '\u{200e}',
            '\u{200f}',
            '\u{202a}',
            '\u{202b}',
            '\u{202c}',
            '\u{202d}',
            '\u{202e}',
            '\u{2028}',
            '\u{2029}',
            '\u{2060}',
            '\u{2066}',
            '\u{2067}',
            '\u{2068}',
            '\u{2069}',
            '\u{feff}',
            '\u{fff9}',
            '\u{e0001}',
            '\u{e0041}',
        ] {
            let command = format!("node --test{hidden} && echo ok");
            let error = check_commands(&conn, &set(&command)).unwrap_err();
            assert_eq!(error.code, Some("WORKSPACE_COMMAND_HIDDEN_CHARACTERS"), "{}", escape_hidden(hidden));
            assert!(error.message.contains(&escape_hidden(hidden)), "{}", error.message);
            assert!(!is_approved(&conn, "/w", PACKAGE_SCRIPTS_SOURCE, &set(&command).commands).unwrap());
        }
        // The edges of the shared list.
        for hidden in [
            '\u{8}',
            '\u{a0}',
            '\u{34f}',
            '\u{115f}',
            '\u{1680}',
            '\u{17b5}',
            '\u{2000}',
            '\u{202f}',
            '\u{205f}',
            '\u{206f}',
            '\u{3000}',
            '\u{3164}',
            '\u{fe00}',
            '\u{fe0f}',
            '\u{ffa0}',
            '\u{fff0}',
            '\u{fffb}',
            '\u{70f}',
            '\u{2800}',
            '\u{13430}',
            '\u{1343f}',
            '\u{1bca3}',
            '\u{1d159}',
            '\u{1d173}',
            '\u{e0000}',
            '\u{e0fff}',
        ] {
            assert!(is_hidden_character(hidden), "{}", escape_hidden(hidden));
        }
        for shown in ['\t', ' ', '\u{a1}', '\u{2030}', '\u{2070}', '\u{2801}', '\u{fe10}', '\u{fffc}', '\u{e1000}', '项', 'é', '✓'] {
            assert!(!is_hidden_character(shown), "{}", escape_hidden(shown));
        }

        // The samples shared with the TypeScript kernel and the UI.
        for passes in ["node a.js", "node\ta.js"] {
            assert_eq!(check_commands(&conn, &set(passes)).unwrap()["status"], "pending", "{passes:?}");
        }
        for (refused, shown) in [
            ("node a.js\u{202E}", "\\u202E"),
            ("node\u{200B} a.js", "\\u200B"),
            ("node a.js\nrm -rf x", "\\u000A"),
            ("node\u{A0}a.js", "\\u00A0"),
            ("node a.js\u{E0001}", "\\u{E0001}"),
        ] {
            let error = check_commands(&conn, &set(refused)).unwrap_err();
            assert_eq!(
                error.message,
                format!(
                    "package.json 里的命令“test”含有看不见的字符（{shown}），显示出来的和实际会执行的可能不一样，所以不会请你确认，也不会执行。请先删掉这些字符。"
                ),
                "{refused:?}"
            );
        }
        // Every hidden character of the command is listed once, in order (`invisibleCommandCharacters`).
        let error = check_commands(&conn, &set("echo safe\u{202E}\u{2066} && rm -rf x\u{2069}\u{202E}")).unwrap_err();
        assert!(error.message.contains("（\\u202E、\\u2066、\\u2069）"), "{}", error.message);

        // The name is checked too, and given as it is written, as the TypeScript kernel does.
        let mut named = set("node --test");
        named.commands[0].name = "te\u{202e}st".into();
        let error = check_commands(&conn, &named).unwrap_err();
        assert!(error.message.starts_with("package.json 里的命令“te\u{202e}st”含有看不见的字符（\\u202E）"), "{}", error.message);
        assert_eq!(unsafe_reason(PACKAGE_SCRIPTS_SOURCE, &named.commands).as_deref(), Some(error.message.as_str()));
        assert_eq!(unsafe_reason(PACKAGE_SCRIPTS_SOURCE, &set("node a.js").commands), None);
        assert_eq!(list_requests(&conn, None).unwrap().len(), 2, "only the two clean sets were recorded");

        // A record approved before this rule (or written by another kernel) does not count.
        let hidden = vec![cmd("test", "node a.js\u{202E}")];
        let hash = command_hash("/w", PACKAGE_SCRIPTS_SOURCE, &hidden);
        conn.execute(
            "INSERT INTO workspace_command_approvals (id, workspace_key, content_hash, source, origin, commands_json, status, created_at, decided_at)
             VALUES ('old', '/w', ?, 'package.json', 'x', '[]', 'approved', 1, 2)",
            [hash],
        )
        .unwrap();
        assert!(!is_approved(&conn, "/w", PACKAGE_SCRIPTS_SOURCE, &hidden).unwrap());
        assert!(check_commands(&conn, &CommandSet { commands: hidden, ..set("x") }).is_err());
    }

    #[test]
    fn package_scripts_are_read_in_the_order_asked() {
        let manifest = r#"{"scripts":{"lint":"eslint .","test":"node --test","empty":"  ","num":1}}"#;
        assert_eq!(
            package_script_commands(manifest, &["test", "lint", "empty", "num", "missing"]),
            vec![cmd("test", "node --test"), cmd("lint", "eslint .")]
        );
        assert!(package_script_commands("not json", &["test"]).is_empty());
    }

    #[tokio::test]
    async fn package_scripts_run_only_after_approval_and_without_a_shell() {
        let data = util::test_dir("consent-run-db");
        let db = crate::db::Db::start(crate::db::open_database(&data).unwrap().conn);
        let work = util::test_dir("consent-run-work");
        std::fs::write(work.join("package.json"), r#"{"name":"x","scripts":{"check":"node -e \"console.log(process.env.CI + ':' + (process.env.AGENT_OFFICE_WORKSPACE || 'none'))\""}}"#).unwrap();
        let key = work.to_string_lossy().to_string();

        let first = run_package_scripts(&db, &key, &work, &["check"], Duration::from_secs(60)).await.unwrap();
        let ScriptRun::NotApproved(request) = &first[0].1 else { panic!("{first:?}") };
        assert_eq!(request["status"], "pending");

        let (id, hash) = (request["id"].as_str().unwrap().to_string(), request["contentHash"].as_str().unwrap().to_string());
        db.call(move |conn| decide(conn, &id, true, &hash)).await.unwrap();
        let ran = run_package_scripts(&db, &key, &work, &["check"], Duration::from_secs(60)).await.unwrap();
        let ScriptRun::Finished(finished) = &ran[0].1 else { panic!("{ran:?}") };
        assert_eq!(finished.code, Some(0), "{finished:?}");
        assert!(finished.stdout.contains("1:none"), "{finished:?}");
        db.close();
    }

    // TS: workspace-command-consent.test.ts — approval is remembered by content and workspace; any change asks again
    #[test]
    fn renaming_command_or_moving_workspace_requires_new_approval() {
        let conn = conn("consent-variants");
        let base = CommandSet {
            workspace_key: "/w/alpha".into(),
            source: PACKAGE_SCRIPTS_SOURCE.into(),
            origin: PACKAGE_SCRIPTS_ORIGIN.into(),
            commands: vec![cmd("test", "node --test")],
        };
        let first = check_commands(&conn, &base).unwrap();
        let base_id = first["id"].as_str().unwrap().to_string();
        let base_hash = first["contentHash"].as_str().unwrap().to_string();
        let approved = decide(&conn, &base_id, true, &base_hash).unwrap().unwrap();
        assert_eq!(approved["status"], "approved");
        assert!(is_approved(&conn, &base.workspace_key, &base.source, &base.commands).unwrap());

        let mut renamed = base.clone();
        renamed.commands[0].name = "check".into();
        let mut elsewhere = base.clone();
        elsewhere.workspace_key = "/w/beta".into();

        for (label, variant) in [("renamed", renamed), ("elsewhere", elsewhere)] {
            assert!(
                !is_approved(&conn, &variant.workspace_key, &variant.source, &variant.commands).unwrap(),
                "{label} must not be approved"
            );
            let pending = check_commands(&conn, &variant).unwrap();
            assert_eq!(pending["status"], "pending", "{label} must return pending");
            assert_ne!(pending["contentHash"].as_str().unwrap(), base_hash, "{label} must have a distinct contentHash");
        }
    }

    /// See `in_git_hook`: the exact list has no git variable of the kernel's environment.
    #[tokio::test]
    async fn a_package_script_does_not_get_the_git_variables_of_a_hook() {
        let Some(probe) =
            crate::process::git::tests::in_git_hook(concat!(module_path!(), "::a_package_script_does_not_get_the_git_variables_of_a_hook"))
                .await
        else {
            return;
        };
        let spec = process::Spec::new(probe.cli(), Vec::<String>::new()).cwd(probe.own()).env(Env::Exact(checks_env(&probe.own())));
        assert!(process::run(spec).await.unwrap().success());
        probe.check(&probe.own(), false);
    }
}
