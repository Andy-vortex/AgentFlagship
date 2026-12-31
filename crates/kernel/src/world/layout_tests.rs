//! Tests of `layout.rs`.

use rusqlite::params;

use super::*;

/// An item of the treasury (or of `owner`) with the ledger entry its foreign key needs. The ledger
/// row is written before any balance exists, so the trigger is dropped by the caller first.
fn own(conn: &Connection, n: u32, item: &str, owner: &str) -> String {
    let id = format!("own_{n:016x}");
    let agent = owner.strip_prefix("member:");
    let (member, treasury) = if agent.is_some() { (-100, 0) } else { (0, -100) };
    conn.execute(
        "INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, item_id, request_json, created_at)
         VALUES (?, ?, 'purchase', ?, 100, ?, ?, ?, '{}', 1)",
        params![n, format!("purchase:{n}"), agent, member, treasury, item],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at) VALUES (?, ?, ?, ?, 1)",
        params![id, item, owner, n],
    )
    .unwrap();
    id
}

fn office(label: &str) -> util::TestConn {
    let conn = util::test_conn(label);
    conn.execute_batch("DROP TRIGGER world_ledger_post;").unwrap();
    conn
}

/// A piece of furniture of the catalog with this footprint.
fn furniture(w: u32, d: u32) -> &'static str {
    let found = catalog::builtin()
        .items
        .iter()
        .find(|i| i.category == Category::Furniture && i.footprint.as_ref().is_some_and(|f| (f.w, f.d) == (w, d)));
    &found.unwrap_or_else(|| panic!("the catalog has a {w} × {d} piece")).id
}

fn decor(slot: DecorSlot, skip: usize) -> &'static str {
    &catalog::builtin().items.iter().filter(|i| i.decor_slot == Some(slot)).nth(skip).expect("the catalog has enough decor").id
}

fn at(col: i64, row: i64, rotation: i64, revision: i64) -> Value {
    json!({ "col": col, "row": row, "rotation": rotation, "revision": revision })
}

fn code(result: ApiResult<(Value, bool)>) -> (u16, &'static str) {
    let error = result.expect_err("refused");
    (error.status.as_u16(), error.code.unwrap_or_default())
}

#[test]
fn a_piece_is_placed_moved_turned_and_put_away_with_one_revision_per_real_change() {
    let mut conn = office("layout-place");
    let piece = own(&conn, 1, furniture(1, 1), TREASURY);
    let empty = json!({ "level": 0, "placements": [], "decor": {}, "revision": 0 });
    assert_eq!(layout(&conn).unwrap(), empty);

    let (first, changed) = place(&mut conn, &piece, &at(0, 10, 0, 0)).unwrap();
    assert!(changed);
    let spot = |col: i64, row: i64, rotation: i64| json!([{ "ownedId": piece, "itemId": furniture(1, 1), "col": col, "row": row, "rotation": rotation }]);
    assert_eq!(first, json!({ "level": 0, "placements": spot(0, 10, 0), "decor": {}, "revision": 1 }));
    assert_eq!(layout(&conn).unwrap(), first);

    // The same place again, with the revision of the first try: a retry changes nothing and succeeds.
    assert_eq!(place(&mut conn, &piece, &at(0, 10, 0, 0)).unwrap(), (first.clone(), false));
    let (moved, changed) = place(&mut conn, &piece, &at(1, 11, 90, 1)).unwrap();
    assert_eq!((moved["placements"].clone(), moved["revision"].clone(), changed), (spot(1, 11, 90), json!(2), true));

    let (away, changed) = put_away(&mut conn, &piece, 2).unwrap();
    assert_eq!((away["placements"].clone(), away["revision"].clone(), changed), (json!([]), json!(3), true));
    assert_eq!(put_away(&mut conn, &piece, 2).unwrap(), (away.clone(), false), "already in storage: retry with stale revision succeeds");
    assert_eq!(put_away(&mut conn, "own_00000000000000ff", 0).unwrap(), (away, false), "an item nobody owns stands nowhere");
}

#[test]
fn a_stale_revision_is_refused_and_changes_nothing() {
    let mut conn = office("layout-conflict");
    let (a, b) = (own(&conn, 1, furniture(1, 1), TREASURY), own(&conn, 2, furniture(1, 1), TREASURY));
    place(&mut conn, &a, &at(0, 10, 0, 0)).unwrap();
    let before = layout(&conn).unwrap();
    for (piece, seen) in [(&b, 0), (&b, 2), (&a, 0)] {
        assert_eq!(code(place(&mut conn, piece, &at(3, 13, 0, seen))), (409, "LAYOUT_CONFLICT"), "{piece} {seen}");
    }
    assert_eq!(layout(&conn).unwrap(), before);
    place(&mut conn, &b, &at(3, 13, 0, 1)).unwrap();
}

