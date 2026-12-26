use axum::Router;
use axum::routing::get;

use super::*;
use crate::world::validate;

pub(super) fn source_value() -> Value {
    serde_json::from_str(SOURCE).unwrap()
}

/// The shipped catalog with one change, run through parsing and checking; returns the error.
pub(super) fn broken(change: impl FnOnce(&mut Value)) -> String {
    let mut value = source_value();
    change(&mut value);
    match parse_and_check(&value.to_string()) {
        Ok(_) => panic!("the broken catalog passed"),
        Err(error) => error,
    }
}

pub(super) fn at<'a>(value: &'a mut Value, id: &str) -> &'a mut Value {
    value["items"].as_array_mut().unwrap().iter_mut().find(|item| item["id"] == id).unwrap()
}

pub(super) fn assert_refused(error: &str, expected: &str) {
    assert!(error.contains(expected), "expected {expected:?} in {error:?}");
}

#[test]
fn the_built_in_catalog_passes_every_check() {
    let catalog = load().unwrap();
    assert_eq!(check(catalog), Vec::<String>::new());
    assert_eq!(catalog.version, "2027.3");
    assert_eq!(catalog.currency.name, "金币");
    for (category, expected) in EXPECTED_COUNTS {
        assert_eq!(catalog.items.iter().filter(|i| i.category == category).count(), expected, "{category:?}");
    }
    assert_eq!(catalog.items.len(), EXPECTED_COUNTS.iter().map(|(_, n)| n).sum::<usize>());
}

#[test]
fn the_sixteen_characters_are_the_ui_models() {
    let mut ids = Vec::new();
    for sex in ["male", "female"] {
        for letter in ["a", "b", "c", "d"] {
            let id = format!("character.{sex}-{letter}");
            let item = entry(&id).unwrap();
            assert_eq!(item.asset_key, format!("character.{sex}-{letter}.default"));
            assert!(item.is_free() && item.price == 0 && !item.is_purchasable());
            assert!(is_character(&id));
            ids.push(id);
        }
    }
    for name in ["female-e", "male-e", "female-f", "male-f", "worker", "male-g", "robot", "alien"] {
        let id = format!("character.{name}");
        let item = entry(&id).unwrap();
        assert_eq!(item.asset_key, format!("{id}.default"));
        assert!(item.is_free() && item.price == 0 && !item.is_purchasable() && is_character(&id));
        ids.push(id);
    }
    let characters: Vec<&str> = builtin().items.iter().filter(|i| i.category == Category::Character).map(|i| i.id.as_str()).collect();
    assert_eq!(characters.len(), 16);
    assert!(ids.iter().all(|id| characters.contains(&id.as_str())));
    assert!(!is_character("apparel.top.hoodie-blue") && !is_character("character.nobody"));
}

#[test]
fn the_served_json_is_the_file_in_file_order() {
    let file = source_value();
    assert_eq!(catalog(), &file, "nothing is lost or added between the file and the answer");
    let order: Vec<&Value> = file["items"].as_array().unwrap().iter().map(|i| &i["id"]).collect();
    let served: Vec<&Value> = catalog()["items"].as_array().unwrap().iter().map(|i| &i["id"]).collect();
    assert_eq!(order, served);
    assert_eq!(item("apparel.top.hoodie-blue").unwrap()["price"], 200);
    assert!(item("apparel.top.nothing").is_none());
    assert_eq!(version(), file["version"]);
}

#[test]
fn queries_for_purchases_and_equipment() {
    let hoodie = entry("apparel.top.hoodie-blue").unwrap();
    assert_eq!((hoodie.payer, hoodie.price, hoodie.apparel_slot()), (Payer::Member, 200, Some("top")));
    assert!(hoodie.fits_slot("top") && !hoodie.fits_slot("head") && hoodie.is_purchasable());
    assert_eq!(hoodie.owned_limit(), 1);
    assert!(hoodie.requires().is_empty());

    let plant = entry("furniture.plant-small").unwrap();
    assert!(plant.stackable && plant.owned_limit() == 8 && plant.apparel_slot().is_none() && !plant.fits_slot("desk"));

    let rooms: Vec<&Item> = builtin().items.iter().filter(|i| i.category == Category::Room).collect();
    assert_eq!(
        rooms.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["room.open-plan", "room.lounge", "room.meeting-room", "room.rooftop", "room.lobby", "room.executive"]
    );
    assert!(rooms[0].requires().is_empty());
    assert_eq!(rooms[3].requires(), ["room.meeting-room".to_string()]);
    assert_eq!(entry("furniture.meeting-table").unwrap().requires(), ["room.meeting-room".to_string()]);
    assert!(entry("nothing.here").is_none());

    // Every apparel slot has something to wear.
    for slot in validate::APPAREL_SLOTS {
        assert!(builtin().items.iter().any(|i| i.fits_slot(slot)), "{slot}");
    }
}

