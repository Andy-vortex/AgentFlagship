//! The rules of the 2027 catalog structure (gear, facilities, pets, seasons, rewards, sets).

use super::check::check_with_counts;
use super::tests::{assert_refused, at, broken, source_value};
use super::*;

/// The catalog without its own sets, for tests that define others.
fn drop_sets(value: &mut Value) {
    value.as_object_mut().unwrap().remove("sets");
    for item in value["items"].as_array_mut().unwrap() {
        item.as_object_mut().unwrap().remove("sets");
    }
}

fn with_items(extra: Vec<Value>, sets: Option<Value>) -> Vec<String> {
    let mut value = source_value();
    let mut counts = EXPECTED_COUNTS;
    let items = value["items"].as_array_mut().unwrap();
    for item in extra {
        if let Some(cat_str) = item.get("category").and_then(Value::as_str)
            && let Some((_, count)) = counts.iter_mut().find(|(c, _)| c.as_str() == cat_str)
        {
            *count += 1;
        }
        items.push(item);
    }
    if let Some(sets) = sets {
        value["sets"] = sets;
    }
    match parse(&value.to_string()) {
        Err(error) => vec![error],
        Ok(catalog) => check_with_counts(&catalog, &counts),
    }
}

fn join_problems(problems: Vec<String>) -> String {
    assert!(!problems.is_empty(), "expected problems, got none");
    problems.join("; ")
}

fn gear_item() -> Value {
    serde_json::json!({
        "id": "gear.chair.sample",
        "category": "gear",
        "name": "工学坐垫",
        "price": 120,
        "payer": "member",
        "slot": "chair",
        "stackable": false,
        "assetKey": "chair.sample.default"
    })
}

fn facility_item() -> Value {
    serde_json::json!({
        "id": "facility.tea-corner",
        "category": "facility",
        "name": "茶水角",
        "price": 2500,
        "payer": "treasury",
        "stackable": false,
        "requires": ["room.lounge"],
        "assetKey": "facility.tea-corner.default"
    })
}

fn pet_item() -> Value {
    serde_json::json!({
        "id": "pet.hamster",
        "category": "pet",
        "name": "仓鼠",
        "price": 1200,
        "payer": "treasury",
        "stackable": false,
        "requires": ["facility.tea-corner"],
        "assetKey": "pet.hamster.default"
    })
}

#[test]
fn the_2027_3_items_use_the_new_fields_where_they_belong() {
    let loaded_catalog = load().unwrap();
    assert!(check(loaded_catalog).is_empty());
    assert_eq!(loaded_catalog.items.len(), EXPECTED_COUNTS.iter().map(|(_, n)| n).sum::<usize>());
    // The sets: what is worn of one is for different places, so it can be put on as a whole (block U12b).
    let sets = loaded_catalog.sets.as_ref().unwrap();
    assert_eq!(sets.len(), EXPECTED_SETS);
    for set in sets {
        let pieces: Vec<_> = loaded_catalog.items.iter().filter(|i| i.sets.iter().flatten().any(|s| *s == set.id)).collect();
        assert!(pieces.len() >= 4, "{} has {} pieces", set.id, pieces.len());
        let worn: Vec<_> = pieces.iter().filter(|i| i.category == Category::Apparel).collect();
        let slots: std::collections::BTreeSet<String> = worn.iter().map(|i| format!("{:?}", i.slot)).collect();
        assert_eq!(slots.len(), worn.len(), "{}: two pieces for one place", set.id);
    }
    for item in &loaded_catalog.items {
        assert!(item.decorative.is_none());
        assert_eq!(item.zone.is_some(), item.category == Category::Furniture, "{}", item.id);
    }
    for (cat, count) in EXPECTED_COUNTS {
        assert_eq!(loaded_catalog.items.iter().filter(|i| i.category == cat).count(), count);
    }
    // The facilities (block U10): each needs the expansion whose floor it stands on.
    let facilities: Vec<_> = loaded_catalog.items.iter().filter(|i| i.category == Category::Facility).collect();
    assert!(facilities.iter().all(|i| i.requires.as_ref().is_some_and(|r| r.len() == 1 && r[0].starts_with("room."))));
    let rewards: Vec<&str> = loaded_catalog.items.iter().filter(|i| i.is_reward()).map(|i| i.id.as_str()).collect();
    assert_eq!(rewards, ["apparel.desk.trophy-100", "furniture.opening-plaque", "furniture.golden-sign", "furniture.statue-1000"]);
    assert_eq!(serde_json::to_value(builtin()).unwrap(), source_value());
    assert_eq!(serde_json::to_string(catalog()).unwrap(), serde_json::to_string(&source_value()).unwrap());
}

