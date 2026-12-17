//! Project memories (queries-memory.ts) and consent for other tools' config files (consent-store.ts).

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};

use super::{int, number, text};
use crate::error::ApiResult;
use crate::util;

// ---------------------------------------------------------------------------------------------
// Project memories

fn map_memory(row: &Row) -> Value {
    let category = text(row, "category");
    let category =
        if ["preference", "architecture", "pitfall", "experience"].contains(&category.as_str()) { category } else { "experience".into() };
    json!({
        "id": text(row, "id"),
        "workspacePath": text(row, "workspace_path"),
        "ruleSummary": text(row, "rule_summary"),
        "category": category,
        "pinned": int(row, "pinned", 0) != 0,
        "updatedAt": number(row, "updated_at", 0),
    })
}

pub fn list_memories(conn: &Connection, workspace: Option<&str>) -> ApiResult<Vec<Value>> {
    let rows = match workspace {
        Some(w) => {
            let mut stmt =
                conn.prepare_cached("SELECT * FROM project_memories WHERE workspace_path = ? ORDER BY pinned DESC, updated_at DESC")?;
            stmt.query_map([w], |row| Ok(map_memory(row)))?.collect::<Result<Vec<_>, _>>()?
        }
        None => {
            let mut stmt = conn.prepare_cached("SELECT * FROM project_memories ORDER BY pinned DESC, updated_at DESC")?;
            stmt.query_map([], |row| Ok(map_memory(row)))?.collect::<Result<Vec<_>, _>>()?
        }
    };
    Ok(rows)
}

pub fn get_memory(conn: &Connection, id: &str) -> ApiResult<Option<Value>> {
    let mut stmt = conn.prepare_cached("SELECT * FROM project_memories WHERE id = ?")?;
    Ok(stmt.query_row([id], |row| Ok(map_memory(row))).optional()?)
}

/// `normalizeMemoryKey`: lower case without spaces and common punctuation.
fn memory_key(text: &str) -> String {
    text.trim().to_lowercase().chars().filter(|c| !c.is_whitespace() && !",，。、；;：:！!？?`'\"()（）".contains(*c)).collect()
}

pub struct MemoryInput {
    pub id: Option<String>,
    pub workspace_path: String,
    pub rule_summary: String,
    pub category: Option<String>,
    pub pinned: Option<bool>,
}

/// `upsertMemory` / `addMemory`, including the near-duplicate merge among the 12 newest.
pub fn upsert_memory(conn: &Connection, input: MemoryInput) -> ApiResult<Value> {
    let existing = match &input.id {
        Some(id) => get_memory(conn, id)?,
        None => None,
    };
    let now = util::now_ms();
    if let Some(existing) = existing {
        let summary = Some(input.rule_summary.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| existing["ruleSummary"].as_str().unwrap_or_default().to_string());
        let category = input.category.unwrap_or_else(|| existing["category"].as_str().unwrap_or("experience").to_string());
        let pinned = input.pinned.unwrap_or(existing["pinned"].as_bool().unwrap_or(false));
        let id = existing["id"].as_str().unwrap_or_default().to_string();
        conn.execute(
            "UPDATE project_memories SET rule_summary = ?, category = ?, pinned = ?, updated_at = ? WHERE id = ?",
            params![summary, category, i64::from(pinned), now, id],
        )?;
        return Ok(
            json!({ "id": id, "workspacePath": existing["workspacePath"], "ruleSummary": summary, "category": category, "pinned": pinned, "updatedAt": now }),
        );
    }
    let trimmed = input.rule_summary.trim().to_string();
    let key = memory_key(&trimmed);
    if !key.is_empty() {
        let recent = list_memories(conn, Some(&input.workspace_path))?;
        if let Some(duplicate) = recent.iter().take(12).find(|m| memory_key(m["ruleSummary"].as_str().unwrap_or_default()) == key) {
            return upsert_memory(
                conn,
                MemoryInput {
                    id: duplicate["id"].as_str().map(str::to_string),
                    workspace_path: input.workspace_path,
                    rule_summary: trimmed,
                    category: input.category.or_else(|| duplicate["category"].as_str().map(str::to_string)),
                    pinned: input.pinned.or(duplicate["pinned"].as_bool()),
                },
            );
        }
    }
    let id = format!("mem_{}", util::uuid_prefix(8));
    let category = input.category.unwrap_or_else(|| "experience".into());
    let pinned = input.pinned.unwrap_or(false);
    conn.execute(
        "INSERT INTO project_memories (id, workspace_path, rule_summary, category, pinned, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
        params![id, input.workspace_path, trimmed, category, i64::from(pinned), now],
    )?;
    Ok(
        json!({ "id": id, "workspacePath": input.workspace_path, "ruleSummary": trimmed, "category": category, "pinned": pinned, "updatedAt": now }),
    )
}

pub fn delete_memory(conn: &Connection, id: &str) -> ApiResult<bool> {
    Ok(conn.execute("DELETE FROM project_memories WHERE id = ?", [id])? > 0)
}

// ---------------------------------------------------------------------------------------------
// Consent for other tools' config files

pub fn source_grants(conn: &Connection) -> ApiResult<Vec<(String, i64)>> {
    let mut stmt = conn.prepare_cached("SELECT source_id, granted_at FROM external_source_consents")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn set_source_granted(conn: &Connection, id: &str, granted: bool) -> ApiResult<()> {
    if granted {
        conn.execute(
            "INSERT INTO external_source_consents (source_id, granted_at) VALUES (?, ?) ON CONFLICT(source_id) DO NOTHING",
            params![id, util::now_ms()],
        )?;
    } else {
        conn.execute("DELETE FROM external_source_consents WHERE source_id = ?", [id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_keys_ignore_case_space_and_punctuation() {
        assert_eq!(memory_key(" Use pnpm，不要 npm! "), "usepnpm不要npm");
    }
}