#[test]
fn parsing_is_strict() {
    assert_refused(&broken(|v| v["extra"] = 1.into()), "unknown field `extra`");
    assert_refused(&broken(|v| v["currency"]["symbol"] = "$".into()), "unknown field `symbol`");
    assert_refused(&broken(|v| at(v, "furniture.books")["colour"] = "red".into()), "unknown field `colour`");
    assert_refused(&broken(|v| at(v, "furniture.books")["footprint"]["h"] = 1.into()), "unknown field `h`");
    assert_refused(&broken(|v| at(v, "furniture.books")["description"] = Value::Null), "is null");
    assert_refused(&broken(|v| at(v, "furniture.books")["price"] = "100".into()), "does not match WorldCatalog");
    assert_refused(&broken(|v| at(v, "furniture.books")["price"] = 100.5.into()), "does not match WorldCatalog");
    assert_refused(&broken(|v| at(v, "furniture.books")["category"] = "boss".into()), "does not match WorldCatalog");
    assert_refused(&broken(|v| at(v, "furniture.books")["payer"] = "boss".into()), "does not match WorldCatalog");
    assert_refused(&broken(|v| at(v, "decor.floor.wood")["decorSlot"] = "ceiling".into()), "does not match WorldCatalog");
    assert_refused(&broken(|v| at(v, "furniture.books")["maxOwned"] = (-1).into()), "does not match WorldCatalog");
    assert_refused(
        &broken(|v| at(v, "furniture.books").as_object_mut().unwrap().remove("stackable").map(|_| ()).unwrap()),
        "missing field `stackable`",
    );
    assert_refused(&parse_and_check("{").unwrap_err(), "not JSON");
}

#[test]
fn ids_must_be_unique_well_formed_and_match_the_category() {
    assert_refused(&broken(|v| at(v, "furniture.radio")["id"] = "furniture.books".into()), "furniture.books: the id is used twice");
    for bad in ["furniture.Radio", "furniture", "furniture./radio", "furniture.ra:dio", "furniture..radio", "furniture.radio."] {
        assert_refused(&broken(|v| at(v, "furniture.radio")["id"] = bad.into()), "the id is not of the form");
    }
    let long = format!("furniture.{}", "a".repeat(60));
    assert_refused(&broken(|v| at(v, "furniture.radio")["id"] = long.into()), "the id is not of the form");
    assert_refused(&broken(|v| at(v, "furniture.radio")["id"] = "decor.radio".into()), "the id does not start with furniture.");
    assert_refused(&broken(|v| at(v, "apparel.head.cap-blue")["id"] = "apparel.top.cap-blue".into()), "does not start with apparel.head.");
}

#[test]
fn asset_keys_must_be_unique_well_formed_and_start_with_the_slot_or_category() {
    assert_refused(&broken(|v| at(v, "furniture.radio")["assetKey"] = "furniture.books.default".into()), "is used twice");
    for bad in [
        "furniture.radio",
        "furniture.radio.default.x",
        "furniture/radio.default",
        "furniture.ra:dio.x",
        "furniture..radio",
        "Furniture.radio.default",
    ] {
        assert_refused(
            &broken(|v| at(v, "furniture.radio")["assetKey"] = bad.into()),
            "is not of the form <slot or category>.<item>.<variant>",
        );
    }
    let long = format!("furniture.{}.default", "a".repeat(60));
    assert_refused(&broken(|v| at(v, "furniture.radio")["assetKey"] = long.into()), "is not of the form");
    assert_refused(&broken(|v| at(v, "furniture.radio")["assetKey"] = "decor.radio.default".into()), "does not start with \"furniture\"");
    assert_refused(&broken(|v| at(v, "apparel.head.cap-blue")["assetKey"] = "apparel.cap.blue".into()), "does not start with \"head\"");
}

#[test]
fn every_category_has_its_exact_count() {
    let error = broken(|v| {
        let items = v["items"].as_array_mut().unwrap();
        items.retain(|item| item["id"] != "apparel.desk.duck-yellow");
    });
    let apparel = EXPECTED_COUNTS.iter().find(|(c, _)| *c == Category::Apparel).unwrap().1;
    assert_refused(&error, &format!("{} items of category apparel, expected {apparel}", apparel - 1));
    let error = broken(|v| {
        let mut extra = at(v, "furniture.radio").clone();
        extra["id"] = "furniture.radio-2".into();
        extra["name"] = "第二台收音机".into();
        extra["assetKey"] = "furniture.radio.two".into();
        v["items"].as_array_mut().unwrap().push(extra);
    });
    assert_refused(&error, "79 items of category furniture, expected 78");
}

