//! The world's display name and the members' profiles (`WorldProfile`, `WorldMemberProfile`).
//!
//! Revisions: the world row starts at 1 (written by the version 7 step); a member without a row
//! has revision 0 and `updatedAt` null. Only a request that really changes something raises the
//! revision by one and moves `updatedAt`; the caller sends the event only then. A request that
//! names a `revision` other than the stored one is refused with 409 `REVISION_CONFLICT`, also
//! when it would change nothing; without `revision` the last write wins.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value, json};

use super::validate::{self, TextError};
use crate::error::{ApiError, ApiResult};
use crate::util;

const INVALID_WORLD: &str = "INVALID_WORLD_PROFILE";
const INVALID_MEMBER: &str = "INVALID_MEMBER_PROFILE";

/// A member's stored profile fields; `Default` is the profile of a member never edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberFields {
    pub display_name: Option<String>,
    pub character_key: Option<String>,
    pub tone_preset: String,
    pub tone_text: String,
    pub catchphrase: String,
    /// The aid the member is drawn with (`validate::MEMBER_AIDS`), `None` for none. A look and nothing
    /// else: it is in no prompt (`persona.rs`) and nothing that hands out work reads it.
    pub aid: Option<String>,
    /// The badge worn next to the name: a member milestone this member has reached.
    pub pinned_badge: Option<String>,
    /// A small habit in the 3D office, in the user's words. Only drawn: the prompt never mentions it.
    pub habit: String,
    /// 0 while never edited.
    pub revision: i64,
    /// `None` while never edited.
    pub updated_at: Option<i64>,
}

impl Default for MemberFields {
    fn default() -> Self {
        MemberFields {
            display_name: None,
            character_key: None,
            tone_preset: "default".into(),
            tone_text: String::new(),
            catchphrase: String::new(),
            aid: None,
            pinned_badge: None,
            habit: String::new(),
            revision: 0,
            updated_at: None,
        }
    }
}

impl MemberFields {
    /// Whether the editable fields are equal (revision and time aside).
    fn same_content(&self, other: &MemberFields) -> bool {
        self.display_name == other.display_name
            && self.character_key == other.character_key
            && self.tone_preset == other.tone_preset
            && self.tone_text == other.tone_text
            && self.catchphrase == other.catchphrase
            && self.aid == other.aid
            && self.pinned_badge == other.pinned_badge
            && self.habit == other.habit
    }
}

/// The stored profile of `agent_id`, `None` when it was never edited. Reading only; this is what
/// the prompt's tone block (`persona.rs`) reads. Unknown members are not checked here.
pub fn stored_member(conn: &Connection, agent_id: &str) -> ApiResult<Option<MemberFields>> {
    let aid = stored_aid(conn, agent_id)?;
    Ok(conn
        .query_row(
            "SELECT display_name, character_key, tone_preset, tone_text, catchphrase, pinned_badge, habit, revision, updated_at FROM member_profiles WHERE agent_id = ?",
            [agent_id],
            |r| {
                Ok(MemberFields {
                    display_name: r.get(0)?,
                    character_key: r.get(1)?,
                    tone_preset: r.get(2)?,
                    tone_text: r.get(3)?,
                    catchphrase: r.get(4)?,
                    aid,
                    pinned_badge: r.get(5)?,
                    habit: r.get(6)?,
                    revision: r.get(7)?,
                    updated_at: Some(r.get(8)?),
                })
            },
        )
        .optional()?)
}

/// Where the aid of `agent_id` is kept: a row of `app_settings` (a JSON string), so it needs no column and an
/// older kernel simply does not see it.
fn aid_key(agent_id: &str) -> String {
    format!("world_member_aid:{agent_id}")
}

/// The stored aid; anything this version does not know counts as none.
fn stored_aid(conn: &Connection, agent_id: &str) -> ApiResult<Option<String>> {
    let raw: Option<String> =
        conn.query_row("SELECT value_json FROM app_settings WHERE key = ?", [aid_key(agent_id)], |r| r.get(0)).optional()?;
    Ok(raw.and_then(|raw| serde_json::from_str::<String>(&raw).ok()).filter(|aid| validate::is_member_aid(aid)))
}

fn store_aid(conn: &Connection, agent_id: &str, aid: Option<&str>, now: i64) -> ApiResult<()> {
    match aid {
        Some(aid) => conn.execute(
            "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)",
            params![aid_key(agent_id), Value::from(aid).to_string(), now],
        )?,
        None => conn.execute("DELETE FROM app_settings WHERE key = ?", [aid_key(agent_id)])?,
    };
    Ok(())
}

/// Whether `agent_id` has a wallet (a balance row, written by its first ledger entry).
pub fn has_wallet(conn: &Connection, agent_id: &str) -> ApiResult<bool> {
    let account = super::ledger::member_account(agent_id);
    Ok(conn.query_row("SELECT 1 FROM world_balances WHERE account = ?", [account], |_| Ok(())).optional()?.is_some())
}

/// `WorldProfile` from the one `world_profile` row.
pub fn world_profile(conn: &Connection) -> ApiResult<Value> {
    conn.query_row("SELECT display_name, revision, updated_at, economy_started_at FROM world_profile WHERE id = 1", [], |r| {
        Ok(json!({
            "displayName": r.get::<_, String>(0)?,
            "revision": r.get::<_, i64>(1)?,
            "updatedAt": r.get::<_, i64>(2)?,
            "economyStartedAt": r.get::<_, i64>(3)?,
        }))
    })
    .optional()?
    .ok_or_else(|| ApiError::internal("world_profile row is missing"))
}

