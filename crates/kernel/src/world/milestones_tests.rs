//! Tests of `milestones.rs`.

use super::*;
use crate::world::ledger::Reconciled;

const NOW: i64 = 1_800_000_000_000;
const TROPHY: &str = "apparel.desk.trophy-100";
const PLAQUE: &str = "furniture.opening-plaque";

/// `count` salaries of `agent`, `base` tier with `reworks` reworks, booked at 1000 + their number.
fn deliver(conn: &Connection, agent: &str, count: i64, base: i64, reworks: i64) {
    let tier = super::super::payroll::final_tier(base, reworks);
    let pay = super::super::payroll::amounts(tier);
    for _ in 0..count {
        let n = ledger::head(conn).unwrap() + 1;
        let entry = NewEntry {
            entry_key: format!("salary:r{n}:t"),
            agent_id: Some(agent),
            gross: pay.gross,
            member_delta: pay.member,
            treasury_delta: pay.treasury,
            detail: Detail::Salary {
                run_id: "r",
                task_id: "t",
                session_id: "s",
                task_title: "t",
                base_tier: base,
                rework_count: reworks,
                final_tier: tier,
                pay_multiplier_pct: 100,
                treasury_pct: super::super::payroll::TREASURY_PERCENT,
            },
            created_at: 1000 + n,
        };
        ledger::append(conn, &entry).unwrap().unwrap();
    }
}

fn profile(conn: &Connection, agent: &str, created_at: i64) {
    conn.execute(
        "INSERT INTO member_profiles (agent_id, revision, created_at, updated_at) VALUES (?, 1, ?, ?)",
        params![agent, created_at, created_at],
    )
    .unwrap();
}

/// The stored milestones as `id` or `id@agent`, sorted.
fn stored(conn: &Connection) -> Vec<String> {
    let mut stmt = conn.prepare("SELECT milestone_id, agent_id FROM world_milestones").unwrap();
    let mut out: Vec<String> = stmt
        .query_map([], |r| {
            let (id, agent): (String, String) = (r.get(0)?, r.get(1)?);
            Ok(if agent.is_empty() { id } else { format!("{id}@{agent}") })
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    out.sort();
    out
}

/// The milestone entries of the ledger as (key, kind, agent, gross, member delta, treasury delta).
type Paid = (String, String, Option<String>, i64, i64, i64);
fn paid(conn: &Connection) -> Vec<Paid> {
    let mut stmt = conn
        .prepare(
            "SELECT entry_key, kind, agent_id, gross, member_delta, treasury_delta FROM world_ledger WHERE kind IN ('bonus', 'reward') ORDER BY id",
        )
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn bonus(id: &str, coins: i64) -> Paid {
    (format!("milestone:{id}"), "bonus".into(), None, coins, 0, coins)
}

/// The built-in catalog with two reward items of known prices in place of its own.
fn catalog_with_rewards() -> Catalog {
    let mut catalog = catalog::builtin().clone();
    catalog.items.retain(|item| !item.is_reward());
    for item in [
        json!({ "id": TROPHY, "category": "apparel", "slot": "desk", "price": 400, "payer": "member", "name": "百单奖杯",
                "stackable": false, "assetKey": "desk.trophy.gold", "reward": true }),
        json!({ "id": PLAQUE, "category": "furniture", "price": 500, "payer": "treasury", "name": "开业纪念牌",
                "stackable": false, "assetKey": "furniture.plaque.gold", "footprint": { "w": 1, "d": 1 }, "reward": true }),
    ] {
        catalog.items.push(serde_json::from_value(item).unwrap());
    }
    catalog
}

fn sound(conn: &Connection) {
    assert_eq!(ledger::reconcile(conn).unwrap(), Reconciled::Consistent);
    assert_eq!(ledger::check_inventory(conn).unwrap(), Vec::<String>::new());
}

#[test]
fn the_list_is_the_one_of_the_design() {
    let list = definitions();
    let ids: HashSet<&str> = list.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids.len(), list.len(), "every id once");
    assert_eq!(list.iter().filter(|d| d.scope == Scope::Company).count(), 20);
    assert_eq!(list.iter().filter(|d| d.scope == Scope::Member).count(), 12);
    assert_eq!(list.iter().filter_map(|d| d.bonus).sum::<i64>(), 16_700);
    assert!(list.iter().all(|d| d.target > 0 && (1..=64).contains(&d.id.len())));
    // Members get badges only; an item goes with a count of deliveries, where the ledger is sound.
    assert!(list.iter().filter(|d| d.scope == Scope::Member).all(|d| d.bonus.is_none() && d.reward.is_none()));
    assert!(list.iter().filter(|d| d.bonus.is_some() || d.reward.is_some()).all(|d| Moment::Payroll.covers(d.metric)));
    assert_eq!(list.iter().filter(|d| d.metric == Metric::Level).map(|d| d.target).collect::<Vec<_>>(), vec![1, 2, 3, 4, 5, 6]);
    assert_eq!(smallest_team(), 5);
}

#[test]
fn deliveries_count_not_amounts_and_each_step_pays_once() {
    let conn = util::test_conn("milestones-deliveries");
    deliver(&conn, "codex", 1, 1, 0);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert_eq!(stored(&conn), ["delivery-1", "member-delivery-1@codex"]);
    assert_eq!(paid(&conn), [bonus("delivery-1", 200)]);
    assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 20 + 200, "members": { "codex": 80 } }));

    // Eight more: nine in all, one short of the next step, however often it is looked at.
    deliver(&conn, "claude", 8, 2, 0);
    for _ in 0..3 {
        settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    }
    assert_eq!(stored(&conn), ["delivery-1", "member-delivery-1@claude", "member-delivery-1@codex"]);
    deliver(&conn, "codex", 1, 1, 0);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert_eq!(paid(&conn), [bonus("delivery-1", 200), bonus("delivery-10", 400)]);
    assert!(!stored(&conn).iter().any(|m| m.starts_with("member-delivery-10")), "ten together are nobody's ten");
    deliver(&conn, "claude", 2, 1, 0);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert!(stored(&conn).contains(&"member-delivery-10@claude".to_string()));

    // Reached at the time of the entry that reached it (its number 11: nine salaries, a bonus, one more).
    let at: i64 = conn.query_row("SELECT achieved_at FROM world_milestones WHERE milestone_id = 'delivery-10'", [], |r| r.get(0)).unwrap();
    assert_eq!(at, 1000 + 11);
    sound(&conn);
}