#[test]
fn slots_belong_to_apparel_only() {
    assert_refused(&broken(|v| at(v, "furniture.radio")["slot"] = "desk".into()), "only apparel and gear have a slot");
    assert_refused(
        &broken(|v| at(v, "apparel.face.glasses-round").as_object_mut().unwrap().remove("slot").map(|_| ()).unwrap()),
        "apparel needs a slot",
    );
    assert_refused(&broken(|v| at(v, "apparel.face.glasses-round")["slot"] = "accessory".into()), "\"accessory\" is not an apparel slot");
    assert_refused(
        &broken(|v| at(v, "decor.wall.brick").as_object_mut().unwrap().remove("decorSlot").map(|_| ()).unwrap()),
        "decorSlot is present exactly on decor",
    );
    assert_refused(&broken(|v| at(v, "furniture.radio")["decorSlot"] = "floor".into()), "decorSlot is present exactly on decor");
    assert_refused(
        &broken(|v| at(v, "furniture.radio").as_object_mut().unwrap().remove("footprint").map(|_| ()).unwrap()),
        "furniture needs a footprint",
    );
    assert_refused(&broken(|v| at(v, "furniture.radio")["footprint"]["w"] = 0.into()), "the footprint 0x1 is outside");
    assert_refused(
        &broken(|v| at(v, "room.rooftop")["footprint"] = serde_json::json!({ "w": 1, "d": 1 })),
        "only furniture has a footprint",
    );
}

#[test]
fn payer_and_price_must_fit_the_category() {
    assert_refused(&broken(|v| at(v, "apparel.top.shirt-red")["payer"] = "treasury".into()), "Apparel is paid by Member, not Treasury");
    assert_refused(&broken(|v| at(v, "furniture.radio")["payer"] = "member".into()), "Furniture is paid by Treasury, not Member");
    assert_refused(&broken(|v| at(v, "character.male-a")["payer"] = "member".into()), "Character is paid by Free, not Member");
    assert_refused(&broken(|v| at(v, "character.male-a")["price"] = 10.into()), "a free item costs 0");
    assert_refused(&broken(|v| at(v, "furniture.radio")["price"] = 0.into()), "the price 0 is not a positive multiple of 10");
    assert_refused(&broken(|v| at(v, "furniture.radio")["price"] = (-10).into()), "the price -10 is not a positive multiple of 10");
    assert_refused(&broken(|v| at(v, "furniture.radio")["price"] = 225.into()), "the price 225 is not a positive multiple of 10");
    assert_refused(&broken(|v| at(v, "apparel.top.shirt-red")["price"] = 50.into()), "the price 50 is outside 60..=400");
    assert_refused(&broken(|v| at(v, "furniture.radio")["price"] = 1510.into()), "the price 1510 is outside 100..=1500");
    assert_refused(&broken(|v| at(v, "decor.wall.mint")["price"] = 290.into()), "outside 300..=2000");
    assert_refused(&broken(|v| at(v, "room.rooftop")["price"] = 100_010.into()), "the price 100010 is outside 2000..=10000");
}

#[test]
fn requires_point_to_treasury_items_without_cycles() {
    assert_refused(
        &broken(|v| at(v, "furniture.radio")["requires"] = serde_json::json!(["room.attic"])),
        "requires room.attic, which is not in the catalog",
    );
    assert_refused(
        &broken(|v| at(v, "furniture.radio")["requires"] = serde_json::json!(["furniture.radio"])),
        "furniture.radio: requires itself",
    );
    assert_refused(
        &broken(|v| at(v, "furniture.radio")["requires"] = serde_json::json!(["apparel.top.shirt-red"])),
        "which the treasury does not buy",
    );
    assert_refused(
        &broken(|v| at(v, "furniture.radio")["requires"] = serde_json::json!(["room.lounge", "room.lounge"])),
        "requires names an item twice",
    );
    assert_refused(&broken(|v| at(v, "furniture.radio")["requires"] = serde_json::json!([])), "requires is empty");
    assert_refused(
        &broken(|v| at(v, "character.male-a")["requires"] = serde_json::json!(["room.lounge"])),
        "a free item has no prerequisites",
    );
    let error = broken(|v| {
        at(v, "furniture.radio")["requires"] = serde_json::json!(["furniture.speaker"]);
        at(v, "furniture.speaker")["requires"] = serde_json::json!(["furniture.radio"]);
    });
    // The search starts at the first item of the cycle in file order (the speaker).
    assert_refused(&error, "furniture.speaker: its requires form a cycle");
    let error = broken(|v| {
        at(v, "furniture.radio")["requires"] = serde_json::json!(["furniture.speaker"]);
        at(v, "furniture.speaker")["requires"] = serde_json::json!(["furniture.trashcan"]);
        at(v, "furniture.trashcan")["requires"] = serde_json::json!(["furniture.speaker"]);
    });
    assert_refused(&error, "its requires form a cycle");
    assert_refused(&broken(|v| at(v, "room.open-plan")["retired"] = true.into()), "requires room.open-plan, which is retired");
}