#[test]
fn refusals_have_their_codes_and_change_nothing() {
    let mut conn = office("layout-refusals");
    let piece = own(&conn, 1, furniture(1, 1), TREASURY);
    let floor = own(&conn, 2, decor(DecorSlot::Floor, 0), TREASURY);
    let shirt = own(&conn, 3, "apparel.top.shirt-red", "member:codex");
    let members = own(&conn, 4, furniture(1, 1), "member:codex");
    let good = at(0, 10, 0, 0);
    let without = |field: &str| {
        let mut body = good.clone();
        body.as_object_mut().unwrap().remove(field);
        body
    };
    let cases: Vec<(&str, Value, u16, &str)> = vec![
        ("own_XYZ", good.clone(), 400, INVALID),
        (&piece, json!([]), 400, INVALID),
        (&piece, without("col"), 400, INVALID),
        (&piece, without("row"), 400, INVALID),
        (&piece, without("rotation"), 400, INVALID),
        (&piece, without("revision"), 400, INVALID),
        (&piece, json!({ "col": 0.5, "row": 10, "rotation": 0, "revision": 0 }), 400, INVALID),
        (&piece, json!({ "col": "0", "row": 10, "rotation": 0, "revision": 0 }), 400, INVALID),
        (&piece, at(0, 10, 45, 0), 400, INVALID),
        (&piece, at(0, 10, 0, -1), 400, INVALID),
        ("own_00000000000000ff", good.clone(), 404, "OWNED_ITEM_NOT_FOUND"),
        (&floor, good.clone(), 400, "NOT_PLACEABLE"),
        (&shirt, good.clone(), 400, "NOT_PLACEABLE"),
        (&members, good.clone(), 400, "NOT_PLACEABLE"),
    ];
    for (id, body, status, expected) in cases {
        assert_eq!(code(place(&mut conn, id, &body)), (status, expected), "{id} {body}");
    }
    assert_eq!(code(put_away(&mut conn, "own_XYZ", 0)), (400, INVALID));
    assert_eq!(code(put_away(&mut conn, &piece, -1)), (400, INVALID));
    assert_eq!(layout(&conn).unwrap(), json!({ "level": 0, "placements": [], "decor": {}, "revision": 0 }));
}

#[test]
fn pieces_stay_inside_the_room_and_off_the_built_in_furniture_turned_or_not() {
    let mut conn = office("layout-room");
    let wide = own(&conn, 1, furniture(2, 1), TREASURY);
    // Level 0 is 18 × 16 cells; its last two columns are free in the front row.
    let refused = [(-1, 10), (0, -1), (17, 15), (18, 0), (0, 16), (i64::MAX, 0), (0, i64::MAX), (i64::MIN, 0), (0, 0), (4, 4)];
    for (col, row) in refused {
        assert_eq!(code(place(&mut conn, &wide, &at(col, row, 0, 0))), (409, "PLACEMENT_OUT_OF_ROOM"), "{col} {row}");
    }
    assert_eq!(code(place(&mut conn, &wide, &at(17, 15, 90, 0))), (409, "PLACEMENT_OUT_OF_ROOM"), "turned: one column, two rows");
    place(&mut conn, &wide, &at(16, 15, 180, 0)).unwrap();
    place(&mut conn, &wide, &at(17, 14, 270, 1)).unwrap();
}

/// The room grows: a piece standing where the bigger room has furniture stays, may be put away or
/// moved to a free cell, and may not be put back there.
#[test]
fn a_piece_the_bigger_room_has_no_place_for_stays_until_it_is_put_away() {
    let mut conn = office("layout-grown");
    let (small, big) = (grid(0), grid(1));
    let (col, row) = (0..small.rows)
        .flat_map(|r| (0..small.cols).map(move |c| (c, r)))
        .find(|&(c, r)| small.takes(c, r, 1, 1) && !big.takes(c, r, 1, 1))
        .expect("level 1 takes some cells of level 0");
    let piece = own(&conn, 1, furniture(1, 1), TREASURY);
    place(&mut conn, &piece, &at(col, row, 0, 0)).unwrap();
    own(&conn, 2, "room.open-plan", TREASURY);
    let grown = layout(&conn).unwrap();
    assert_eq!((grown["level"].clone(), grown["revision"].clone()), (json!(1), json!(1)), "a room raises the level, not the revision");
    assert_eq!((grown["placements"][0]["col"].clone(), grown["placements"][0]["row"].clone()), (json!(col), json!(row)));
    assert_eq!(code(place(&mut conn, &piece, &at(col, row, 90, 1))), (409, "PLACEMENT_OUT_OF_ROOM"));
    put_away(&mut conn, &piece, 1).unwrap();
    assert_eq!(code(place(&mut conn, &piece, &at(col, row, 0, 2))), (409, "PLACEMENT_OUT_OF_ROOM"));
}