#[test]
fn every_season_has_apparel_furniture_and_decor_and_a_set() {
    let seasons = [
        ("new-year", "01-10", "02-28"),
        ("blossom", "03-10", "04-20"),
        ("summer", "06-01", "08-31"),
        ("mid-autumn", "09-01", "10-10"),
        ("halloween", "10-10", "11-10"),
        ("christmas", "12-01", "01-10"),
    ];
    let items = &load().unwrap().items;
    let mut seasonal = 0;
    for (set, from, to) in seasons {
        let sold: Vec<&Item> = items.iter().filter(|i| i.availability.as_ref().is_some_and(|a| a.from == from && a.to == to)).collect();
        seasonal += sold.len();
        assert!(sold.len() >= 3, "{set}: {} items", sold.len());
        for category in [Category::Apparel, Category::Furniture, Category::Decor] {
            assert!(sold.iter().any(|i| i.category == category), "{set}: {category:?}");
        }
        assert!(sold.iter().filter(|i| i.sets.iter().flatten().any(|s| s == set)).count() >= 2, "{set}");
    }
    assert_eq!(seasonal, items.iter().filter(|i| i.availability.is_some()).count(), "no item has dates of its own");
    assert_eq!(seasonal, 39);
}

#[test]
fn a_whole_set_can_be_worn_and_put_up_at_once() {
    let catalog = load().unwrap();
    for set in catalog.sets.iter().flatten() {
        let members: Vec<&Item> = catalog.items.iter().filter(|i| i.sets.iter().flatten().any(|s| *s == set.id)).collect();
        assert!(members.len() >= 4, "{}: {} items", set.id, members.len());
        assert!(set.description.is_some(), "{}", set.id);
        let mut places = std::collections::HashSet::new();
        for item in &members {
            let place = item.slot.clone().or(item.decor_slot.map(|slot| format!("{slot:?}")));
            assert!(place.is_none_or(|place| places.insert(place)), "{}: two items for the place of {}", set.id, item.id);
        }
    }
    // The twelve sets that do not depend on the time of the year can be completed on any day.
    for set in catalog.sets.iter().flatten().take(12) {
        let year_round = |i: &&Item| i.availability.is_none();
        let mut members = catalog.items.iter().filter(|i| i.sets.iter().flatten().any(|s| *s == set.id));
        assert!(members.all(|i| year_round(&i)), "{}", set.id);
    }
}

#[test]
fn gear_facility_and_pet_are_paid_and_priced_by_their_rules() {
    assert_eq!(with_items(vec![gear_item(), facility_item(), pet_item()], None), Vec::<String>::new());

    let mut bad = gear_item();
    bad["payer"] = "treasury".into();
    assert_refused(&join_problems(with_items(vec![bad], None)), "Gear is paid by Member, not Treasury");

    let mut bad = facility_item();
    bad["payer"] = "member".into();
    assert_refused(&join_problems(with_items(vec![bad], None)), "Facility is paid by Treasury, not Member");

    for (price, msg) in [(90, "the price 90 is outside 100..=800"), (810, "outside 100..=800")] {
        let mut bad = gear_item();
        bad["price"] = price.into();
        assert_refused(&join_problems(with_items(vec![bad], None)), msg);
    }
    for price in [1490, 6010] {
        let mut bad = facility_item();
        bad["price"] = price.into();
        assert_refused(&join_problems(with_items(vec![bad], None)), "outside 1500..=6000");
    }
    for price in [790, 3010] {
        let mut bad = pet_item();
        bad["price"] = price.into();
        assert_refused(&join_problems(with_items(vec![facility_item(), bad], None)), "outside 800..=3000");
    }
}