#[test]
fn room_expansions_unlock_in_order() {
    assert_refused(
        &broken(|v| at(v, "room.lounge").as_object_mut().unwrap().remove("requires").map(|_| ()).unwrap()),
        "room.lounge: a room expansion requires exactly the one before it",
    );
    assert_refused(
        &broken(|v| at(v, "room.rooftop")["requires"] = serde_json::json!(["room.open-plan"])),
        "room.rooftop: a room expansion requires exactly the one before it",
    );
    assert_refused(
        &broken(|v| at(v, "room.open-plan")["requires"] = serde_json::json!(["furniture.radio"])),
        "room.open-plan: a room expansion",
    );
}

#[test]
fn stacking_and_owned_limits_agree() {
    assert_refused(&broken(|v| at(v, "furniture.kitchen-bar")["maxOwned"] = 2.into()), "maxOwned is only for stackable items");
    assert_refused(
        &broken(|v| at(v, "furniture.books").as_object_mut().unwrap().remove("maxOwned").map(|_| ()).unwrap()),
        "a stackable item needs maxOwned",
    );
    assert_refused(&broken(|v| at(v, "furniture.books")["maxOwned"] = 1.into()), "a stackable item needs maxOwned in 2..=99");
    assert_refused(&broken(|v| at(v, "furniture.books")["maxOwned"] = 100.into()), "a stackable item needs maxOwned in 2..=99");
    assert_refused(&broken(|v| at(v, "apparel.top.shirt-red")["stackable"] = true.into()), "only furniture stacks");
    assert_refused(&broken(|v| at(v, "room.lounge")["stackable"] = true.into()), "only furniture stacks");
}

#[test]
fn version_currency_and_texts_are_checked() {
    for bad in ["", "1", "v2027.1", "2027", "2027.0", "2027.1.2"] {
        assert_refused(&broken(|v| v["version"] = bad.into()), "does not look like 2027.1");
    }
    assert_refused(&broken(|v| v["currency"]["name"] = "元".into()), "currency name \"元\" is not \"金币\"");
    assert_refused(&broken(|v| at(v, "furniture.radio")["name"] = "".into()), "the name is empty");
    assert_refused(&broken(|v| at(v, "furniture.radio")["name"] = " 收音机".into()), "leading or trailing whitespace");
    assert_refused(&broken(|v| at(v, "furniture.radio")["name"] = "收".repeat(25).into()), "is longer than 24 characters");
    assert_refused(&broken(|v| at(v, "furniture.radio")["name"] = "收音\u{7}机".into()), "has a control character");
    assert_refused(&broken(|v| at(v, "furniture.radio")["name"] = "音箱".into()), "the name \"音箱\" is used twice");
    assert_refused(&broken(|v| at(v, "furniture.radio")["description"] = "a\nb".into()), "the description has a control character");
    assert_refused(&broken(|v| at(v, "furniture.radio")["retired"] = false.into()), "retired is written only when true");
    assert_refused(&broken(|v| at(v, "furniture.radio")["tags"] = serde_json::json!([])), "tags must be a non-empty list");
    assert_refused(&broken(|v| at(v, "furniture.radio")["tags"] = serde_json::json!(["Retro"])), "tags must be a non-empty list");
    assert_refused(&broken(|v| at(v, "furniture.radio")["tags"] = serde_json::json!(["retro", "retro"])), "a tag is listed twice");
}

#[test]
fn retired_items_and_tags_that_follow_the_rules_pass() {
    let mut value = source_value();
    at(&mut value, "furniture.radio")["retired"] = true.into();
    at(&mut value, "furniture.radio")["tags"] = serde_json::json!(["retro", "music"]);
    let catalog = parse_and_check(&value.to_string()).unwrap();
    let radio = catalog.item("furniture.radio").unwrap();
    assert!(radio.is_retired() && !radio.is_purchasable());
    assert_eq!(serde_json::to_value(&catalog).unwrap(), value);
}

#[tokio::test]
async fn the_route_answers_the_file_the_same_way_every_time() {
    let app = Router::new().route("/api/world/catalog", get(|| async { response() }));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut bodies = Vec::new();
    for _ in 0..2 {
        let response = client.get(format!("{base}/api/world/catalog")).send().await.unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert!(response.headers()["content-type"].to_str().unwrap().starts_with("application/json"));
        bodies.push(response.text().await.unwrap());
    }
    server.abort();
    assert_eq!(bodies[0], bodies[1], "byte for byte the same, items in the same order");
    let answer: Value = serde_json::from_str(&bodies[0]).unwrap();
    assert_eq!(answer, source_value());
    let ids: Vec<&str> = answer["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    let file = source_value();
    let file_ids: Vec<&str> = file["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, file_ids);
}