#[test]
fn at_most_120_pieces_stand_and_a_full_office_can_still_be_rearranged() {
    let mut conn = office("layout-limit");
    let last = own(&conn, 1000, furniture(1, 1), TREASURY);
    let first = own(&conn, 1, furniture(1, 1), TREASURY);
    place(&mut conn, &first, &at(0, 10, 0, 0)).unwrap();
    for n in 2..=119 {
        let id = own(&conn, n, furniture(1, 1), TREASURY);
        conn.execute("INSERT INTO world_placements VALUES (?, 0, 10, 0, 1)", [id]).unwrap();
    }
    place(&mut conn, &last, &at(1, 10, 0, 1)).expect("the 120th piece");
    let one_more = own(&conn, 1001, furniture(1, 1), TREASURY);
    assert_eq!(code(place(&mut conn, &one_more, &at(2, 10, 0, 2))), (409, "PLACEMENT_LIMIT"));
    place(&mut conn, &first, &at(3, 10, 0, 2)).expect("moving is no new piece");
    put_away(&mut conn, &last, 3).unwrap();
    place(&mut conn, &one_more, &at(2, 10, 0, 4)).expect("one was put away");
}

#[test]
fn decor_is_chosen_replaced_and_cleared_per_place() {
    let mut conn = office("layout-decor");
    let floors = [own(&conn, 1, decor(DecorSlot::Floor, 0), TREASURY), own(&conn, 2, decor(DecorSlot::Floor, 1), TREASURY)];
    let wall = own(&conn, 3, decor(DecorSlot::Wall, 0), TREASURY);
    let plant = own(&conn, 4, furniture(1, 1), TREASURY);
    let members = own(&conn, 5, decor(DecorSlot::Floor, 0), "member:codex");
    let wear = |id: &str, rev: i64| json!({ "ownedId": id, "revision": rev });

    let (one, changed) = choose_decor(&mut conn, "floor", &wear(&floors[0], 0)).unwrap();
    let item = catalog::entry(decor(DecorSlot::Floor, 0)).unwrap();
    assert!(changed);
    assert_eq!(one["decor"], json!({ "floor": { "ownedId": floors[0], "itemId": item.id, "assetKey": item.asset_key } }));
    assert_eq!(
        choose_decor(&mut conn, "floor", &wear(&floors[0], 0)).unwrap(),
        (one, false),
        "the same floor again, even with stale revision"
    );
    choose_decor(&mut conn, "wall", &wear(&wall, 1)).unwrap();
    let (two, _) = choose_decor(&mut conn, "floor", &wear(&floors[1], 2)).unwrap();
    assert_eq!((two["decor"]["floor"]["ownedId"].clone(), two["revision"].clone()), (json!(floors[1]), json!(3)));
    assert_eq!(two["decor"]["wall"]["ownedId"], json!(wall), "the wall is kept");

    for (slot, body, status, expected) in [
        ("floor", wear(&wall, 3), 400, "DECOR_SLOT_MISMATCH"),
        ("floor", wear(&plant, 3), 400, "DECOR_SLOT_MISMATCH"),
        ("floor", wear(&members, 3), 400, "DECOR_SLOT_MISMATCH"),
        ("floor", wear("own_00000000000000ff", 3), 404, "OWNED_ITEM_NOT_FOUND"),
        ("floor", wear("own_XYZ", 3), 400, INVALID),
        ("floor", json!({}), 400, INVALID),
        ("floor", json!({ "ownedId": floors[0] }), 400, INVALID),
        ("floor", json!({ "ownedId": floors[0], "revision": -1 }), 400, INVALID),
        ("floor", json!({ "ownedId": floors[0], "revision": 1.5 }), 400, INVALID),
        ("floor", json!({ "ownedId": floors[0], "revision": "3" }), 400, INVALID),
        ("floor", wear(&floors[0], 2), 409, "LAYOUT_CONFLICT"),
        ("floor", wear(&floors[0], 4), 409, "LAYOUT_CONFLICT"),
        ("ceiling", wear(&floors[0], 3), 400, INVALID),
    ] {
        assert_eq!(code(choose_decor(&mut conn, slot, &body)), (status, expected), "{slot} {body}");
    }
    assert_eq!(code(clear_decor(&mut conn, "ceiling", 3)), (400, INVALID));
    assert_eq!(code(clear_decor(&mut conn, "floor", -1)), (400, INVALID));
    assert_eq!(code(clear_decor(&mut conn, "floor", 2)), (409, "LAYOUT_CONFLICT"));
    assert_eq!(code(clear_decor(&mut conn, "floor", 4)), (409, "LAYOUT_CONFLICT"));
    assert_eq!(layout(&conn).unwrap(), two);

    let (cleared, changed) = clear_decor(&mut conn, "floor", 3).unwrap();
    assert!(changed);
    assert_eq!((cleared["decor"].as_object().unwrap().len(), cleared["revision"].clone()), (1, json!(4)));
    assert_eq!(clear_decor(&mut conn, "floor", 3).unwrap(), (cleared, false), "already default: retry with stale revision succeeds");
}