#[test]
fn the_hardest_tier_counts_only_without_a_rework_and_a_rework_has_its_own_badge() {
    let conn = util::test_conn("milestones-clean");
    deliver(&conn, "codex", 1, 3, 1);
    deliver(&conn, "claude", 1, 2, 0);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert_eq!(stored(&conn), ["delivery-1", "member-delivery-1@claude", "member-delivery-1@codex", "member-rework-1@codex"]);
    deliver(&conn, "claude", 1, 3, 0);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert!(stored(&conn).contains(&"tier3-clean-1".to_string()) && stored(&conn).contains(&"member-clean-1@claude".to_string()));
    assert_eq!(paid(&conn), [bonus("delivery-1", 200), bonus("tier3-clean-1", 300)]);
    deliver(&conn, "codex", 9, 1, 2);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert!(stored(&conn).contains(&"member-rework-10@codex".to_string()));
}

#[test]
fn reward_items_are_given_once_also_to_members_who_deliver_later() {
    let conn = util::test_conn("milestones-rewards");
    let catalog = catalog_with_rewards();
    deliver(&conn, "codex", 60, 1, 0);
    deliver(&conn, "claude", 40, 1, 0);
    profile(&conn, "gemini", NOW); // never delivered
    settle_from(&conn, &catalog, Moment::Payroll, NOW);
    let items: Vec<Paid> = paid(&conn).into_iter().filter(|entry| entry.1 == "reward").collect();
    let trophy = |agent: &str| (format!("milestone:delivery-100:item:{agent}"), "reward".to_string(), Some(agent.to_string()), 400, 0, 0);
    let plaque = ("milestone:delivery-50:item".to_string(), "reward".to_string(), None, 500, 0, 0);
    assert_eq!(items, [plaque.clone(), trophy("claude"), trophy("codex")]);
    assert_eq!(ledger::balances(&conn).unwrap()["members"], json!({ "codex": 60 * 80, "claude": 40 * 80 }), "an item moves no money");
    let owned = |conn: &Connection| -> Vec<(String, String)> {
        ledger::inventory(conn)
            .unwrap()
            .iter()
            .map(|o| (o["itemId"].as_str().unwrap().into(), o["owner"].as_str().unwrap().into()))
            .collect()
    };
    let expected = |item: &str, owner: &str| (item.to_string(), owner.to_string());
    assert_eq!(owned(&conn), [expected(PLAQUE, "treasury"), expected(TROPHY, "member:claude"), expected(TROPHY, "member:codex")]);

    // Again: nothing more. gemini delivers for the first time: its trophy, only its own.
    settle_from(&conn, &catalog, Moment::Payroll, NOW);
    assert_eq!(owned(&conn).len(), 3);
    deliver(&conn, "gemini", 1, 1, 0);
    settle_from(&conn, &catalog, Moment::Payroll, NOW);
    assert_eq!(owned(&conn)[3..], [expected(TROPHY, "member:gemini")]);
    sound(&conn);

    // The entries as the interface sees them.
    let entry =
        conn.query_row("SELECT id FROM world_ledger WHERE entry_key = 'milestone:delivery-100:item:gemini'", [], |r| r.get(0)).unwrap();
    let entry = ledger::entry(&conn, entry).unwrap().unwrap();
    let item = ledger::inventory(&conn).unwrap()[3].clone();
    assert_eq!(entry["reward"], json!({ "milestoneId": "delivery-100", "itemId": TROPHY, "ownedId": item["id"] }));
    assert_eq!((entry["kind"].clone(), entry.get("purchase"), entry.get("bonus")), (json!("reward"), None, None));
}

