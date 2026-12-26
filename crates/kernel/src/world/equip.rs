//! Equipment: an owned item goes into one of a member's nine slots (`validate::EQUIPMENT_SLOTS`).
//! Equipping costs nothing and writes no ledger entry.
//!
//! Order of the checks (each refusal changes nothing): the member id, the slot and the request
//! body (400 `INVALID_EQUIPMENT`); the member (404 `MEMBER_NOT_FOUND`: not a current member and
//! without profile or wallet); the owned item (404 `OWNED_ITEM_NOT_FOUND`); its owner must be this
//! member (409 `NOT_OWNER`); its catalog slot must be this slot (409 `SLOT_MISMATCH`). Retired
//! items can still be equipped. A real change raises the member's revision by one; putting in the
//! item already there, or emptying an empty slot, changes nothing and keeps the revision. The
//! supervisor is a member like any other here: it can own and wear what it bought.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;

use super::catalog::{self, Catalog};
use super::{ledger, profile, validate};
use crate::error::{ApiError, ApiResult};
use crate::util;

const INVALID: &str = "INVALID_EQUIPMENT";

fn invalid(message: &str) -> ApiError {
    ApiError::bad_request(message, INVALID)
}

fn check_path(agent_id: &str, slot: &str) -> ApiResult<()> {
    if !validate::is_agent_id(agent_id) {
        return Err(invalid("成员 id 无效"));
    }
    if !validate::is_equipment_slot(slot) {
        return Err(invalid("槽位无效"));
    }
    Ok(())
}

fn ensure_member(conn: &Connection, agent_id: &str, known: bool) -> ApiResult<()> {
    if known || profile::stored_member(conn, agent_id)?.is_some() || profile::has_wallet(conn, agent_id)? {
        return Ok(());
    }
    Err(profile::member_not_found())
}

fn member(conn: &Connection, agent_id: &str, known: bool) -> ApiResult<Value> {
    profile::member_profile(conn, agent_id, known)?.ok_or_else(profile::member_not_found)
}

/// Puts the owned item of `body` (an `EquipRequest`) into `slot` of `agent_id`, replacing what was
/// there, and returns the member's `WorldMemberProfile` and whether anything changed. `known`: the
/// member is in the current agent list. One IMMEDIATE transaction.
pub fn equip(conn: &mut Connection, agent_id: &str, slot: &str, body: &Value, known: bool) -> ApiResult<(Value, bool)> {
    equip_from(conn, catalog::builtin(), agent_id, slot, body, known)
}

