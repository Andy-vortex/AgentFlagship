use std::collections::{BTreeMap, HashSet};

use axum::http::StatusCode;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::badge_shape::{END, OWN_FIRST, SETTINGS_KEY, Shapes, assign, stored};
use super::model::{Draft, POSITIONS};
use super::routes::{ENFORCEABLE, bring_in};
use super::store::{self, Org, OrgError, load};
use super::transfer::export;
use crate::db;
use crate::orchestrator::exit_confirm::test_state;
use crate::server::Shared;

fn own(n: usize) -> String {
    format!("pos_{n:016x}")
}

fn database() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    db::run_migrations(&conn, db::MIGRATIONS).unwrap();
    conn
}

/// Saves the organization with these positions, in this order.
fn save(conn: &mut Connection, ids: &[String]) -> Org {
    let now = load(conn).unwrap();
    let mut draft = serde_json::to_value(&now.draft).unwrap();
    let like = draft["positions"][0].clone();
    draft["positions"] = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let mut position = like.clone();
            (position["id"], position["name"], position["sortOrder"]) = (json!(id), json!(format!("{i}号")), json!(i));
            position
        })
        .collect();
    let draft: Draft = serde_json::from_value(draft).unwrap();
    store::replace(conn, now.revision, draft, |_, _| Ok(())).unwrap().0
}

fn row(conn: &Connection) -> Option<Value> {
    let text = conn.query_row("SELECT value_json FROM app_settings WHERE key = ?1", [SETTINGS_KEY], |r| r.get::<_, String>(0)).ok()?;
    Some(serde_json::from_str(&text).unwrap())
}

// The rule itself, with the cases the interface's copy (packages/shared/src/org.ts) is held to.
#[test]
fn the_numbers_follow_the_shared_cases() {
    let file: Value = serde_json::from_str(include_str!("badge_shape_cases.json")).unwrap();
    let cases = file["cases"].as_array().unwrap();
    assert!(cases.len() >= 7);
    for case in cases {
        let map = |key: &str| serde_json::from_value::<BTreeMap<String, i64>>(case[key].clone()).unwrap();
        let ids: Vec<String> = serde_json::from_value(case["ids"].clone()).unwrap();
        assert_eq!(assign(&map("kept"), ids.iter().map(String::as_str)), map("expect"), "{}", case["name"]);
    }
}

// As many of the user's own as there may be: every number is another one, and none is out of range.
#[test]
fn there_are_enough_numbers_for_a_full_organization() {
    let ids: Vec<String> = (0..POSITIONS.1).map(own).collect();
    let shapes = assign(&Shapes::new(), ids.iter().map(String::as_str));
    let numbers: HashSet<i64> = shapes.values().copied().collect();
    assert_eq!(numbers.len(), POSITIONS.1);
    assert!(numbers.iter().all(|n| (OWN_FIRST..END).contains(n)), "{numbers:?}");
}

// A position keeps its number while others are added, deleted and moved, and over a reopened
// organization; the number of a deleted one goes to the next new one.
#[test]
fn a_saved_position_keeps_its_number() {
    let mut conn = database();
    assert_eq!(row(&conn), None);
    let first = save(&mut conn, &[own(1), own(2), own(3)]);
    assert_eq!(first.badge_shapes, Shapes::from([(own(1), 5), (own(2), 6), (own(3), 7)]));
    assert_eq!(row(&conn), Some(json!({ own(1): 5, own(2): 6, own(3): 7 })));
    let second = save(&mut conn, &[own(9), own(3), "pos.gm".into(), own(2)]);
    assert_eq!(second.badge_shapes, Shapes::from([(own(9), 5), (own(3), 7), ("pos.gm".into(), 1), (own(2), 6)]));
    assert_eq!(load(&conn).unwrap().badge_shapes, second.badge_shapes);
    assert_eq!(stored(&conn).unwrap(), second.badge_shapes);
}