#[test]
fn an_item_the_catalog_gets_later_is_given_then() {
    let conn = util::test_conn("milestones-later-item");
    let mut without = catalog::builtin().clone();
    without.items.retain(|item| !item.is_reward());
    deliver(&conn, "codex", 50, 1, 0);
    settle_from(&conn, &without, Moment::Payroll, NOW);
    assert!(stored(&conn).contains(&"delivery-50".to_string()));
    assert!(ledger::inventory(&conn).unwrap().is_empty());
    let bonuses = paid(&conn);
    settle_from(&conn, &catalog_with_rewards(), Moment::Startup, NOW);
    assert_eq!(ledger::inventory(&conn).unwrap().len(), 1);
    assert_eq!(paid(&conn)[..bonuses.len()], bonuses, "the coins are not paid again");
    assert_eq!(paid(&conn).len(), bonuses.len() + 1);
    // An item of that id that is for sale is no reward.
    let mut sold = catalog_with_rewards();
    sold.items.iter_mut().for_each(|item| item.reward = None);
    let other = util::test_conn("milestones-sold-item");
    deliver(&other, "codex", 50, 1, 0);
    settle_from(&other, &sold, Moment::Payroll, NOW);
    assert!(ledger::inventory(&other).unwrap().is_empty());
}

#[test]
fn every_item_a_milestone_gives_is_a_reward_of_the_catalog_and_the_other_way_round() {
    let given: BTreeSet<(&str, Scope)> =
        definitions().iter().filter_map(|d| d.reward.as_ref()).map(|r| (r.item_id.as_str(), r.to)).collect();
    let listed: BTreeSet<(&str, Scope)> = catalog::builtin()
        .items
        .iter()
        .filter(|item| item.is_reward())
        .map(|item| (item.id.as_str(), if item.payer == catalog::Payer::Member { Scope::Member } else { Scope::Company }))
        .collect();
    assert_eq!(given, listed);
    assert_eq!(given.len(), 4);
}