/// `equip` with the slots of the items read from `catalog`.
fn equip_from(conn: &mut Connection, catalog: &Catalog, agent_id: &str, slot: &str, body: &Value, known: bool) -> ApiResult<(Value, bool)> {
    check_path(agent_id, slot)?;
    let owned_id = match body.get("ownedId") {
        Some(Value::String(id)) if validate::is_owned_id(id) => id.clone(),
        _ => return Err(invalid("ownedId 应为 own_ 加 16 位小写十六进制")),
    };
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure_member(&tx, agent_id, known)?;
    let owned: Option<(String, String)> = tx
        .query_row("SELECT item_id, owner FROM world_owned_items WHERE id = ?", [&owned_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((item_id, owner)) = owned else {
        return Err(ApiError::not_found("物品不存在", Some("OWNED_ITEM_NOT_FOUND")));
    };
    if owner != ledger::member_account(agent_id) {
        return Err(ApiError::conflict("这件物品不属于该成员", Some("NOT_OWNER")));
    }
    if !catalog.item(&item_id).is_some_and(|item| item.fits_slot(slot)) {
        return Err(ApiError::conflict("这件物品不能装在这个槽位", Some("SLOT_MISMATCH")));
    }
    let current: Option<String> =
        tx.query_row("SELECT owned_id FROM member_equipment WHERE agent_id = ? AND slot = ?", [agent_id, slot], |r| r.get(0)).optional()?;
    let changed = current.as_deref() != Some(owned_id.as_str());
    if changed {
        let now = util::now_ms();
        tx.execute("DELETE FROM member_equipment WHERE agent_id = ? AND slot = ?", [agent_id, slot])?;
        tx.execute(
            "INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at) VALUES (?, ?, ?, ?)",
            rusqlite::params![agent_id, slot, owned_id, now],
        )?;
        profile::bump_revision(&tx, agent_id, now)?;
    }
    let answer = member(&tx, agent_id, known)?;
    tx.commit()?;
    Ok((answer, changed))
}

/// Empties `slot` of `agent_id`; returns the `WorldMemberProfile` and whether anything changed.
pub fn unequip(conn: &mut Connection, agent_id: &str, slot: &str, known: bool) -> ApiResult<(Value, bool)> {
    check_path(agent_id, slot)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure_member(&tx, agent_id, known)?;
    let changed = tx.execute("DELETE FROM member_equipment WHERE agent_id = ? AND slot = ?", [agent_id, slot])? > 0;
    if changed {
        profile::bump_revision(&tx, agent_id, util::now_ms())?;
    }
    let answer = member(&tx, agent_id, known)?;
    tx.commit()?;
    Ok((answer, changed))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::world::ledger::{Detail, NewEntry};
    use crate::world::purchase::{self, Request};

    fn earn(conn: &Connection, agent: &str, run: &str) {
        ledger::append(
            conn,
            &NewEntry {
                entry_key: format!("salary:{run}:t"),
                agent_id: Some(agent),
                gross: 300,
                member_delta: 270,
                treasury_delta: 30,
                detail: Detail::Salary {
                    run_id: run,
                    task_id: "t",
                    session_id: "s",
                    task_title: "t",
                    base_tier: 3,
                    rework_count: 0,
                    final_tier: 3,
                    pay_multiplier_pct: 100,
                    treasury_pct: 10,
                },
                created_at: 1,
            },
        )
        .unwrap();
    }

    fn own(conn: &mut Connection, agent: &str, item: &str, request_id: &str) -> String {
        let tx = conn.transaction().unwrap();
        let request = Request { item_id: item.into(), member: Some(agent.into()), request_id: request_id.into() };
        let answer = purchase::purchase_in(&tx, catalog::builtin(), &request, true, 5, (5, 20)).unwrap();
        tx.commit().unwrap();
        answer["owned"]["id"].as_str().unwrap().to_string()
    }

    fn code(result: ApiResult<(Value, bool)>) -> (u16, &'static str) {
        let error = result.expect_err("refused");
        (error.status.as_u16(), error.code.unwrap_or_default())
    }

    fn body(owned: &str) -> Value {
        json!({ "ownedId": owned })
    }

    #[test]
    fn equipping_replacing_and_emptying_change_the_revision_once_each() {
        let mut conn = util::test_conn("world-equip");
        earn(&conn, "codex", "r1");
        let red = own(&mut conn, "codex", "apparel.top.shirt-red", "req-equip-01");
        let teal = own(&mut conn, "codex", "apparel.top.shirt-teal", "req-equip-02");
        let head = ledger::head(&conn).unwrap();

        let (member, changed) = equip(&mut conn, "codex", "top", &body(&red), true).unwrap();
        assert!(changed);
        assert_eq!(member["revision"], 1, "an unedited member goes from 0 to 1");
        assert_eq!(
            member["equipment"],
            json!({ "top": { "ownedId": red, "itemId": "apparel.top.shirt-red", "assetKey": "top.shirt.red" } })
        );
        let (same, changed) = equip(&mut conn, "codex", "top", &body(&red), true).unwrap();
        assert_eq!((same.clone(), changed), (member.clone(), false), "the same item again: nothing changes");
        let (replaced, changed) = equip(&mut conn, "codex", "top", &body(&teal), true).unwrap();
        assert!(changed);
        assert_eq!((replaced["revision"].clone(), replaced["equipment"]["top"]["ownedId"].clone()), (json!(2), json!(teal)));
        let (emptied, changed) = unequip(&mut conn, "codex", "top", true).unwrap();
        assert!(changed);
        assert_eq!((emptied["revision"].clone(), emptied["equipment"].clone()), (json!(3), json!({})));
        let (again, changed) = unequip(&mut conn, "codex", "top", true).unwrap();
        assert_eq!((again.clone(), changed), (emptied.clone(), false));
        let (never, changed) = unequip(&mut conn, "codex", "desk", true).unwrap();
        assert_eq!((never, changed), (emptied, false));
        assert_eq!(ledger::head(&conn).unwrap(), head, "equipment writes no ledger entry");
        assert_eq!(ledger::balances(&conn).unwrap()["members"]["codex"], 270 - 120 - 150, "and moves no money");
    }

    /// The built-in catalog and one item for each slot it has none for yet: something to hold, a
    /// chair, a screen and a desk.
    fn catalog_with_gear() -> Catalog {
        let mut catalog = catalog::builtin().clone();
        for (category, slot) in [("apparel", "hand"), ("gear", "chair"), ("gear", "monitor"), ("gear", "deskset")] {
            let item = json!({
                "id": format!("{category}.{slot}.test"), "category": category, "name": "样品", "price": 100, "payer": "member",
                "slot": slot, "stackable": false, "assetKey": format!("{slot}.test.default"),
            });
            catalog.items.push(serde_json::from_value(item).unwrap());
        }
        catalog
    }

    #[test]
    fn hand_and_gear_are_paid_by_the_member_and_equipped_in_their_own_slot_only() {
        let mut conn = util::test_conn("world-equip-gear");
        earn(&conn, "codex", "r1");
        earn(&conn, "codex", "r2");
        let catalog = catalog_with_gear();
        let items = ["apparel.hand.test", "gear.chair.test", "gear.monitor.test", "gear.deskset.test"];
        for (i, (item, slot)) in items.into_iter().zip(["hand", "chair", "monitor", "deskset"]).enumerate() {
            let tx = conn.transaction().unwrap();
            let by_treasury = Request { item_id: item.into(), member: None, request_id: format!("req-gear-t{i}") };
            assert_eq!(
                purchase::purchase_in(&tx, &catalog, &by_treasury, true, 5, (5, 20)).unwrap_err().code,
                Some("PAYER_MISMATCH"),
                "{item}"
            );
            let request = Request { item_id: item.into(), member: Some("codex".into()), request_id: format!("req-gear-m{i}") };
            let bought = purchase::purchase_in(&tx, &catalog, &request, true, 5, (5, 20)).unwrap();
            tx.commit().unwrap();
            assert_eq!(bought["owned"]["owner"], "member:codex");
            let owned = bought["owned"]["id"].as_str().unwrap().to_string();
            for wrong in validate::EQUIPMENT_SLOTS.into_iter().filter(|s| *s != slot) {
                let refused = equip_from(&mut conn, &catalog, "codex", wrong, &body(&owned), true);
                assert_eq!(code(refused), (409, "SLOT_MISMATCH"), "{item} in {wrong}");
            }
            let (member, changed) = equip_from(&mut conn, &catalog, "codex", slot, &body(&owned), true).unwrap();
            assert!(changed);
            assert_eq!(member["revision"], i + 1);
            let worn: String = conn
                .query_row("SELECT owned_id FROM member_equipment WHERE agent_id = 'codex' AND slot = ?", [slot], |r| r.get(0))
                .unwrap();
            assert_eq!(worn, owned);
        }
        assert_eq!(ledger::balances(&conn).unwrap()["members"]["codex"], 2 * 270 - 4 * 100);
        let (_, changed) = unequip(&mut conn, "codex", "chair", true).unwrap();
        assert!(changed, "gear comes off like clothes");
    }

    #[test]
    fn everything_worn_is_still_worn_after_a_restart_and_what_was_worn_before_goes_back_on() {
        let dir = util::test_dir("world-equip-restart");
        let mut conn = crate::db::open_database(&dir).unwrap().conn;
        (0..80).for_each(|i| earn(&conn, "codex", &format!("r{i}")));
        let buy = |conn: &mut Connection, nth: usize| -> Vec<(&str, String, String)> {
            validate::EQUIPMENT_SLOTS
                .into_iter()
                .map(|slot| {
                    let mut fits =
                        catalog::builtin().items.iter().map(|i| serde_json::to_value(i).unwrap()).filter(|i| {
                            i["slot"] == slot && i["payer"] == "member" && i["availability"].is_null() && i["reward"].is_null()
                        });
                    let item = fits.nth(nth).unwrap()["id"].as_str().unwrap().to_string();
                    let owned = own(conn, "codex", &item, &format!("req-restart-{slot}-{nth}"));
                    (slot, item, owned)
                })
                .collect()
        };
        let (first, second) = (buy(&mut conn, 0), buy(&mut conn, 1));
        let worn = |conn: &Connection| -> Vec<(String, String)> {
            let member = profile::member_profiles(conn, &["codex".into()]).unwrap().remove(0);
            let slots = member["equipment"].as_object().unwrap().iter();
            let mut worn: Vec<_> = slots.map(|(slot, v)| (slot.clone(), v["ownedId"].as_str().unwrap().to_string())).collect();
            worn.sort();
            worn
        };
        let expected = |outfit: &[(&str, String, String)]| {
            let mut all: Vec<_> = outfit.iter().map(|(slot, _, owned)| (slot.to_string(), owned.clone())).collect();
            all.sort();
            all
        };
        // On, changed, and back to what was worn before; the program is closed after each.
        for outfit in [&first, &second, &first] {
            for (slot, item, owned) in outfit {
                let (member, _) = equip(&mut conn, "codex", slot, &body(owned), true).unwrap();
                assert_eq!(member["equipment"][*slot]["itemId"], *item);
            }
            drop(conn);
            conn = crate::db::open_database(&dir).unwrap().conn;
            assert_eq!(worn(&conn), expected(outfit), "nine places, nothing lost");
        }
    }

    #[test]
    fn refusals_have_their_codes_and_change_nothing() {
        let mut conn = util::test_conn("world-equip-refusals");
        earn(&conn, "codex", "r1");
        let red = own(&mut conn, "codex", "apparel.top.shirt-red", "req-refuse-01");
        let before = (profile::member_profiles(&conn, &["codex".into(), "claude".into()]).unwrap(), ledger::head(&conn).unwrap());
        let cases: [(&str, &str, Value, bool, u16, &str); 10] = [
            ("claude", "top", body(&red), true, 409, "NOT_OWNER"),
            ("codex", "head", body(&red), true, 409, "SLOT_MISMATCH"),
            ("codex", "top", body("own_0000000000000000"), true, 404, "OWNED_ITEM_NOT_FOUND"),
            ("no-such-member", "top", body(&red), false, 404, "MEMBER_NOT_FOUND"),
            ("codex", "top", body("own_XYZ"), true, 400, INVALID),
            ("codex", "top", body(&red.to_uppercase()), true, 400, INVALID),
            ("codex", "top", json!({}), true, 400, INVALID),
            ("codex", "top", json!({ "ownedId": 5 }), true, 400, INVALID),
            ("codex", "accessory", body(&red), true, 400, INVALID),
            ("a b", "top", body(&red), true, 400, INVALID),
        ];
        for (agent, slot, request, known, status, expected) in cases {
            assert_eq!(code(equip(&mut conn, agent, slot, &request, known)), (status, expected), "{agent} {slot} {request}");
        }
        assert_eq!(code(unequip(&mut conn, "no-such-member", "top", false)), (404, "MEMBER_NOT_FOUND"));
        assert_eq!(code(unequip(&mut conn, "codex", "accessory", true)), (400, INVALID));
        assert_eq!(before, (profile::member_profiles(&conn, &["codex".into(), "claude".into()]).unwrap(), ledger::head(&conn).unwrap()));
    }

    #[test]
    fn a_retired_item_stays_wearable_and_an_uninstalled_member_keeps_dressing() {
        let mut conn = util::test_conn("world-equip-retired");
        earn(&conn, "codex", "r1");
        let duck = own(&mut conn, "codex", "apparel.desk.duck-yellow", "req-retired-1");
        // Retiring only stops new purchases; equipment reads the item from the catalog by id and
        // never asks whether it is retired (see fits_slot). The member is uninstalled (known =
        // false) but has a wallet.
        let (member, changed) = equip(&mut conn, "codex", "desk", &body(&duck), false).unwrap();
        assert!(changed);
        assert_eq!(
            (member["known"].clone(), member["equipment"]["desk"]["itemId"].clone()),
            (json!(false), json!("apparel.desk.duck-yellow"))
        );
    }

    #[test]
    fn the_supervisor_can_own_and_wear_items_like_any_member() {
        let mut conn = util::test_conn("world-equip-supervisor");
        // The supervisor ("claude" in the default set-up) was paid as an executing member once.
        earn(&conn, "claude", "r1");
        let cap = own(&mut conn, "claude", "apparel.head.cap-blue", "req-super-01");
        let (member, changed) = equip(&mut conn, "claude", "head", &body(&cap), true).unwrap();
        assert!(changed);
        assert_eq!(member["equipment"]["head"]["ownedId"], json!(cap));
    }
}