#[test]
fn query_revision_requires_non_negative_integer() {
    let parse = |entries: &[(&str, &str)]| {
        let map: HashMap<String, String> = entries.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        query_revision(&map)
    };
    assert_eq!(parse(&[("revision", "0")]).unwrap(), 0);
    assert_eq!(parse(&[("revision", "42")]).unwrap(), 42);
    for bad in [
        &[][..],
        &[("revision", "")][..],
        &[("revision", "-1")][..],
        &[("revision", "1.5")][..],
        &[("revision", "abc")][..],
        &[("revision", "+1")][..],
        &[("revision", " 1")][..],
        &[("revision", "99999999999999999999999")][..],
    ] {
        let err = parse(bad).expect_err("must be refused");
        assert_eq!((err.status.as_u16(), err.code), (400, Some(INVALID)), "{bad:?}");
    }
}

#[test]
fn late_put_away_choose_decor_and_clear_decor_are_refused_without_side_effects() {
    let mut conn = office("layout-late-changes");
    let piece = own(&conn, 1, furniture(1, 1), TREASURY);
    let other_piece = own(&conn, 2, furniture(1, 1), TREASURY);
    let floor_a = own(&conn, 3, decor(DecorSlot::Floor, 0), TREASURY);
    let floor_b = own(&conn, 4, decor(DecorSlot::Floor, 1), TREASURY);
    let wall = own(&conn, 5, decor(DecorSlot::Wall, 0), TREASURY);

    let ledger_count = |c: &Connection| -> i64 { c.query_row("SELECT count(*) FROM world_ledger", [], |r| r.get(0)).unwrap() };
    let milestone_ids = |c: &Connection| -> Vec<String> {
        let mut stmt = c.prepare("SELECT milestone_id FROM world_milestones ORDER BY milestone_id").unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap()
    };

    // 1. Late put_away: A sees revision 1 (piece stands at (0,10)), B moves piece to (1,10) -> rev 2.
    // A's late put_away(rev 1) must be 409 LAYOUT_CONFLICT; piece stays at (1,10) and rev stays 2.
    place(&mut conn, &piece, &at(0, 10, 0, 0)).unwrap();
    let seen_by_a = layout(&conn).unwrap()["revision"].as_i64().unwrap();
    assert_eq!(seen_by_a, 1);
    let after_b_move = place(&mut conn, &piece, &at(1, 10, 90, seen_by_a)).unwrap().0;
    let (ledger_before, ms_before) = (ledger_count(&conn), milestone_ids(&conn));
    assert_eq!(code(put_away(&mut conn, &piece, seen_by_a)), (409, "LAYOUT_CONFLICT"));
    assert_eq!(layout(&conn).unwrap(), after_b_move);
    assert_eq!((ledger_count(&conn), milestone_ids(&conn)), (ledger_before, ms_before));

    // 2. Late choose_decor: A sees rev 2 (no decor yet), B places other_piece -> rev 3.
    // A's late choose_decor(rev 2) must be 409 LAYOUT_CONFLICT, and MUST NOT trigger `first-decor` milestone or ledger writes.
    let seen_before_decor = after_b_move["revision"].as_i64().unwrap();
    let after_b_place = place(&mut conn, &other_piece, &at(2, 10, 0, seen_before_decor)).unwrap().0;
    let (ledger_before, ms_before) = (ledger_count(&conn), milestone_ids(&conn));
    assert!(!ms_before.contains(&"first-decor".to_string()));
    assert_eq!(
        code(choose_decor(&mut conn, "floor", &json!({ "ownedId": floor_a, "revision": seen_before_decor }))),
        (409, "LAYOUT_CONFLICT")
    );
    assert_eq!(layout(&conn).unwrap(), after_b_place);
    assert_eq!((ledger_count(&conn), milestone_ids(&conn)), (ledger_before, ms_before));

    // 3. Late clear_decor: B chooses floor_a (rev 4), A sees rev 4, B replaces with floor_b (rev 5) and adds wall (rev 6).
    // A's late clear_decor(rev 4) must be 409 LAYOUT_CONFLICT; floor_b and wall stay, rev stays 6.
    let rev_4 = choose_decor(&mut conn, "floor", &json!({ "ownedId": floor_a, "revision": 3 })).unwrap().0["revision"].as_i64().unwrap();
    assert_eq!(rev_4, 4);
    choose_decor(&mut conn, "floor", &json!({ "ownedId": floor_b, "revision": rev_4 })).unwrap();
    let after_b_decor = choose_decor(&mut conn, "wall", &json!({ "ownedId": wall, "revision": 5 })).unwrap().0;
    assert_eq!(after_b_decor["revision"], 6);
    let (ledger_before, ms_before) = (ledger_count(&conn), milestone_ids(&conn));
    assert_eq!(code(clear_decor(&mut conn, "floor", rev_4)), (409, "LAYOUT_CONFLICT"));
    assert_eq!(layout(&conn).unwrap(), after_b_decor);
    assert_eq!((ledger_count(&conn), milestone_ids(&conn)), (ledger_before, ms_before));
}