/// A save from before the catalog had reward items (2027.1): milestones reached and coins paid, no
/// items. The start of this version gives what is owed; the next start, and later work, not again.
#[test]
fn an_old_save_gets_the_four_built_in_items_at_the_next_start_and_only_once() {
    let _flag = crate::world::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    for (deliveries, gifts) in [(49, 0), (50, 1), (100, 1 + 2), (500, 2 + 2), (1000, 3 + 2)] {
        let mut conn = util::test_conn(&format!("milestones-old-save-{deliveries}"));
        let mut old = catalog::builtin().clone();
        old.items.retain(|item| !item.is_reward());
        deliver(&conn, "codex", deliveries - 20, 1, 0);
        deliver(&conn, "claude", 20, 1, 0);
        settle_from(&conn, &old, Moment::Payroll, NOW);
        assert!(ledger::inventory(&conn).unwrap().is_empty());
        let (balances, bonuses, badges) = (ledger::balances(&conn).unwrap(), paid(&conn), stored(&conn));

        crate::world::startup(&mut conn).unwrap();
        let owned: BTreeSet<(String, String)> = ledger::inventory(&conn)
            .unwrap()
            .iter()
            .map(|o| (o["itemId"].as_str().unwrap().to_string(), o["owner"].as_str().unwrap().to_string()))
            .collect();
        assert_eq!(ledger::inventory(&conn).unwrap().len(), gifts, "after {deliveries} deliveries");
        assert_eq!(owned.len(), gifts, "nobody has one twice");
        for (step, item, owner) in [
            (50, PLAQUE, "treasury"),
            (100, TROPHY, "member:codex"),
            (100, TROPHY, "member:claude"),
            (500, "furniture.golden-sign", "treasury"),
            (1000, "furniture.statue-1000", "treasury"),
        ] {
            assert_eq!(owned.contains(&(item.to_string(), owner.to_string())), deliveries >= step, "{item} after {deliveries}");
        }
        assert_eq!(ledger::balances(&conn).unwrap(), balances, "a gift moves no money");
        assert_eq!((paid(&conn)[..bonuses.len()].to_vec(), stored(&conn)), (bonuses, badges), "coins and badges stay as they were");

        let entries = ledger::head(&conn).unwrap();
        crate::world::startup(&mut conn).unwrap();
        settle(&conn, Moment::Payroll);
        assert_eq!(ledger::head(&conn).unwrap(), entries, "a second start and the next payroll give nothing more");
        sound(&conn);
    }
}

#[test]
fn purchases_rooms_and_the_layout_have_their_badges_and_pay_nothing() {
    let mut conn = util::test_conn("milestones-purchase");
    conn.execute_batch("DROP TRIGGER world_ledger_post;").unwrap(); // buy without earning
    conn.execute("INSERT INTO world_balances VALUES ('treasury', 100000)", []).unwrap();
    let buy = |conn: &mut Connection, item: &str| -> String {
        let request = purchase::Request { item_id: item.into(), member: None, request_id: format!("req-{item}") };
        let answer = purchase::purchase_in(conn, catalog::builtin(), &request, false, NOW, (5, 20)).unwrap();
        answer["owned"]["id"].as_str().unwrap().into()
    };
    let _ = (events::take_pending(), events::take_pending_milestones());
    let books = buy(&mut conn, "furniture.books");
    assert_eq!(stored(&conn), ["first-purchase"]);
    assert_eq!(events::take_pending_milestones(), [("first-purchase".to_string(), String::new())]);
    buy(&mut conn, "room.open-plan");
    assert_eq!(stored(&conn), ["first-purchase", "level-1"]);
    buy(&mut conn, "room.lounge");
    assert_eq!(stored(&conn), ["first-purchase", "level-1", "level-2"]);

    let floor = buy(&mut conn, "decor.floor.wood");
    let (level_one, _) = layout::place(&mut conn, &books, &json!({ "col": 0, "row": 10, "rotation": 0, "revision": 0 })).unwrap();
    assert_eq!(level_one["revision"], 1);
    assert_eq!(stored(&conn), ["first-placement", "first-purchase", "level-1", "level-2"]);
    layout::put_away(&mut conn, &books, 1).unwrap();
    layout::choose_decor(&mut conn, "floor", &json!({ "ownedId": floor, "revision": 2 })).unwrap();
    let all = ["first-decor", "first-placement", "first-purchase", "level-1", "level-2"];
    assert_eq!(stored(&conn), all, "putting it away again takes nothing back");
    layout::clear_decor(&mut conn, "floor", 3).unwrap();
    layout::choose_decor(&mut conn, "floor", &json!({ "ownedId": floor, "revision": 4 })).unwrap();
    assert_eq!(stored(&conn), all);

    // A later room without the ones before it (a hand-edited file) does not raise the level.
    conn.execute("UPDATE world_owned_items SET item_id = ? WHERE item_id = ?", [layout::ROOM_CHAIN[3], layout::ROOM_CHAIN[1]]).unwrap();
    settle_from(&conn, catalog::builtin(), Moment::Purchase, NOW);
    assert_eq!(stored(&conn), all);
    assert_eq!(paid(&conn), []);
}

