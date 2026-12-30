//! A save from before catalog 2027.3 (block SW-C: characters, hoodies, patterns, aids): everything the user bought and
//! chose is there afterwards. `catalog/kept_2027_2.json` is the list of that catalog, written down once.
use rusqlite::params;
use serde_json::{Value, json};

use super::*;
use crate::util;

/// Id, category, slot, payer and price of every item of catalog 2027.2.
fn kept() -> Vec<(String, String, Option<String>, String, i64)> {
    serde_json::from_str(include_str!("catalog/kept_2027_2.json")).unwrap()
}

#[test]
fn every_item_of_the_catalog_before_is_still_the_same_thing_for_the_same_price() {
    let items = catalog::catalog()["items"].as_array().cloned().unwrap();
    assert_eq!(kept().len(), 245);
    for (id, category, slot, payer, price) in kept() {
        let now = items.iter().find(|i| i["id"] == *id).unwrap_or_else(|| panic!("{id} is gone"));
        let same = json!({ "category": category, "slot": slot, "payer": payer, "price": price, "retired": null });
        let mine = json!({ "category": now["category"], "slot": now["slot"], "payer": now["payer"], "price": now["price"], "retired": now["retired"] });
        assert_eq!(mine, same, "{id}");
    }
}

#[test]
fn a_save_from_before_the_aids_opens_with_everything_in_it() {
    let _flag = CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = util::test_dir("world-old-save");
    let conn = crate::db::open_database(&dir).unwrap().conn;
    // As the kernel before wrote it, row by row: one of everything that can be bought, worn wherever there is a place.
    let pay = "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id, base_tier, rework_count, final_tier, created_at, treasury_pct) VALUES ('salary:r:t', 'salary', 'codex', 2000000, 1000000, 1000000, 'r', 't', 3, 0, 3, 1, 50)";
    conn.execute(pay, []).unwrap();
    let mut worn: Vec<(String, String)> = Vec::new();
    let bought: Vec<_> = kept().into_iter().filter(|(_, _, _, payer, price)| payer != "free" && *price > 0).collect();
    for (n, (id, _, slot, payer, price)) in bought.iter().enumerate() {
        let agent = (payer == "member").then_some("codex");
        let (member, treasury) = if agent.is_some() { (-price, 0) } else { (0, -price) };
        conn.execute(
            "INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at) VALUES (?, 'purchase', ?, ?, ?, ?, ?, '{}', 1)",
            params![format!("purchase:old{n}"), agent, price, member, treasury, id],
        )
        .unwrap();
        let owned = format!("own_{n:016x}");
        let owner = if agent.is_some() { "member:codex" } else { "treasury" };
        conn.execute(
            "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES (?, ?, ?, ?, 1)",
            params![owned, id, owner, conn.last_insert_rowid()],
        )
        .unwrap();
        if let Some(slot) = slot.as_ref().filter(|s| agent.is_some() && !worn.iter().any(|(w, _)| w == *s)) {
            conn.execute(
                "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES ('codex', ?, ?, 1)",
                params![slot, owned],
            )
            .unwrap();
            worn.push((slot.clone(), id.clone()));
        }
    }
    assert_eq!(worn.len(), validate::EQUIPMENT_SLOTS.len(), "dressed from head to desk");
    conn.execute(
        "INSERT INTO member_profiles (agent_id, display_name, character_key, tone_preset, tone_text, catchphrase, habit, revision, created_at, updated_at) VALUES ('codex', '小码', 'character.female-c', 'default', '温和', '好嘞', '爱喝茶', 7, 1, 1)",
        [],
    )
    .unwrap();
    let balances = ledger::balances(&conn).unwrap();
    drop(conn);

    let mut conn = crate::db::open_database(&dir).unwrap().conn;
    let start = startup(&mut conn).unwrap();
    assert_eq!((start.balances, start.inventory), (ledger::Reconciled::Consistent, vec![]));
    let codex = profile::member_profile(&conn, "codex", true).unwrap().unwrap();
    for (field, value) in [
        ("displayName", "小码"),
        ("characterKey", "character.female-c"),
        ("toneText", "温和"),
        ("catchphrase", "好嘞"),
        ("habit", "爱喝茶"),
    ] {
        assert_eq!(codex[field], value, "{field}");
    }
    assert_eq!((codex["revision"].as_i64(), codex.get("aid")), (Some(7), None), "nobody was given an aid");
    let on = codex["equipment"].as_object().unwrap();
    assert_eq!(on.len(), worn.len());
    for (slot, id) in &worn {
        assert_eq!(on[slot]["itemId"], *id, "{slot}");
        assert!(on[slot]["assetKey"].is_string(), "{slot} is drawn");
    }
    let owned: i64 =
        conn.query_row("SELECT COUNT(*) FROM world_owned_items WHERE id LIKE 'own_%' AND acquired_at = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(owned as usize, bought.len());
    let after = ledger::balances(&conn).unwrap();
    assert_eq!(after["members"]["codex"], balances["members"]["codex"]);
    // Chosen now, the aid joins what is there and changes nothing else.
    let (with, changed) = profile::update_member(&mut conn, "codex", &json!({ "aid": "cane", "revision": 7 }), true).unwrap();
    assert!(changed);
    let strip = |v: &Value| {
        let mut v = v.clone();
        for key in ["aid", "revision", "updatedAt"] {
            v.as_object_mut().unwrap().remove(key);
        }
        v
    };
    assert_eq!((with["aid"].as_str(), strip(&with)), (Some("cane"), strip(&codex)));
}