/// The equipped slots of `agent_id` as `Partial<Record<EquipmentSlot, EquippedItem>>`. A slot whose
/// item is not in the catalog (ids are never removed, so only a hand-edited file) is left out,
/// which shows the default appearance.
fn equipment(conn: &Connection, agent_id: &str) -> ApiResult<Map<String, Value>> {
    let mut stmt = conn.prepare(
        "SELECT e.slot, e.owned_id, o.item_id FROM member_equipment e JOIN world_owned_items o ON o.id = e.owned_id
         WHERE e.agent_id = ? ORDER BY e.slot",
    )?;
    let rows = stmt.query_map([agent_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    let mut slots = Map::new();
    for row in rows {
        let (slot, owned_id, item_id) = row?;
        let Some(asset_key) = super::catalog::item(&item_id).and_then(|item| item["assetKey"].as_str()) else {
            continue;
        };
        slots.insert(slot, json!({ "ownedId": owned_id, "itemId": item_id, "assetKey": asset_key }));
    }
    Ok(slots)
}

fn member_json(conn: &Connection, agent_id: &str, fields: &MemberFields, known: bool) -> ApiResult<Value> {
    let mut member = json!({
        "agentId": agent_id,
        "displayName": fields.display_name,
        "characterKey": fields.character_key,
        "tonePreset": fields.tone_preset,
        "toneText": fields.tone_text,
        "catchphrase": fields.catchphrase,
        "pinnedBadge": fields.pinned_badge,
        "habit": fields.habit,
        "equipment": equipment(conn, agent_id)?,
        "revision": fields.revision,
        "updatedAt": fields.updated_at,
        "known": known,
    });
    // Present only for a member who has one.
    if let Some(aid) = &fields.aid {
        member["aid"] = json!(aid);
    }
    Ok(member)
}

/// `WorldMemberProfile` of `agent_id` with its equipment; `known` says whether the member is in
/// the current agent list. `None` when the member has neither a profile nor a wallet and is unknown.
pub fn member_profile(conn: &Connection, agent_id: &str, known: bool) -> ApiResult<Option<Value>> {
    let stored = stored_member(conn, agent_id)?;
    if stored.is_none() && !known && !has_wallet(conn, agent_id)? {
        return Ok(None);
    }
    Ok(Some(member_json(conn, agent_id, &stored.unwrap_or_default(), known)?))
}

/// Every current member (`known_agents`, in that order, each with a default profile when it has no
/// row) plus uninstalled members that still have a profile or a wallet (`known: false`, by id), as
/// `WorldMemberProfile[]`. Members whose id breaks `validate::is_agent_id` are left out.
pub fn member_profiles(conn: &Connection, known_agents: &[String]) -> ApiResult<Vec<Value>> {
    let mut members = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Ids outside the world's rule (a custom member may carry any id) cannot be addressed by any
    // world route, so they are not listed; payroll never pays them either.
    for agent_id in known_agents.iter().filter(|id| validate::is_agent_id(id)) {
        if seen.insert(agent_id.as_str()) {
            let fields = stored_member(conn, agent_id)?.unwrap_or_default();
            members.push(member_json(conn, agent_id, &fields, true)?);
        }
    }
    let mut stmt = conn.prepare(
        "SELECT agent_id FROM member_profiles
         UNION SELECT substr(account, 8) FROM world_balances WHERE substr(account, 1, 7) = 'member:'
         ORDER BY 1",
    )?;
    let others: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for agent_id in others.iter().filter(|id| !seen.contains(id.as_str()) && validate::is_agent_id(id)) {
        let fields = stored_member(conn, agent_id)?.unwrap_or_default();
        members.push(member_json(conn, agent_id, &fields, false)?);
    }
    Ok(members)
}

/// `WORLD_PROFILE_UPDATED`.
pub fn world_event(world: &Value) -> Value {
    json!({ "type": "WORLD_PROFILE_UPDATED", "world": world })
}

/// `MEMBER_PROFILE_UPDATED`.
pub fn member_event(member: &Value) -> Value {
    json!({ "type": "MEMBER_PROFILE_UPDATED", "member": member })
}

pub fn member_not_found() -> ApiError {
    ApiError::not_found("成员不存在", Some("MEMBER_NOT_FOUND"))
}

fn revision_conflict() -> ApiError {
    ApiError::conflict("资料已被修改，请刷新后再改", Some("REVISION_CONFLICT"))
}

/// The request's `revision`: absent is `None`; anything but an integer is refused.
fn requested_revision(body: &Map<String, Value>, code: &'static str) -> ApiResult<Option<i64>> {
    match body.get("revision") {
        None => Ok(None),
        Some(value) => value.as_i64().map(Some).ok_or_else(|| ApiError::bad_request("revision 必须是整数", code)),
    }
}

fn text_field(value: &Value, label: &str, min: usize, max: usize, code: &'static str) -> ApiResult<String> {
    let Some(raw) = value.as_str() else {
        return Err(ApiError::bad_request(format!("{label}必须是文字"), code));
    };
    validate::clean_text(raw, min, max).map_err(|error| {
        let message = match error {
            TextError::TooShort => format!("{label}不能为空"),
            TextError::TooLong => format!("{label}最多 {max} 个字"),
            TextError::Forbidden => format!("{label}不能包含换行、控制字符或不可见字符"),
        };
        ApiError::bad_request(message, code)
    })
}

/// `PATCH /api/world/profile`: renames the world. `body` is the parsed `UpdateWorldProfileRequest`.
/// Returns the `WorldProfile` and whether it changed (only then the caller sends the event).
pub fn update_world(conn: &mut Connection, body: &Value) -> ApiResult<(Value, bool)> {
    let Some(body) = body.as_object() else {
        return Err(ApiError::bad_request("世界资料参数无效", INVALID_WORLD));
    };
    let name = match body.get("displayName") {
        Some(value) => text_field(value, "办公室名称", 1, validate::WORLD_NAME_MAX, INVALID_WORLD)?,
        None => return Err(ApiError::bad_request("缺少办公室名称", INVALID_WORLD)),
    };
    let expected = requested_revision(body, INVALID_WORLD)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (current, revision): (String, i64) =
        tx.query_row("SELECT display_name, revision FROM world_profile WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if expected.is_some_and(|expected| expected != revision) {
        return Err(revision_conflict());
    }
    let changed = current != name;
    if changed {
        tx.execute(
            "UPDATE world_profile SET display_name = ?, revision = revision + 1, updated_at = ? WHERE id = 1",
            params![name, util::now_ms()],
        )?;
    }
    let world = world_profile(&tx)?;
    tx.commit()?;
    Ok((world, changed))
}

/// `PATCH /api/world/members/{agentId}`: changes the fields present in `body` (the parsed
/// `UpdateMemberProfileRequest`) of `agent_id`; `displayName` or `characterKey` null restores the
/// default and `aid` null means none. `characterKey` must be the id of a character item of the built-in catalog. `pinnedBadge`
/// is a member milestone this member has reached, null takes it off. `known`: the member is in the current agent list. Returns
/// the `WorldMemberProfile` and whether it changed.
///
/// Order of the checks: the path id and every field (400), then whether the member exists (404),
/// then the revision (409), then whether the badge was reached (400).
pub fn update_member(conn: &mut Connection, agent_id: &str, body: &Value, known: bool) -> ApiResult<(Value, bool)> {
    let invalid = |message: &str| ApiError::bad_request(message, INVALID_MEMBER);
    if !validate::is_agent_id(agent_id) {
        return Err(invalid("成员 id 无效"));
    }
    let Some(body) = body.as_object() else {
        return Err(invalid("成员资料参数无效"));
    };
    let display_name = match body.get("displayName") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(text_field(value, "成员名字", 1, validate::MEMBER_NAME_MAX, INVALID_MEMBER)?)),
    };
    let character_key = match body.get("characterKey") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(key)) if validate::is_character_key(key) => Some(Some(key.clone())),
        Some(_) => return Err(invalid("人物形象不在目录里")),
    };
    let tone_preset = match body.get("tonePreset") {
        None => None,
        Some(Value::String(preset)) if validate::is_tone_preset(preset) => Some(preset.clone()),
        Some(_) => return Err(invalid("语气预设无效")),
    };
    let tone_text = body.get("toneText").map(|v| text_field(v, "语气补充", 0, validate::TONE_TEXT_MAX, INVALID_MEMBER)).transpose()?;
    let catchphrase = body.get("catchphrase").map(|v| text_field(v, "口头禅", 0, validate::CATCHPHRASE_MAX, INVALID_MEMBER)).transpose()?;
    let aid = match body.get("aid") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(aid)) if validate::is_member_aid(aid) => Some(Some(aid.clone())),
        Some(_) => return Err(invalid("辅具选项无效")),
    };
    let pinned_badge = match body.get("pinnedBadge") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(id)) if super::milestones::is_member_badge(id) => Some(Some(id.clone())),
        Some(_) => return Err(invalid("没有这枚徽章")),
    };
    let habit = body.get("habit").map(|v| text_field(v, "小习惯", 0, validate::HABIT_MAX, INVALID_MEMBER)).transpose()?;
    let expected = requested_revision(body, INVALID_MEMBER)?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stored = stored_member(&tx, agent_id)?;
    if stored.is_none() && !known && !has_wallet(&tx, agent_id)? {
        return Err(member_not_found());
    }
    let current = stored.clone().unwrap_or_default();
    if expected.is_some_and(|expected| expected != current.revision) {
        return Err(revision_conflict());
    }
    let mut next = current.clone();
    if let Some(value) = display_name {
        next.display_name = value;
    }
    if let Some(value) = character_key {
        next.character_key = value;
    }
    if let Some(value) = tone_preset {
        next.tone_preset = value;
    }
    if let Some(value) = tone_text {
        next.tone_text = value;
    }
    if let Some(value) = catchphrase {
        next.catchphrase = value;
    }
    if let Some(value) = aid {
        next.aid = value;
    }
    if let Some(value) = pinned_badge {
        if let Some(badge) = value.as_deref().filter(|_| value != current.pinned_badge)
            && !super::milestones::reached(&tx, badge, agent_id)?
        {
            return Err(invalid("这枚徽章还没有拿到"));
        }
        next.pinned_badge = value;
    }
    if let Some(value) = habit {
        next.habit = value;
    }
    let changed = !next.same_content(&current);
    if changed {
        let now = util::now_ms();
        next.revision = current.revision + 1;
        next.updated_at = Some(now);
        let fields = params![
            agent_id,
            next.display_name,
            next.character_key,
            next.tone_preset,
            next.tone_text,
            next.catchphrase,
            next.pinned_badge,
            next.habit,
            next.revision,
            now
        ];
        if stored.is_some() {
            tx.execute(
                "UPDATE member_profiles SET display_name = ?2, character_key = ?3, tone_preset = ?4, tone_text = ?5, catchphrase = ?6,
                 pinned_badge = ?7, habit = ?8, revision = ?9, updated_at = ?10 WHERE agent_id = ?1",
                fields,
            )?;
        } else {
            tx.execute(
                "INSERT INTO member_profiles (agent_id, display_name, character_key, tone_preset, tone_text, catchphrase, pinned_badge, habit, revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
                fields,
            )?;
        }
        if next.aid != current.aid {
            store_aid(&tx, agent_id, next.aid.as_deref(), now)?;
        }
    }
    let member = member_json(&tx, agent_id, &next, known)?;
    tx.commit()?;
    Ok((member, changed))
}