#[test]
fn days_count_from_the_profile_and_the_team_from_the_members_available() {
    let mut conn = util::test_conn("milestones-days");
    profile(&conn, "codex", NOW - 100 * DAY_MS);
    profile(&conn, "claude", NOW - 30 * DAY_MS + 1);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert_eq!(stored(&conn), ["member-days-100@codex", "member-days-30@codex"], "claude is one millisecond short");
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW + 1);
    assert!(stored(&conn).contains(&"member-days-30@claude".to_string()));

    settle_team(&mut conn, 4).unwrap();
    settle_from(&conn, catalog::builtin(), Moment::Startup, NOW);
    assert!(!stored(&conn).iter().any(|m| m.starts_with("team")));
    settle_team(&mut conn, 5).unwrap();
    settle_team(&mut conn, 3).unwrap();
    assert!(stored(&conn).contains(&"team-5".to_string()) && !stored(&conn).contains(&"team-12".to_string()));
    settle_team(&mut conn, 12).unwrap();
    assert!(stored(&conn).contains(&"team-12".to_string()));
    assert_eq!(paid(&conn), []);
}

#[test]
fn what_the_start_up_check_finds_is_marked_and_announces_no_milestone() {
    let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut conn = util::test_conn("milestones-backfill");
    deliver(&conn, "codex", 12, 3, 0);
    let _ = (events::take_pending(), events::take_pending_milestones());
    super::super::startup(&mut conn).unwrap();
    let first = (stored(&conn), paid(&conn));
    assert_eq!(first.1, [bonus("delivery-1", 200), bonus("delivery-10", 400), bonus("tier3-clean-1", 300)]);
    let live: i64 = conn.query_row("SELECT count(*) FROM world_milestones WHERE backfilled = 0", [], |r| r.get(0)).unwrap();
    assert_eq!(live, 0);
    assert_eq!(events::take_pending_milestones(), []);
    assert_eq!(events::take_pending().len(), 3, "the coins are ledger entries like any other");
    super::super::startup(&mut conn).unwrap();
    assert_eq!((stored(&conn), paid(&conn)), first, "a second start adds nothing");
    sound(&conn);
}