#[test]
fn the_level_counts_the_rooms_in_their_order_without_a_gap() {
    let conn = office("layout-level");
    let mut ledger = 0;
    let mut buy = |item: &str, owner: &str| {
        ledger += 1;
        own(&conn, ledger, item, owner);
        level(&conn).unwrap()
    };
    assert_eq!(buy("room.lounge", TREASURY), 0, "the second without the first");
    assert_eq!(buy("room.open-plan", "member:codex"), 0, "a member's room is none");
    assert_eq!(buy("room.open-plan", TREASURY), 2);
    assert_eq!(["room.meeting-room", "room.rooftop", "room.lobby", "room.executive"].map(|room| buy(room, TREASURY)), [3, 4, 5, 6]);
    // The rooms the catalog sells are the beginning of the chain, in the order it requires.
    let sold: Vec<&Item> = catalog::builtin().items.iter().filter(|i| i.category == Category::Room).collect();
    assert!(!sold.is_empty());
    for (i, room) in sold.iter().enumerate() {
        assert_eq!(room.id, ROOM_CHAIN[i]);
        assert_eq!(room.requires(), if i == 0 { vec![] } else { vec![ROOM_CHAIN[i - 1].to_string()] });
    }
}

/// The table is well formed for every level, fits the cell columns' CHECKs and leaves room for furniture.
#[test]
fn the_grid_of_every_level_is_whole_and_within_the_database_columns() {
    let file: GridFile = serde_json::from_str(GRID_SOURCE).unwrap();
    assert_eq!(file.levels.iter().map(|g| g.level).collect::<Vec<_>>(), (0..=ROOM_CHAIN.len()).collect::<Vec<_>>());
    for g in &file.levels {
        assert!(g.cols <= 30 && g.rows <= 28, "level {}", g.level);
        assert_eq!(g.cells.len() as i64, g.rows);
        assert!(g.cells.iter().all(|row| row.len() as i64 == g.cols && row.bytes().all(|b| b == b'.' || b == b'#')));
        assert!(g.cells.iter().any(|row| row.contains('.')));
    }
}

#[test]
fn the_snapshot_counts_the_rows_the_upgrade_set_aside() {
    let conn = office("layout-quarantined");
    assert_eq!(quarantined(&conn).unwrap(), 0);
    conn.execute_batch(
        "INSERT INTO world_quarantine (source_table, row_json, reason, quarantined_at)
         VALUES ('world_owned_items', '{}', 'ledger entry missing', 1), ('member_equipment', '{}', 'owned item missing', 1);",
    )
    .unwrap();
    assert_eq!(quarantined(&conn).unwrap(), 2);
}