/// Raises `agent_id`'s revision by one and sets `updatedAt` to `now`, creating a default profile
/// row (revision 1) when there is none. For changes made outside this file that the profile's
/// revision must reflect, such as equipping or emptying a slot. Runs in the caller's transaction;
/// the caller checks first that the member exists.
pub fn bump_revision(conn: &Connection, agent_id: &str, now: i64) -> ApiResult<()> {
    conn.execute(
        "INSERT INTO member_profiles (agent_id, revision, created_at, updated_at) VALUES (?1, 1, ?2, ?2)
         ON CONFLICT(agent_id) DO UPDATE SET revision = revision + 1, updated_at = excluded.updated_at",
        params![agent_id, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use super::*;

    fn patch(conn: &mut Connection, agent: &str, body: Value, known: bool) -> ApiResult<(Value, bool)> {
        update_member(conn, agent, &body, known)
    }

    fn refused(result: ApiResult<(Value, bool)>) -> (u16, &'static str) {
        let error = result.expect_err("refused");
        (error.status.as_u16(), error.code.unwrap_or_default())
    }

    fn salary(conn: &Connection, agent: &str) {
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
             VALUES (?, 'salary', ?, 100, 90, 10, 'r', 't', 1, 0, 1, 1, 10)",
            params![format!("salary:r:{agent}"), agent],
        )
        .unwrap();
    }

    #[test]
    fn an_aid_is_stored_with_the_profile_and_is_in_no_prompt() {
        let mut conn = util::test_conn("world-profile-aid");
        let (plain, _) = patch(&mut conn, "codex", json!({ "displayName": "小码", "toneText": "温和" }), true).unwrap();
        assert!(plain.get("aid").is_none(), "nobody has one unless somebody chose it");
        let block = super::super::persona::block(&conn, "codex");
        for (i, aid) in validate::MEMBER_AIDS.into_iter().enumerate() {
            let (member, changed) = patch(&mut conn, "codex", json!({ "aid": aid }), true).unwrap();
            assert_eq!((member["aid"].as_str(), changed, member["revision"].as_i64()), (Some(aid), true, Some(2 + i as i64)));
            assert_eq!(super::super::persona::block(&conn, "codex"), block, "{aid} changes no prompt");
        }
        let last = validate::MEMBER_AIDS[validate::MEMBER_AIDS.len() - 1];
        assert!(!patch(&mut conn, "codex", json!({ "aid": last }), true).unwrap().1, "the same one again changes nothing");
        assert_eq!(member_profiles(&conn, &["codex".into(), "claude".into()]).unwrap()[0]["aid"], last);
        assert!(member_profile(&conn, "claude", true).unwrap().unwrap().get("aid").is_none(), "only this member's");
        for bad in [json!("wings"), json!(""), json!(1), json!([])] {
            assert_eq!(refused(patch(&mut conn, "codex", json!({ "aid": bad }), true)), (400, "INVALID_MEMBER_PROFILE"));
        }
        // Other changes keep it; a stored word this version does not know counts as none.
        assert_eq!(patch(&mut conn, "codex", json!({ "catchphrase": "好嘞" }), true).unwrap().0["aid"], last);
        conn.execute("UPDATE app_settings SET value_json = '\"rocket\"' WHERE key = ?", [aid_key("codex")]).unwrap();
        assert!(member_profile(&conn, "codex", true).unwrap().unwrap().get("aid").is_none());
        patch(&mut conn, "codex", json!({ "aid": last }), true).unwrap();
        let (none, changed) = patch(&mut conn, "codex", json!({ "aid": null }), true).unwrap();
        assert!(changed && none.get("aid").is_none());
        let rows: i64 = conn.query_row("SELECT COUNT(*) FROM app_settings WHERE key LIKE 'world_member_aid:%'", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);
        // The first choice of a member never edited creates the profile like any other field.
        assert_eq!(patch(&mut conn, "claude", json!({ "aid": "cane" }), true).unwrap().0["revision"], 1);
    }

    #[test]
    fn a_new_world_has_the_migrated_defaults() {
        let conn = util::test_conn("world-profile-defaults");
        let world = world_profile(&conn).unwrap();
        assert_eq!(world["displayName"], "我的办公室");
        assert_eq!(world["revision"], 1);
        assert!(world["updatedAt"].as_i64().unwrap() > 0);
        assert_eq!(world["economyStartedAt"], world["updatedAt"]);
    }

    #[test]
    fn renaming_the_world_raises_the_revision_only_when_the_name_changes() {
        let mut conn = util::test_conn("world-profile-rename");
        let before = world_profile(&conn).unwrap();
        let (world, changed) = update_world(&mut conn, &json!({ "displayName": "  小队基地 " })).unwrap();
        assert!(changed);
        assert_eq!((world["displayName"].as_str(), world["revision"].as_i64()), (Some("小队基地"), Some(2)), "stored trimmed");
        assert!(world["updatedAt"].as_i64() >= before["updatedAt"].as_i64());
        assert_eq!(world["economyStartedAt"], before["economyStartedAt"], "renaming never moves the payroll start");
        assert_eq!(world_profile(&conn).unwrap(), world);

        // The same name (after trimming), with or without the current revision: no change at all.
        for body in [json!({ "displayName": "小队基地" }), json!({ "displayName": "\t小队基地\n", "revision": 2 })] {
            let (same, changed) = update_world(&mut conn, &body).unwrap();
            assert!(!changed, "{body}");
            assert_eq!(same, world, "revision and updatedAt stay");
        }

        // A stale revision is a conflict even when nothing would change; nothing is written.
        for body in [json!({ "displayName": "别的名字", "revision": 1 }), json!({ "displayName": "小队基地", "revision": 3 })] {
            assert_eq!(refused(update_world(&mut conn, &body)), (409, "REVISION_CONFLICT"), "{body}");
        }
        assert_eq!(world_profile(&conn).unwrap(), world);

        // The current revision: changes and raises it.
        let (renamed, changed) = update_world(&mut conn, &json!({ "displayName": "新家", "revision": 2 })).unwrap();
        assert!(changed);
        assert_eq!((renamed["displayName"].as_str(), renamed["revision"].as_i64()), (Some("新家"), Some(3)));
        assert!(conn.is_autocommit());
    }

    #[test]
    fn invalid_world_names_are_refused_and_change_nothing() {
        let mut conn = util::test_conn("world-profile-invalid");
        let before = world_profile(&conn).unwrap();
        let at_limit = "办".repeat(validate::WORLD_NAME_MAX);
        for body in [
            json!({}),
            json!([]),
            json!("name"),
            json!({ "displayName": null }),
            json!({ "displayName": 5 }),
            json!({ "displayName": "" }),
            json!({ "displayName": " \u{3000} " }),
            json!({ "displayName": format!("{at_limit}办") }),
            json!({ "displayName": "a\nb" }),
            json!({ "displayName": "a\u{202e}b" }),
            json!({ "displayName": "a\u{200b}b" }),
            json!({ "displayName": "ok", "revision": "1" }),
            json!({ "displayName": "ok", "revision": 1.5 }),
            json!({ "displayName": "ok", "revision": null }),
        ] {
            assert_eq!(refused(update_world(&mut conn, &body)), (400, "INVALID_WORLD_PROFILE"), "{body}");
        }
        assert_eq!(world_profile(&conn).unwrap(), before);
        let (world, changed) = update_world(&mut conn, &json!({ "displayName": format!(" {at_limit} ") })).unwrap();
        assert!(changed && world["displayName"] == at_limit.as_str(), "exactly 24 characters fit");
    }

    #[test]
    fn a_member_without_a_row_has_the_default_profile() {
        let conn = util::test_conn("member-profile-default");
        let member = member_profile(&conn, "codex", true).unwrap().unwrap();
        assert_eq!(
            member,
            json!({
                "agentId": "codex", "displayName": null, "characterKey": null, "tonePreset": "default", "toneText": "",
                "catchphrase": "", "pinnedBadge": null, "habit": "", "equipment": {}, "revision": 0, "updatedAt": null, "known": true,
            })
        );
        assert_eq!(member_profile(&conn, "ghost", false).unwrap(), None, "unknown, no profile, no wallet");
        assert_eq!(stored_member(&conn, "codex").unwrap(), None);
    }

    #[test]
    fn editing_a_member_changes_only_the_fields_present() {
        let mut conn = util::test_conn("member-profile-edit");
        let (member, changed) = patch(
            &mut conn,
            "codex",
            json!({ "displayName": " 小码 ", "tonePreset": "warm", "toneText": " 说话温和 ", "catchphrase": "搞定！", "extra": 1 }),
            true,
        )
        .unwrap();
        assert!(changed);
        assert_eq!(member["displayName"], "小码");
        assert_eq!(member["tonePreset"], "warm");
        assert_eq!(member["toneText"], "说话温和");
        assert_eq!(member["catchphrase"], "搞定！");
        assert_eq!(member["characterKey"], Value::Null);
        assert_eq!((member["revision"].as_i64(), member["known"].as_bool()), (Some(1), Some(true)));
        let first_update = member["updatedAt"].as_i64().unwrap();
        assert!(first_update > 0);
        assert_eq!(member_profile(&conn, "codex", true).unwrap().unwrap(), member);

        let (member, changed) = patch(&mut conn, "codex", json!({ "characterKey": "character.female-b" }), true).unwrap();
        assert!(changed);
        assert_eq!((member["characterKey"].as_str(), member["displayName"].as_str()), (Some("character.female-b"), Some("小码")));
        assert_eq!(member["revision"], 2);

        // Null restores the default of displayName and characterKey; empty texts are allowed.
        let (member, changed) =
            patch(&mut conn, "codex", json!({ "displayName": null, "characterKey": null, "toneText": "  ", "catchphrase": "" }), true)
                .unwrap();
        assert!(changed);
        assert_eq!((member["displayName"].clone(), member["characterKey"].clone()), (Value::Null, Value::Null));
        assert_eq!(
            (member["toneText"].as_str(), member["catchphrase"].as_str(), member["tonePreset"].as_str()),
            (Some(""), Some(""), Some("warm"))
        );
        assert_eq!(member["revision"], 3);

        // Back to every default: still a change, the row stays and keeps counting.
        let (member, changed) = patch(&mut conn, "codex", json!({ "tonePreset": "default" }), true).unwrap();
        assert!(changed);
        assert_eq!(member["revision"], 4);
        let stored = stored_member(&conn, "codex").unwrap().unwrap();
        assert!(stored.same_content(&MemberFields::default()) && stored.revision == 4);
    }

    #[test]
    fn a_member_wears_only_a_badge_it_has_reached() {
        let mut conn = util::test_conn("member-profile-badge");
        let reach = |conn: &Connection, id: &str, agent: &str| {
            conn.execute("INSERT INTO world_milestones (milestone_id, agent_id, achieved_at, backfilled) VALUES (?, ?, 1, 0)", [id, agent])
                .unwrap();
        };
        reach(&conn, "member-delivery-1", "codex");
        // A company milestone never carries a member; one that did would still be no badge of theirs.
        reach(&conn, "delivery-1", "codex");
        reach(&conn, "member-clean-1", "claude");
        // Not a badge of a member at all, not this member's, and values of the wrong kind.
        for badge in [json!("delivery-1"), json!("member-clean-1"), json!("no-such-badge"), json!(""), json!(1)] {
            assert_eq!(
                refused(patch(&mut conn, "codex", json!({ "pinnedBadge": badge.clone() }), true)),
                (400, "INVALID_MEMBER_PROFILE"),
                "{badge}"
            );
        }
        assert_eq!(stored_member(&conn, "codex").unwrap(), None, "a refusal writes nothing");

        let (member, changed) = patch(&mut conn, "codex", json!({ "pinnedBadge": "member-delivery-1" }), true).unwrap();
        assert!(changed);
        assert_eq!((member["pinnedBadge"].as_str(), member["revision"].as_i64()), (Some("member-delivery-1"), Some(1)));
        let (_, changed) = patch(&mut conn, "codex", json!({ "pinnedBadge": "member-delivery-1" }), true).unwrap();
        assert!(!changed, "the same badge again");
        let (member, _) = patch(&mut conn, "codex", json!({ "catchphrase": "好嘞" }), true).unwrap();
        assert_eq!(member["pinnedBadge"], "member-delivery-1", "another edit keeps it");
        assert_eq!(member_profile(&conn, "codex", true).unwrap().unwrap()["pinnedBadge"], "member-delivery-1", "read back from the file");
        let (member, changed) = patch(&mut conn, "codex", json!({ "pinnedBadge": null }), true).unwrap();
        assert!(changed && member["pinnedBadge"].is_null());
        assert!(member_profile(&conn, "codex", true).unwrap().unwrap()["pinnedBadge"].is_null(), "taken off in the file too");
    }

    #[test]
    fn the_habit_is_kept_like_the_other_texts_and_stays_out_of_the_prompt() {
        let mut conn = util::test_conn("member-profile-habit");
        let (member, changed) = patch(&mut conn, "codex", json!({ "habit": " 咖啡控 " }), true).unwrap();
        assert!(changed);
        assert_eq!((member["habit"].as_str(), member["revision"].as_i64()), (Some("咖啡控"), Some(1)), "stored trimmed");
        assert_eq!(super::super::persona::block(&conn, "codex"), "", "a habit alone says nothing in the prompt");
        // An existing row: the habit changes alone, other edits keep it, the same text is no change.
        let (member, _) = patch(&mut conn, "codex", json!({ "catchphrase": "好嘞" }), true).unwrap();
        assert_eq!((member["habit"].as_str(), member["catchphrase"].as_str()), (Some("咖啡控"), Some("好嘞")));
        assert!(!patch(&mut conn, "codex", json!({ "habit": "咖啡控" }), true).unwrap().1);
        let (member, changed) = patch(&mut conn, "codex", json!({ "habit": "串门王" }), true).unwrap();
        assert!(changed && member["habit"] == "串门王" && member["catchphrase"] == "好嘞");
        assert_eq!(member_profile(&conn, "codex", true).unwrap().unwrap(), member);
        let long = "习".repeat(validate::HABIT_MAX + 1);
        for value in [json!(null), json!(3), json!(long), json!("咖\n啡"), json!("咖\u{202e}啡")] {
            assert_eq!(refused(patch(&mut conn, "codex", json!({ "habit": value }), true)), (400, "INVALID_MEMBER_PROFILE"));
        }
        let (member, changed) = patch(&mut conn, "codex", json!({ "habit": "" }), true).unwrap();
        assert!(changed && member["habit"] == "", "emptied: back to the default habit");
    }

    #[test]
    fn a_request_that_changes_nothing_keeps_the_revision() {
        let mut conn = util::test_conn("member-profile-noop");
        // A member never edited: an empty body or the defaults write no row.
        for body in [
            json!({}),
            json!({ "displayName": null, "tonePreset": "default", "toneText": " ", "catchphrase": "" }),
            json!({ "revision": 0 }),
        ] {
            let (member, changed) = patch(&mut conn, "codex", body.clone(), true).unwrap();
            assert!(!changed, "{body}");
            assert_eq!((member["revision"].as_i64(), member["updatedAt"].clone()), (Some(0), Value::Null));
        }
        assert_eq!(stored_member(&conn, "codex").unwrap(), None);

        let (member, _) = patch(&mut conn, "codex", json!({ "catchphrase": "好嘞" }), true).unwrap();
        for body in [json!({ "catchphrase": " 好嘞 " }), json!({ "catchphrase": "好嘞", "revision": 1 }), json!({})] {
            let (same, changed) = patch(&mut conn, "codex", body.clone(), true).unwrap();
            assert!(!changed, "{body}");
            assert_eq!(same, member, "revision and updatedAt stay: {body}");
        }
    }

    #[test]
    fn a_stale_revision_is_a_conflict_and_writes_nothing() {
        let mut conn = util::test_conn("member-profile-revision");
        assert_eq!(refused(patch(&mut conn, "codex", json!({ "catchphrase": "a", "revision": 1 }), true)), (409, "REVISION_CONFLICT"));
        assert_eq!(stored_member(&conn, "codex").unwrap(), None);
        let (member, _) = patch(&mut conn, "codex", json!({ "catchphrase": "a", "revision": 0 }), true).unwrap();
        assert_eq!(member["revision"], 1);
        for revision in [0, 2, -1] {
            let body = json!({ "catchphrase": "b", "revision": revision });
            assert_eq!(refused(patch(&mut conn, "codex", body, true)), (409, "REVISION_CONFLICT"), "{revision}");
        }
        // Even a request that would change nothing.
        assert_eq!(refused(patch(&mut conn, "codex", json!({ "revision": 5 }), true)), (409, "REVISION_CONFLICT"));
        assert_eq!(member_profile(&conn, "codex", true).unwrap().unwrap(), member);
        let (member, changed) = patch(&mut conn, "codex", json!({ "catchphrase": "b", "revision": 1 }), true).unwrap();
        assert!(changed && member["revision"] == 2);
        assert!(conn.is_autocommit());
    }

    #[test]
    fn every_member_field_rule_is_checked_before_anything_is_written() {
        let mut conn = util::test_conn("member-profile-invalid");
        let name_at = "名".repeat(validate::MEMBER_NAME_MAX);
        let tone_at = "语".repeat(validate::TONE_TEXT_MAX);
        let phrase_at = "嘿".repeat(validate::CATCHPHRASE_MAX);
        let invalid = [
            json!([]),
            json!(null),
            json!({ "displayName": "" }),
            json!({ "displayName": "   " }),
            json!({ "displayName": format!("{name_at}名") }),
            json!({ "displayName": "a\tb" }),
            json!({ "displayName": "a\u{2066}b" }),
            json!({ "displayName": 1 }),
            json!({ "toneText": format!("{tone_at}语") }),
            json!({ "toneText": "第一行\n第二行" }),
            json!({ "toneText": "a\u{feff}b" }),
            json!({ "toneText": null }),
            json!({ "catchphrase": format!("{phrase_at}嘿") }),
            json!({ "catchphrase": "a\u{2028}b" }),
            json!({ "catchphrase": "a\u{0}b" }),
            json!({ "catchphrase": false }),
            json!({ "tonePreset": "angry" }),
            json!({ "tonePreset": "Warm" }),
            json!({ "tonePreset": " warm" }),
            json!({ "tonePreset": null }),
            json!({ "tonePreset": 1 }),
            json!({ "characterKey": "character.Male-a" }),
            json!({ "characterKey": "character.male-z" }),
            json!({ "characterKey": "apparel.top.shirt-red" }),
            json!({ "characterKey": ["character.male-a"] }),
            json!({ "characterKey": { "id": "character.male-a" } }),
            json!({ "displayName": "a\u{200d}b" }),
            json!({ "displayName": "\u{200d}😀" }),
            json!({ "characterKey": "furniture.desk" }),
            json!({ "characterKey": "../character.male-a" }),
            json!({ "characterKey": "" }),
            json!({ "characterKey": 3 }),
            json!({ "revision": "0" }),
            // One bad field spoils the whole request.
            json!({ "displayName": "好名字", "catchphrase": format!("{phrase_at}嘿") }),
        ];
        for body in invalid {
            assert_eq!(refused(patch(&mut conn, "codex", body.clone(), true)), (400, "INVALID_MEMBER_PROFILE"), "{body}");
        }
        assert_eq!(stored_member(&conn, "codex").unwrap(), None, "nothing was written");
        let (member, changed) =
            patch(&mut conn, "codex", json!({ "displayName": name_at, "toneText": tone_at, "catchphrase": phrase_at }), true).unwrap();
        assert!(changed && member["revision"] == 1, "exactly at every limit is accepted");
        for preset in validate::TONE_PRESETS {
            patch(&mut conn, "codex", json!({ "tonePreset": preset }), true).unwrap();
        }
    }

    #[test]
    fn every_character_of_the_catalog_can_be_chosen_and_reset() {
        let mut conn = util::test_conn("member-profile-characters");
        let items = super::super::catalog::catalog()["items"].as_array().cloned().unwrap();
        let characters: Vec<String> =
            items.iter().filter(|i| i["category"] == "character").map(|i| i["id"].as_str().unwrap().to_string()).collect();
        assert_eq!(characters.len(), 16);
        for (n, id) in characters.iter().enumerate() {
            let (member, changed) = patch(&mut conn, "codex", json!({ "characterKey": id }), true).unwrap();
            assert!(changed, "{id}");
            assert_eq!((member["characterKey"].as_str(), member["revision"].as_i64()), (Some(id.as_str()), Some(n as i64 + 1)));
        }
        let (member, changed) = patch(&mut conn, "codex", json!({ "characterKey": null }), true).unwrap();
        assert!(changed && member["characterKey"].is_null());
        // A character's asset key is not a characterKey.
        for item in items.iter().filter(|i| i["category"] == "character" && i["assetKey"] != i["id"]) {
            let body = json!({ "characterKey": item["assetKey"] });
            assert_eq!(refused(patch(&mut conn, "codex", body.clone(), true)), (400, "INVALID_MEMBER_PROFILE"), "{body}");
        }
    }

    #[test]
    fn texts_are_trimmed_like_session_titles_and_joined_emoji_are_kept() {
        let mut conn = util::test_conn("member-profile-texts");
        let (member, changed) = patch(
            &mut conn,
            "codex",
            json!({ "displayName": "\u{feff}小码👨\u{200d}💻\u{3000}", "toneText": "\u{2028}说话温和\u{feff}", "catchphrase": "🏳\u{fe0f}\u{200d}🌈" }),
            true,
        )
        .unwrap();
        assert!(changed);
        assert_eq!(member["displayName"], "小码👨\u{200d}💻");
        assert_eq!(member["toneText"], "说话温和");
        assert_eq!(member["catchphrase"], "🏳\u{fe0f}\u{200d}🌈");
        // U+0085 is not trimmed (JavaScript trim) and is a control character.
        assert_eq!(refused(patch(&mut conn, "codex", json!({ "catchphrase": "好\u{85}" }), true)), (400, "INVALID_MEMBER_PROFILE"));
        let (world, changed) = update_world(&mut conn, &json!({ "displayName": "\u{feff}总部👩\u{1f3fd}\u{200d}💻" })).unwrap();
        assert!(changed && world["displayName"] == "总部👩\u{1f3fd}\u{200d}💻");
        assert_eq!(refused(update_world(&mut conn, &json!({ "displayName": "总部\u{200d}" }))), (400, "INVALID_WORLD_PROFILE"));
    }

    #[test]
    fn unknown_members_and_malformed_ids() {
        let mut conn = util::test_conn("member-profile-unknown");
        assert_eq!(refused(patch(&mut conn, "ghost", json!({ "catchphrase": "a" }), false)), (404, "MEMBER_NOT_FOUND"));
        assert_eq!(refused(patch(&mut conn, "ghost", json!({}), false)), (404, "MEMBER_NOT_FOUND"));
        // The fields are checked before the member: a bad request is 400 whoever it names.
        assert_eq!(refused(patch(&mut conn, "ghost", json!({ "tonePreset": "x" }), false)), (400, "INVALID_MEMBER_PROFILE"));
        for id in ["", "a b", "中文", &"a".repeat(129)] {
            assert_eq!(refused(patch(&mut conn, id, json!({}), true)), (400, "INVALID_MEMBER_PROFILE"), "{id:?}");
        }
        assert_eq!(member_profiles(&conn, &[]).unwrap(), Vec::<Value>::new());

        // An uninstalled member with a wallet only (no profile) can still be edited.
        salary(&conn, "retired-bot");
        let (member, changed) = patch(&mut conn, "retired-bot", json!({ "displayName": "老员工" }), false).unwrap();
        assert!(changed && member["known"] == false && member["revision"] == 1);
    }

    #[test]
    fn the_member_list_adds_uninstalled_members_with_a_profile_or_a_wallet() {
        let mut conn = util::test_conn("member-profile-list");
        patch(&mut conn, "codex", json!({ "catchphrase": "在" }), true).unwrap();
        patch(&mut conn, "zeta-removed", json!({ "displayName": "走了" }), true).unwrap();
        salary(&conn, "alpha-paid");
        salary(&conn, "codex");
        let known = vec!["claude".to_string(), "codex".to_string(), "claude".to_string()];
        let members = member_profiles(&conn, &known).unwrap();
        let summary: Vec<(String, bool, i64)> = members
            .iter()
            .map(|m| (m["agentId"].as_str().unwrap().to_string(), m["known"].as_bool().unwrap(), m["revision"].as_i64().unwrap()))
            .collect();
        assert_eq!(
            summary,
            vec![("claude".into(), true, 0), ("codex".into(), true, 1), ("alpha-paid".into(), false, 0), ("zeta-removed".into(), false, 1),],
            "current members first in their order, once each; then the others by id"
        );
        assert_eq!(members[1]["catchphrase"], "在");
        assert_eq!(members[3]["displayName"], "走了");
        assert_eq!(member_profile(&conn, "alpha-paid", false).unwrap().unwrap(), members[2]);
        assert_eq!(member_profile(&conn, "zeta-removed", false).unwrap().unwrap(), members[3]);
    }

    #[test]
    fn members_whose_id_breaks_the_world_rule_are_not_listed() {
        let conn = util::test_conn("member-profile-bad-id");
        // A wallet row for such an id can only come from an older build or a hand edit.
        conn.execute("INSERT INTO world_balances (account, balance) VALUES ('member:my agent/代码', 90)", []).unwrap();
        let members = member_profiles(&conn, &["codex".to_string(), "my agent/代码".to_string()]).unwrap();
        let ids: Vec<&str> = members.iter().map(|m| m["agentId"].as_str().unwrap()).collect();
        assert_eq!(ids, ["codex"]);
    }

    #[test]
    fn equipped_items_appear_in_the_profile() {
        let conn = util::test_conn("member-profile-equipment");
        // The built-in catalog has no item yet, so a slot whose item it lacks is left out.
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct)
             VALUES ('salary:r:t', 'salary', 'codex', 300, 270, 30, 'r', 't', 3, 0, 3, 1, 10)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
             VALUES ('purchase:p1', 'purchase', 'codex', 100, -100, 0, 'apparel.top.unknown', '{}', 2)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO world_owned_items VALUES ('own_0000000000000001', 'apparel.top.unknown', 'member:codex', 2, 2)", [])
            .unwrap();
        conn.execute("INSERT INTO member_equipment VALUES ('codex', 'top', 'own_0000000000000001', 3)", []).unwrap();
        let member = member_profile(&conn, "codex", true).unwrap().unwrap();
        assert_eq!(member["equipment"], json!({}));
        let listed = equipment(&conn, "codex").unwrap();
        assert!(listed.is_empty());
        for item in super::super::catalog::catalog()["items"].as_array().cloned().unwrap_or_default() {
            assert!(item["assetKey"].is_string(), "every catalog item has an assetKey for the equipment entry");
        }
    }

    #[test]
    fn bumping_the_revision_creates_or_raises_it() {
        let mut conn = util::test_conn("member-profile-bump");
        bump_revision(&conn, "codex", 10).unwrap();
        let stored = stored_member(&conn, "codex").unwrap().unwrap();
        assert!(stored.same_content(&MemberFields::default()));
        assert_eq!((stored.revision, stored.updated_at), (1, Some(10)));
        patch(&mut conn, "codex", json!({ "catchphrase": "x" }), true).unwrap();
        bump_revision(&conn, "codex", 20).unwrap();
        let stored = stored_member(&conn, "codex").unwrap().unwrap();
        assert_eq!((stored.revision, stored.updated_at, stored.catchphrase.as_str()), (3, Some(20), "x"));
    }

    #[test]
    fn events_carry_the_whole_profile() {
        let world = json!({ "displayName": "x", "revision": 2, "updatedAt": 1, "economyStartedAt": 1 });
        assert_eq!(world_event(&world), json!({ "type": "WORLD_PROFILE_UPDATED", "world": world }));
        let member = json!({ "agentId": "codex" });
        assert_eq!(member_event(&member), json!({ "type": "MEMBER_PROFILE_UPDATED", "member": member }));
        assert_eq!(member_not_found().status, StatusCode::NOT_FOUND);
    }
}