#[test]
fn a_corrupt_ledger_gives_nothing_at_start() {
    let _flag = super::super::CORRUPT_FLAG_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut conn = util::test_conn("milestones-corrupt");
    deliver(&conn, "codex", 1, 1, 0);
    conn.execute_batch(
        "DROP TRIGGER world_ledger_post;
         INSERT INTO world_ledger (entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
         VALUES ('purchase:x', 'purchase', NULL, 500, 0, -500, 'i', '{}', 1);",
    )
    .unwrap();
    super::super::startup(&mut conn).unwrap();
    assert!(super::super::ledger_corrupt());
    assert_eq!((stored(&conn), paid(&conn)), (vec![], vec![]));
    let mut healthy = util::test_conn("milestones-corrupt-healthy");
    super::super::startup(&mut healthy).unwrap();
}

#[test]
fn moments_that_may_meet_a_corrupt_ledger_give_no_items() {
    let conn = util::test_conn("milestones-corrupt-items");
    let mut without = catalog::builtin().clone();
    without.items.retain(|item| !item.is_reward());
    deliver(&conn, "codex", 100, 1, 0);
    settle_from(&conn, &without, Moment::Payroll, NOW);
    assert!(stored(&conn).contains(&"delivery-100".to_string()), "both items are owed");
    let head = ledger::head(&conn).unwrap();
    // The layout and the team work on while the money is stopped, and a purchase gives its own item only.
    for moment in [Moment::Layout, Moment::Team(12), Moment::Purchase] {
        settle_from(&conn, &catalog_with_rewards(), moment, NOW);
        assert_eq!(ledger::head(&conn).unwrap(), head, "{moment:?} wrote into the ledger");
        assert!(ledger::inventory(&conn).unwrap().is_empty(), "{moment:?} gave an item");
    }
    assert!(stored(&conn).contains(&"team-12".to_string()), "badges are still given");
    settle_from(&conn, &catalog_with_rewards(), Moment::Startup, NOW);
    assert_eq!(ledger::inventory(&conn).unwrap().len(), 2, "given once a start found the ledger sound");
}

#[test]
fn a_members_entries_are_found_by_the_index() {
    let conn = util::test_conn("milestones-index");
    let plan = |sql: &str, values: &[&dyn rusqlite::ToSql]| -> String {
        conn.query_row(&format!("EXPLAIN QUERY PLAN {sql}"), values, |r| r.get(3)).unwrap()
    };
    let of_member = plan(&nth_sql("kind = 'salary'", true), &[&0, &"codex"]);
    assert!(of_member.contains("USING INDEX world_ledger_agent (agent_id=?)"), "{of_member}");
    assert!(!nth_sql("kind = 'salary'", false).contains("agent_id"));
}

#[test]
fn a_look_that_fails_takes_back_only_its_own_work() {
    let mut conn = util::test_conn("milestones-failure");
    // The second bonus of this look fails.
    conn.execute_batch(
        "CREATE TRIGGER refuse BEFORE INSERT ON world_ledger WHEN NEW.entry_key = 'milestone:tier3-clean-1'
         BEGIN SELECT RAISE(ABORT, 'refused'); END;",
    )
    .unwrap();
    let _ = (events::take_pending(), events::take_pending_milestones());
    let tx = conn.transaction().unwrap();
    deliver(&tx, "codex", 1, 3, 0);
    settle_from(&tx, catalog::builtin(), Moment::Payroll, NOW);
    tx.commit().unwrap();
    assert_eq!((stored(&conn), paid(&conn)), (vec![], vec![]), "neither rows nor coins");
    assert_eq!(ledger::balances(&conn).unwrap(), json!({ "treasury": 60, "members": { "codex": 240 } }), "the salary stays");
    assert_eq!((events::take_pending(), events::take_pending_milestones()), (vec![], vec![]));
    conn.execute_batch("DROP TRIGGER refuse;").unwrap();
    settle_from(&conn, catalog::builtin(), Moment::Payroll, NOW);
    assert_eq!(paid(&conn), [bonus("delivery-1", 200), bonus("tier3-clean-1", 300)], "the next look catches up");
}

#[test]
fn the_snapshot_lists_milestones_and_counts_each_member() {
    let conn = util::test_conn("milestones-snapshot");
    deliver(&conn, "codex", 1, 3, 0); // entry 1
    deliver(&conn, "codex", 1, 3, 1); // entry 2
    deliver(&conn, "claude", 1, 1, 0); // entry 3
    profile(&conn, "gemini", 77);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, 78);
    let fields = snapshot_fields(&conn).unwrap();
    let company: Vec<&Value> = fields["milestones"].as_array().unwrap().iter().filter(|m| m["agentId"].is_null()).collect();
    assert_eq!(
        company,
        [
            &json!({ "id": "delivery-1", "agentId": null, "achievedAt": 1001, "backfilled": false, "bonus": 200 }),
            &json!({ "id": "tier3-clean-1", "agentId": null, "achievedAt": 1001, "backfilled": false, "bonus": 300 }),
        ]
    );
    assert_eq!(
        fields["memberStats"],
        json!({
            "codex": { "deliveries": 2, "cleanTier3": 1, "reworkedDelivered": 1, "firstPaidAt": 1001, "joinedAt": null,
                       "badges": ["member-delivery-1", "member-clean-1", "member-rework-1"] },
            "claude": { "deliveries": 1, "cleanTier3": 0, "reworkedDelivered": 0, "firstPaidAt": 1003, "joinedAt": null,
                        "badges": ["member-delivery-1"] },
            "gemini": { "deliveries": 0, "cleanTier3": 0, "reworkedDelivered": 0, "firstPaidAt": null, "joinedAt": 77, "badges": [] },
        })
    );
    let key = |id: &str, agent: &str| (id.to_string(), agent.to_string());
    let event = event(&conn, &[key("delivery-1", ""), key("delivery-10", ""), key("member-clean-1", "codex")]).unwrap().unwrap();
    let ids: Vec<&Value> = event["milestones"].as_array().unwrap().iter().map(|m| &m["id"]).collect();
    assert_eq!(
        (event["type"].clone(), ids),
        (json!("WORLD_MILESTONE"), vec![&json!("delivery-1"), &json!("member-clean-1")]),
        "only what is stored"
    );
    assert_eq!(super::event(&conn, &[key("delivery-10", "")]).unwrap(), None);
}