// An organization saved before the numbers existed, or whose row is damaged: every read gives the same
// numbers without writing, and the next save keeps exactly those, also when a position is put first.
#[test]
fn old_data_gets_its_numbers_on_the_first_read_and_keeps_them() {
    for damaged in [None, Some("not json"), Some("[1]"), Some(r#"{"pos_0000000000000001": "6", "pos_0000000000000002": 2.5}"#)] {
        let mut conn = database();
        save(&mut conn, &[own(1), own(2)]);
        conn.execute("DELETE FROM app_settings WHERE key = ?1", [SETTINGS_KEY]).unwrap();
        if let Some(text) = damaged {
            conn.execute("INSERT INTO app_settings (key, value_json, updated_at) VALUES (?1, ?2, 0)", [SETTINGS_KEY, text]).unwrap();
        }
        let before = conn.total_changes();
        let seen = load(&conn).unwrap().badge_shapes;
        assert_eq!(seen, Shapes::from([(own(1), 5), (own(2), 6)]), "{damaged:?}");
        assert_eq!(load(&conn).unwrap().badge_shapes, seen);
        assert_eq!(conn.total_changes(), before, "reading writes nothing");
        let saved = save(&mut conn, &[own(0), own(1), own(2)]).badge_shapes;
        assert_eq!(saved, Shapes::from([(own(0), 7), (own(1), 5), (own(2), 6)]), "{damaged:?}");
    }
}

/// Imports a file with these positions, in this order and each under a new name, and codex on `holds`; answers with
/// the number of every position in the snapshot.
async fn import(state: &Shared, ids: &[String], holds: &str, accept: Value) -> Shapes {
    let now = state.db.call(|conn| Ok(load(conn)?)).await.unwrap();
    let mut file = export(&now.draft, true);
    let like = file["positions"][0].clone();
    let named = |(i, id): (usize, &String)| {
        let mut position = like.clone();
        (position["id"], position["sortOrder"], position["badge"]) = (json!(id), json!(i), json!("red"));
        (position["name"], position["payMultiplierPct"]) = (json!(format!("{}版{i}", now.revision)), json!(100));
        position
    };
    file["positions"] = ids.iter().enumerate().map(named).collect();
    file["members"] =
        json!([{ "agentId": "codex", "positionId": holds, "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {} }]);
    let body = json!({ "revision": now.revision, "file": file.to_string(), "acceptPay": accept }).to_string();
    let (status, org, event) = bring_in(state, body.as_bytes(), ENFORCEABLE).await.unwrap();
    assert_eq!(status, StatusCode::OK, "{org}");
    assert_eq!(event.unwrap()["org"], org);
    let shapes: Shapes = org["positions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["id"].as_str().unwrap().into(), p["badgeShape"].as_i64().unwrap()))
        .collect();
    assert_eq!(shapes.values().collect::<HashSet<_>>().len(), shapes.len(), "two positions look alike: {shapes:?}");
    assert_eq!(org["members"][0]["badgeShape"], json!(shapes[org["members"][0]["positionId"].as_str().unwrap()]));
    let after = state.db.call(|conn| Ok((load(conn)?.badge_shapes, stored(conn)?))).await.unwrap();
    assert_eq!(after, (shapes.clone(), shapes.clone()), "written down as answered");
    shapes
}

// An import brings positions, takes some away and renames, recolours and moves the others: who was there keeps its
// number, also a position that stays beside the file for a member's multiplier, and a new one gets a free number.
#[tokio::test]
async fn an_import_keeps_the_numbers_of_those_who_stay() {
    let (_dir, state) = test_state("org-badge-import");
    state
        .db
        .call(|conn| {
            save(conn, &[own(1), own(2), own(3)]);
            let now = load(conn)?;
            let mut draft = serde_json::to_value(&now.draft).unwrap();
            draft["positions"][1]["payMultiplierPct"] = json!(150);
            draft["members"] = json!([{
                "agentId": "codex", "positionId": own(2), "departmentId": null, "reportsTo": null, "personalDuty": "", "limits": {}
            }]);
            store::replace(conn, now.revision, serde_json::from_value(draft).unwrap(), |_, _| Ok(())).unwrap();
            Ok(())
        })
        .await
        .unwrap();
    // 1 goes; 2 is not in the file either, but codex stays on it; 3 is last now; 8 and 9 are new, before it.
    let first = import(&state, &[own(9), "pos.gm".into(), own(8), own(3)], &own(3), json!([])).await;
    assert_eq!(first, Shapes::from([(own(9), 5), ("pos.gm".into(), 1), (own(8), 8), (own(3), 7), (own(2), 6)]));
    // Accepted, so 2 goes after all, and the new 7 gets its number; nobody else's changes though the order does.
    let accept = json!([{ "subject": "member", "id": "codex" }]);
    let second = import(&state, &[own(7), own(8), own(3), own(9)], &own(3), accept).await;
    assert_eq!(second, Shapes::from([(own(7), 6), (own(8), 8), (own(3), 7), (own(9), 5)]));
}

// The numbers are written with the organization or not at all.
#[test]
fn a_refused_save_leaves_the_numbers() {
    let mut conn = database();
    save(&mut conn, &[own(1), own(2)]);
    let now = load(&conn).unwrap();
    let written = row(&conn);
    let mut draft = now.draft.clone();
    draft.positions.remove(0);
    let refused =
        store::replace(&mut conn, now.revision, draft.clone(), |_, _| Err(OrgError::NotReady { message: "", diagnostics: vec![] }));
    assert!(refused.is_err());
    assert!(store::replace(&mut conn, now.revision + 1, draft.clone(), |_, _| Ok(())).is_err());
    conn.execute_batch("CREATE TEMP TRIGGER broken BEFORE INSERT ON app_settings BEGIN SELECT RAISE(ABORT, 'full'); END").unwrap();
    assert!(store::replace(&mut conn, now.revision, draft, |_, _| Ok(())).is_err());
    let after = load(&conn).unwrap();
    assert_eq!((after.revision, after.badge_shapes, after.draft), (now.revision, now.badge_shapes, now.draft));
    assert_eq!(row(&conn), written);
}