#[test]
fn slots_for_apparel_and_gear() {
    let cup = serde_json::json!({
        "id": "apparel.hand.cup",
        "category": "apparel",
        "name": "马克杯",
        "price": 80,
        "payer": "member",
        "slot": "hand",
        "stackable": false,
        "assetKey": "hand.cup.default"
    });
    assert_eq!(with_items(vec![cup], None), Vec::<String>::new());

    let mut no_slot = gear_item();
    no_slot.as_object_mut().unwrap().remove("slot");
    assert_refused(&join_problems(with_items(vec![no_slot], None)), "gear needs a slot");

    let mut bad_gear_slot = gear_item();
    bad_gear_slot["slot"] = "top".into();
    assert_refused(&join_problems(with_items(vec![bad_gear_slot], None)), "\"top\" is not a gear slot");

    assert_refused(&broken(|v| at(v, "apparel.top.shirt-red")["slot"] = "chair".into()), "\"chair\" is not an apparel slot");

    let mut fac_slot = facility_item();
    fac_slot["slot"] = "chair".into();
    assert_refused(&join_problems(with_items(vec![fac_slot], None)), "only apparel and gear have a slot");

    let mut bad_id = gear_item();
    bad_id["id"] = "gear.cushion".into();
    assert_refused(&join_problems(with_items(vec![bad_id], None)), "the id does not start with gear.chair.");

    let mut bad_key = gear_item();
    bad_key["assetKey"] = "gear.cushion.default".into();
    assert_refused(&join_problems(with_items(vec![bad_key], None)), "does not start with \"chair\"");

    let gear: Item = serde_json::from_value(gear_item()).unwrap();
    assert!(gear.fits_slot("chair"));
    assert!(gear.apparel_slot().is_none());
    assert_eq!(gear.equipment_slot(), Some("chair"));
}

#[test]
fn decor_can_use_the_window() {
    let sea = serde_json::json!({
        "id": "decor.window.lake",
        "category": "decor",
        "name": "湖景窗",
        "price": 600,
        "payer": "treasury",
        "decorSlot": "window",
        "stackable": false,
        "assetKey": "decor.window.lake"
    });
    assert_eq!(with_items(vec![sea], None), Vec::<String>::new());
    assert_refused(&broken(|v| at(v, "decor.floor.wood")["decorSlot"] = "door".into()), "does not match WorldCatalog");
}

#[test]
fn availability_is_a_season_of_month_days() {
    let mut value = source_value();
    at(&mut value, "furniture.radio")["availability"] = serde_json::json!({ "from": "12-01", "to": "01-15" });
    assert!(parse_and_check(&value.to_string()).is_ok());

    assert_refused(
        &broken(|v| at(v, "room.open-plan")["availability"] = serde_json::json!({ "from": "12-01", "to": "01-15" })),
        "availability is only for apparel, gear, furniture and decor",
    );
    for bad in ["13-01", "00-10", "02-29", "04-31", "12-32", "1-01", "12-1", "1201", "12/01"] {
        assert_refused(
            &broken(|v| at(v, "furniture.radio")["availability"] = serde_json::json!({ "from": bad, "to": "01-15" })),
            "is not a day of the year as MM-DD",
        );
    }
    assert_refused(
        &broken(|v| at(v, "furniture.radio")["availability"] = serde_json::json!({ "from": "05-01", "to": "05-01" })),
        "availability starts and ends on the same day",
    );
    assert_refused(
        &broken(|v| at(v, "furniture.radio")["availability"] = serde_json::json!({ "from": "03-01", "to": "05-31", "year": 2027 })),
        "unknown field",
    );

    let winter = Availability { from: "12-01".into(), to: "01-15".into() };
    for (m, d) in [(12, 1), (12, 31), (1, 1), (1, 15)] {
        assert!(winter.contains(m, d), "{m}-{d}");
    }
    for (m, d) in [(11, 30), (1, 16), (6, 1)] {
        assert!(!winter.contains(m, d), "{m}-{d}");
    }
    let spring = Availability { from: "03-01".into(), to: "05-31".into() };
    assert!(spring.contains(3, 1) && spring.contains(5, 31));
    assert!(!spring.contains(2, 28) && !spring.contains(6, 1));
    assert_eq!(month_day("02-28"), Some((2, 28)));
    assert_eq!(month_day("02-29"), None);
}