#[test]
fn what_the_user_has_seen_is_kept_and_only_grows() {
    let mut conn = util::test_conn("milestones-seen");
    let seen = |conn: &Connection| snapshot_fields(conn).unwrap()["milestonesSeen"].clone();
    assert_eq!(seen(&conn), Value::Null, "never looked");
    assert_eq!(mark_seen(&mut conn, &json!({ "milestones": [] })).unwrap(), json!([]));
    assert_eq!(seen(&conn), json!([]), "looked, and there was nothing");

    deliver(&conn, "codex", 1, 3, 0);
    settle_from(&conn, catalog::builtin(), Moment::Payroll, 78);
    let company = json!({ "id": "delivery-1", "agentId": null });
    let member = json!({ "id": "member-delivery-1", "agentId": "codex" });
    let first =
        json!({ "milestones": [company, { "id": "delivery-10", "agentId": null }, { "id": "member-delivery-1", "agentId": "claude" }] });
    assert_eq!(mark_seen(&mut conn, &first).unwrap(), json!([company]), "what was not reached is left out");
    assert_eq!(mark_seen(&mut conn, &json!({ "milestones": [member, member] })).unwrap(), json!([company, member]), "added, once each");
    assert_eq!(mark_seen(&mut conn, &json!({ "milestones": [] })).unwrap(), json!([company, member]), "nothing is unseen again");
    assert_eq!(seen(&conn), json!([company, member]));

    let too_many: Vec<&Value> = std::iter::repeat_n(&company, 5001).collect();
    for body in [
        json!({}),
        json!([]),
        json!({ "milestones": {} }),
        json!({ "milestones": ["delivery-1"] }),
        json!({ "milestones": [{ "agentId": null }] }),
        json!({ "milestones": [{ "id": "delivery-1", "agentId": 3 }] }),
        json!({ "milestones": [{ "id": "delivery-1", "agentId": "" }] }),
        json!({ "milestones": too_many }),
    ] {
        let error = mark_seen(&mut conn, &body).unwrap_err();
        assert_eq!((error.status.as_u16(), error.code), (400, Some("INVALID_MILESTONES_SEEN")));
    }
    assert_eq!(seen(&conn), json!([company, member]), "a refused request changes nothing");

    // A row edited by hand: what can still be read is kept, the rest does not stop the user.
    crate::repo::write_setting(&conn, "world:milestones-seen:v1", &json!([company, 5])).unwrap();
    assert_eq!(mark_seen(&mut conn, &json!({ "milestones": [] })).unwrap(), json!([company]));
}

/// Working days until the treasury of the "normal user" (docs of block K6: six tier-2 deliveries a
/// day, one tier-3 delivery without a rework a day) has paid for each of `items`, bought in this order.
fn working_days(items: &[&str]) -> Vec<i64> {
    let daily = 6 * super::super::payroll::amounts(2).treasury;
    let bonuses = |day: i64| -> i64 {
        let reached = |d: &&Definition| match d.metric {
            Metric::Deliveries => 6 * day >= d.target,
            Metric::CleanTier3 => day >= d.target,
            _ => false,
        };
        definitions().iter().filter(|d| d.scope == Scope::Company).filter(reached).filter_map(|d| d.bonus).sum()
    };
    let mut spent = 0;
    items
        .iter()
        .map(|id| {
            spent += catalog::builtin().item(id).unwrap_or_else(|| panic!("no item {id}")).price;
            (1..).find(|day| daily * day + bonuses(*day) >= spent).unwrap()
        })
        .collect()
}

/// The pace the prices are set for (ruling: 20% to the treasury, the first room within 3 weeks,
/// the last after about 6 months, with 22 working days a month and basic furniture on the way).
#[test]
fn the_first_room_takes_under_three_weeks_and_all_six_about_half_a_year() {
    let way = [
        "furniture.plant-small",
        "furniture.plant-small",
        "furniture.books",
        "furniture.books",
        "furniture.table-lamp",
        "furniture.table-lamp",
        "furniture.doormat",
        "furniture.coat-rack",
        "furniture.radio",
        "furniture.teddy-bear",
        "room.open-plan",
        "furniture.lounge-sofa",
        "furniture.coffee-machine",
        "furniture.rug-round",
        "furniture.coffee-table",
        "room.lounge",
        "decor.floor.wood",
        "decor.wall.cream",
        "decor.light.warm",
        "furniture.kitchen-bar",
        "room.meeting-room",
        "furniture.meeting-table",
        "furniture.television",
        "room.rooftop",
        "room.lobby",
        "room.executive",
    ];
    let days = working_days(&way);
    let rooms: Vec<i64> = layout::ROOM_CHAIN.iter().map(|room| days[way.iter().position(|id| id == room).unwrap()]).collect();
    assert_eq!(rooms, [9, 25, 49, 84, 99, 131], "the days in the table of block K6");
    assert!(rooms[0] <= 15, "the first room within three weeks: {rooms:?}");
    assert!((121..=143).contains(&rooms[5]), "the last after five and a half to six and a half months: {rooms:?}");
}
