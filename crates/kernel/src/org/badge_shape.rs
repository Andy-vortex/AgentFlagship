//! The number of the shape on each position's badge. The user is colour-blind, so a position is told
//! by its shape: no two positions of an organization ever have the same number. Looks only; it says
//! nothing about what a member may do.
//!
//! A preset has the number of its place in `PRESET_IDS`, whoever else is there. A position the user
//! made gets the lowest free number from `OWN_FIRST` on and keeps it while it exists, whatever is
//! renamed, moved, added or deleted around it; the number of a deleted one is free again. There are as
//! many numbers as an organization may have positions, so they never run out; what each one looks like
//! is the interface's table (packages/ui/src/org/badgeShapes.ts).
//!
//! Kept as one `app_settings` row, written with the save that changes it (`store::replace`). Where
//! there is none yet (an organization saved before this existed), `assign` gives the same answer on
//! every read, and the next save starts from that answer and writes it down.
//! `packages/shared/src/org.ts` has the same rule for a draft that is not saved yet;
//! `badge_shape_cases.json` holds the two together.

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::model::{POSITIONS, PRESET_IDS};
use crate::util;

pub const SETTINGS_KEY: &str = "org:badge-shapes:v1";
/// The first number of the user's own positions, after those of the presets.
pub const OWN_FIRST: i64 = PRESET_IDS.len() as i64;
/// One past the last number.
pub const END: i64 = OWN_FIRST + POSITIONS.1 as i64;

/// Position id to number.
pub type Shapes = BTreeMap<String, i64>;

/// A number for every position of `ids`, in their order: what `kept` says where it can be so.
pub fn assign<'a>(kept: &Shapes, ids: impl Iterator<Item = &'a str> + Clone) -> Shapes {
    let mut shapes = Shapes::new();
    let mut taken = HashSet::new();
    for id in ids.clone() {
        if let Some(place) = PRESET_IDS.iter().position(|preset| *preset == id) {
            shapes.insert(id.into(), place as i64);
        } else if let Some(&number) = kept.get(id)
            && (OWN_FIRST..END).contains(&number)
            && taken.insert(number)
        {
            shapes.insert(id.into(), number);
        }
    }
    let mut free = (OWN_FIRST..).filter(|number| !taken.contains(number));
    for id in ids {
        if !shapes.contains_key(id) {
            shapes.insert(id.into(), free.next().expect("without end"));
        }
    }
    shapes
}

/// What is written down; anything in the row that is no number for a position counts as not there.
pub fn stored(conn: &Connection) -> rusqlite::Result<Shapes> {
    let text: Option<String> =
        conn.query_row("SELECT value_json FROM app_settings WHERE key = ?1", [SETTINGS_KEY], |r| r.get(0)).optional()?;
    let Some(Value::Object(row)) = text.and_then(|text| serde_json::from_str(&text).ok()) else {
        return Ok(Shapes::new());
    };
    Ok(row.into_iter().filter_map(|(id, number)| Some((id, number.as_i64()?))).collect())
}

pub fn write(conn: &Connection, shapes: &Shapes) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
        params![SETTINGS_KEY, serde_json::to_string(shapes).expect("plain data"), util::now_ms()],
    )?;
    Ok(())
}