#[test]
fn a_reward_item_is_shown_but_never_sold() {
    let trophy = serde_json::json!({
        "id": "apparel.desk.trophy-200",
        "category": "apparel",
        "name": "二百单奖杯",
        "price": 300,
        "payer": "member",
        "slot": "desk",
        "stackable": false,
        "reward": true,
        "assetKey": "desk.trophy.two-hundred"
    });
    assert_eq!(with_items(vec![trophy.clone()], None), Vec::<String>::new());
    let parsed: Item = serde_json::from_value(trophy.clone()).unwrap();
    assert!(parsed.is_reward() && !parsed.is_purchasable());

    assert_refused(&broken(|v| at(v, "furniture.radio")["reward"] = false.into()), "reward is written only when true");

    let mut g = gear_item();
    g["reward"] = true.into();
    assert_refused(&join_problems(with_items(vec![g], None)), "reward is only for apparel, furniture and decor");
    assert_refused(&broken(|v| at(v, "room.open-plan")["reward"] = true.into()), "reward is only for apparel, furniture and decor");
    let mut f = facility_item();
    f["reward"] = true.into();
    assert_refused(&join_problems(with_items(vec![f], None)), "reward is only for apparel, furniture and decor");
    let mut p = pet_item();
    p["reward"] = true.into();
    assert_refused(&join_problems(with_items(vec![facility_item(), p], None)), "reward is only for apparel, furniture and decor");
    assert_refused(&broken(|v| at(v, "character.male-a")["reward"] = true.into()), "reward is only for apparel, furniture and decor");

    assert_refused(&broken(|v| at(v, "furniture.books")["reward"] = true.into()), "a reward item does not stack");
    assert_refused(
        &broken(|v| {
            at(v, "furniture.radio")["reward"] = true.into();
            at(v, "furniture.radio")["availability"] = serde_json::json!({ "from": "03-01", "to": "05-31" });
        }),
        "a reward item has no requires, availability or sets",
    );
    assert_refused(
        &broken(|v| {
            v["sets"] = serde_json::json!([{ "id": "s1", "name": "套装一" }]);
            at(v, "furniture.radio")["reward"] = true.into();
            at(v, "furniture.radio")["sets"] = serde_json::json!(["s1"]);
        }),
        "a reward item has no requires, availability or sets",
    );
    assert_refused(
        &broken(|v| {
            at(v, "furniture.radio")["reward"] = true.into();
            at(v, "furniture.radio")["requires"] = serde_json::json!(["room.open-plan"]);
        }),
        "a reward item has no requires, availability or sets",
    );
    assert_refused(
        &broken(|v| {
            at(v, "furniture.radio")["reward"] = true.into();
            at(v, "furniture.speaker")["requires"] = serde_json::json!(["furniture.radio"]);
        }),
        "which is a reward",
    );
}

#[test]
fn decorative_and_zone_belong_to_furniture() {
    let mut value = source_value();
    at(&mut value, "furniture.radio")["decorative"] = true.into();
    at(&mut value, "furniture.radio")["zone"] = "lounge".into();
    at(&mut value, "apparel.desk.duck-yellow")["decorative"] = true.into();
    assert!(parse_and_check(&value.to_string()).is_ok());

    assert_refused(
        &broken(|v| at(v, "apparel.top.shirt-red")["decorative"] = true.into()),
        "decorative is only for furniture and desk ornaments",
    );
    assert_refused(&broken(|v| at(v, "furniture.radio")["decorative"] = false.into()), "decorative is written only when true");
    assert_refused(&broken(|v| at(v, "decor.wall.mint")["zone"] = "decor".into()), "zone is only for furniture");
    assert_refused(
        &broken(|v| at(v, "furniture.radio").as_object_mut().unwrap().remove("zone").map(|_| ()).unwrap()),
        "furniture needs a zone",
    );
    assert_refused(&broken(|v| at(v, "furniture.radio")["zone"] = "attic".into()), "does not match WorldCatalog");
}

#[test]
fn sets_are_defined_once_and_hold_two_items() {
    let mut value = source_value();
    drop_sets(&mut value);
    value["sets"] = serde_json::json!([{ "id": "cozy-lounge", "name": "温馨休息区", "description": "沙发、茶几和落地灯" }]);
    at(&mut value, "furniture.radio")["sets"] = serde_json::json!(["cozy-lounge"]);
    at(&mut value, "furniture.speaker")["sets"] = serde_json::json!(["cozy-lounge"]);
    assert!(parse_and_check(&value.to_string()).is_ok());

    assert_refused(
        &broken(|v| {
            drop_sets(v);
            v["sets"] = serde_json::json!([{ "id": "cozy-lounge", "name": "温馨休息区" }]);
            at(v, "furniture.radio")["sets"] = serde_json::json!(["cozy-lounge"]);
        }),
        "set cozy-lounge: fewer than two items are in it",
    );
    assert_refused(
        &broken(|v| at(v, "furniture.radio")["sets"] = serde_json::json!(["nope"])),
        "sets names nope, which the catalog does not define",
    );
    assert_refused(
        &broken(|v| {
            v["sets"] = serde_json::json!([
                { "id": "cozy-lounge", "name": "温馨休息区" },
                { "id": "cozy-lounge", "name": "另一个" }
            ]);
        }),
        "the id is used twice",
    );
    assert_refused(
        &broken(|v| {
            v["sets"] = serde_json::json!([
                { "id": "a", "name": "套装甲" },
                { "id": "b", "name": "套装甲" }
            ]);
        }),
        "set b: the name \"套装甲\" is used twice",
    );
    assert_refused(&broken(|v| v["sets"] = serde_json::json!([{ "id": "Cozy", "name": "温馨休息区" }])), "is not 1-32 of [a-z0-9-]");
    assert_refused(
        &broken(|v| v["sets"] = serde_json::json!([{ "id": "cozy-lounge", "name": "十三个字的套装名称超出限制" }])),
        "the name is longer than 12 characters",
    );
    assert_refused(
        &broken(|v| v["sets"] = serde_json::json!([{ "id": "a", "name": "套装甲", "description": "x".repeat(81) }])),
        "set a: the description is longer than 80 characters",
    );
    assert_refused(
        &broken(|v| v["sets"] = serde_json::json!([{ "id": "a", "name": "套装甲", "description": " 有空格 " }])),
        "set a: the description has leading or trailing whitespace",
    );
    assert_refused(&broken(|v| v["sets"] = serde_json::json!([])), "sets is empty");
    assert_refused(&broken(|v| at(v, "furniture.radio")["sets"] = serde_json::json!([])), "sets is empty; leave it out instead");
    assert_refused(
        &broken(|v| {
            v["sets"] = serde_json::json!([{ "id": "a", "name": "套装甲" }]);
            at(v, "furniture.radio")["sets"] = serde_json::json!(["a", "a"]);
            at(v, "furniture.speaker")["sets"] = serde_json::json!(["a"]);
        }),
        "sets names a set twice",
    );
    assert_refused(
        &broken(|v| {
            v["sets"] = serde_json::json!([{ "id": "a", "name": "套装甲" }]);
            at(v, "room.open-plan")["sets"] = serde_json::json!(["a"]);
            at(v, "furniture.radio")["sets"] = serde_json::json!(["a"]);
        }),
        "characters and rooms are not in sets",
    );
    assert_refused(&broken(|v| v["sets"] = serde_json::json!([{ "id": "a", "name": "套装甲", "extra": 1 }])), "unknown field");
}

#[test]
fn facilities_need_a_room_and_pets_a_facility() {
    let mut fac_no_req = facility_item();
    fac_no_req.as_object_mut().unwrap().remove("requires");
    assert_refused(&join_problems(with_items(vec![fac_no_req], None)), "a facility requires a room expansion");

    let mut fac_furn_req = facility_item();
    fac_furn_req["requires"] = serde_json::json!(["furniture.radio"]);
    assert_refused(&join_problems(with_items(vec![fac_furn_req], None)), "a facility requires a room expansion");

    let mut pet_room_req = pet_item();
    pet_room_req["requires"] = serde_json::json!(["room.lounge"]);
    assert_refused(&join_problems(with_items(vec![pet_room_req], None)), "a pet requires a facility");
}
