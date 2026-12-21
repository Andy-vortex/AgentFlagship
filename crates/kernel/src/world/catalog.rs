//! The built-in catalog (`GET /api/world/catalog`): `assets/world-catalog.json`, compiled into the
//! kernel and checked once at start-up (`load`; a catalog that fails is a start-up error), never
//! loaded from disk or network. Item ids are permanent; an item is only ever retired.
//!
//! Parsing is strict: an unknown field or an explicit `null` anywhere is refused. `check` holds
//! every rule of the catalog; the unit tests below break the file one rule at a time.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use axum::http::StatusCode;
use axum::response::Response;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::validate;
use crate::server::json_response;

/// Display name of the currency.
pub const CURRENCY_NAME: &str = "金币";

/// The catalog file, as compiled in.
const SOURCE: &str = include_str!("../../assets/world-catalog.json");

/// How many items each category has in this version of the catalog (retired ones included).
pub const EXPECTED_COUNTS: [(Category, usize); 8] = [
    (Category::Character, 8),
    (Category::Apparel, 20),
    (Category::Gear, 0),
    (Category::Furniture, 30),
    (Category::Decor, 10),
    (Category::Room, 4),
    (Category::Facility, 0),
    (Category::Pet, 0),
];

/// Upper bound of every price (`WorldCatalogItem.price`).
pub const MAX_PRICE: i64 = 100_000;
/// Longest id and asset key, in bytes (both are ASCII).
const MAX_KEY_LEN: usize = 64;
/// Longest name and description, in characters.
const MAX_NAME_CHARS: usize = 24;
const MAX_DESCRIPTION_CHARS: usize = 80;
/// Bounds of `maxOwned` and of each side of a `footprint`.
const MAX_OWNED_LIMIT: u32 = 99;
const MAX_FOOTPRINT_SIDE: u32 = 8;

/// `CatalogCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Character,
    Apparel,
    Gear,
    Furniture,
    Decor,
    Room,
    Facility,
    Pet,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Character => "character",
            Category::Apparel => "apparel",
            Category::Gear => "gear",
            Category::Furniture => "furniture",
            Category::Decor => "decor",
            Category::Room => "room",
            Category::Facility => "facility",
            Category::Pet => "pet",
        }
    }

    /// Who pays for items of this category: characters are free, apparel and gear are bought from
    /// a member's wallet, everything else from the treasury.
    pub fn payer(self) -> Payer {
        match self {
            Category::Character => Payer::Free,
            Category::Apparel | Category::Gear => Payer::Member,
            Category::Furniture | Category::Decor | Category::Room | Category::Facility | Category::Pet => Payer::Treasury,
        }
    }

    /// Allowed prices (world ruling 2 and ext-rulings part 3 point 3).
    pub fn price_range(self) -> (i64, i64) {
        match self {
            Category::Character => (0, 0),
            Category::Apparel => (60, 400),
            Category::Gear => (100, 800),
            Category::Furniture => (100, 1500),
            Category::Decor => (300, 2000),
            Category::Room => (2000, 10_000),
            Category::Facility => (1500, 6000),
            Category::Pet => (800, 3000),
        }
    }
}

/// `CatalogPayer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Payer {
    Free,
    Member,
    Treasury,
}

/// `WorldCatalogItem.decorSlot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecorSlot {
    Floor,
    Wall,
    Light,
    Window,
}

/// `FurnitureZone`: where a piece of furniture belongs (the shop's filter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Zone {
    Work,
    Lounge,
    Pantry,
    Decor,
}

/// `CatalogAvailability`: a seasonal item can be bought from `from` to `to`, both days included,
/// by the local date; `from` after `to` runs over the new year.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Availability {
    pub from: String,
    pub to: String,
}

/// `MM-DD` of a day that exists in every year (so not 02-29), as (month, day).
pub fn month_day(text: &str) -> Option<(u32, u32)> {
    let bytes = text.as_bytes();
    if bytes.len() != 5 || bytes[2] != b'-' {
        return None;
    }
    if !bytes[0].is_ascii_digit() || !bytes[1].is_ascii_digit() || !bytes[3].is_ascii_digit() || !bytes[4].is_ascii_digit() {
        return None;
    }
    let month: u32 = text[0..2].parse().ok()?;
    let day: u32 = text[3..5].parse().ok()?;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28,
        _ => return None,
    };
    if (1..=max_day).contains(&day) { Some((month, day)) } else { None }
}

impl Availability {
    /// Whether the local date (month 1..=12, day 1..=31) falls in the season.
    pub fn contains(&self, month: u32, day: u32) -> bool {
        let (Some(from), Some(to)) = (month_day(&self.from), month_day(&self.to)) else {
            return false;
        };
        let d = (month, day);
        if from <= to { from <= d && d <= to } else { d >= from || d <= to }
    }
}

/// `CatalogSet`: a group of items the shop shows together (no discount, bought one by one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogSet {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Footprint {
    pub w: u32,
    pub d: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Currency {
    pub name: String,
}

/// `WorldCatalogItem`. Optional fields are left out of the JSON when absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub category: Category,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub price: i64,
    pub payer: Payer,
    /// An `EquipmentSlot`; present on apparel and gear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decor_slot: Option<DecorSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footprint: Option<Footprint>,
    pub stackable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_owned: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<Vec<String>>,
    pub asset_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<Availability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sets: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reward: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decorative: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<Zone>,
}

impl Item {
    /// Free items (the characters) are never bought.
    pub fn is_free(&self) -> bool {
        self.payer == Payer::Free
    }

    pub fn is_retired(&self) -> bool {
        self.retired == Some(true)
    }

    pub fn is_reward(&self) -> bool {
        self.reward == Some(true)
    }

    /// Can be bought at all: not free, not retired and not a milestone reward. Ownership,
    /// prerequisites and the balance are the purchase's own checks.
    pub fn is_purchasable(&self) -> bool {
        !self.is_free() && !self.is_retired() && !self.is_reward()
    }

    /// The equipment slot of an apparel or gear item; `None` for every other category.
    pub fn equipment_slot(&self) -> Option<&str> {
        match self.category {
            Category::Apparel | Category::Gear => self.slot.as_deref(),
            _ => None,
        }
    }

    /// The equipment slot of an apparel item; `None` for every other category.
    pub fn apparel_slot(&self) -> Option<&str> {
        if self.category == Category::Apparel { self.slot.as_deref() } else { None }
    }

    /// Whether the item can be equipped in `slot`.
    pub fn fits_slot(&self, slot: &str) -> bool {
        self.equipment_slot() == Some(slot)
    }

    /// Ids the treasury must own before this item can be bought (empty for most items).
    pub fn requires(&self) -> &[String] {
        self.requires.as_deref().unwrap_or(&[])
    }

    /// How many copies one owner may hold: 1 when the item does not stack, else `maxOwned`
    /// (which `check` makes present on every stackable item).
    pub fn owned_limit(&self) -> u32 {
        if self.stackable { self.max_owned.unwrap_or(1) } else { 1 }
    }
}

/// `WorldCatalog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub version: String,
    pub currency: Currency,
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sets: Option<Vec<CatalogSet>>,
}

impl Catalog {
    pub fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.id == id)
    }
}

/// The built-in catalog after parsing and checking, computed once.
fn loaded() -> &'static Result<(Catalog, Value), String> {
    static LOADED: OnceLock<Result<(Catalog, Value), String>> = OnceLock::new();
    LOADED.get_or_init(|| {
        let catalog = parse_and_check(SOURCE)?;
        let value = serde_json::to_value(&catalog).map_err(|e| e.to_string())?;
        Ok((catalog, value))
    })
}

/// Parses and checks the built-in catalog; called once at start-up, where an error stops the
/// kernel. The unit tests make sure the shipped file always passes.
pub fn load() -> Result<&'static Catalog, String> {
    loaded().as_ref().map(|(catalog, _)| catalog).map_err(Clone::clone)
}

/// The built-in catalog. Panics only if the file fails its checks, which `load` at start-up and
/// the unit tests rule out.
pub fn builtin() -> &'static Catalog {
    match loaded() {
        Ok((catalog, _)) => catalog,
        Err(error) => panic!("the built-in world catalog is invalid: {error}"),
    }
}

/// The `WorldCatalog` as JSON, items in file order (what route 3 answers).
pub fn catalog() -> &'static Value {
    match loaded() {
        Ok((_, value)) => value,
        Err(error) => panic!("the built-in world catalog is invalid: {error}"),
    }
}

/// `WorldCatalog.version` (the snapshot's `catalogVersion`).
pub fn version() -> &'static str {
    &builtin().version
}

/// One item by id, typed.
pub fn entry(id: &str) -> Option<&'static Item> {
    builtin().item(id)
}

/// One `WorldCatalogItem` by id, as JSON.
pub fn item(id: &str) -> Option<&'static Value> {
    catalog()["items"].as_array()?.iter().find(|item| item["id"] == id)
}

/// Whether `id` names a character (a valid `characterKey`).
pub fn is_character(id: &str) -> bool {
    entry(id).is_some_and(|item| item.category == Category::Character)
}

/// Route 3's answer: 200 with the whole catalog, retired items included (owned copies of them
/// still show and can be equipped).
pub fn response() -> Response {
    json_response(StatusCode::OK, catalog().clone())
}

/// Strict parse: unknown fields, explicit nulls and wrong types are refused.
pub fn parse(text: &str) -> Result<Catalog, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    if let Some(path) = find_null(&value, "$") {
        return Err(format!("{path} is null; leave an optional field out instead"));
    }
    serde_json::from_value(value).map_err(|e| format!("does not match WorldCatalog: {e}"))
}

pub fn parse_and_check(text: &str) -> Result<Catalog, String> {
    let catalog = parse(text)?;
    let problems = check(&catalog);
    if problems.is_empty() { Ok(catalog) } else { Err(problems.join("; ")) }
}

fn find_null(value: &Value, path: &str) -> Option<String> {
    match value {
        Value::Null => Some(path.to_string()),
        Value::Array(items) => items.iter().enumerate().find_map(|(i, v)| find_null(v, &format!("{path}[{i}]"))),
        Value::Object(map) => map.iter().find_map(|(k, v)| find_null(v, &format!("{path}.{k}"))),
        _ => None,
    }
}

fn pattern(cell: &'static OnceLock<Regex>, source: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(source).expect("valid pattern"))
}

/// Item ids: `^[a-z0-9]+(\.[a-z0-9-]+)+$`.
fn id_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"^[a-z0-9]+(\.[a-z0-9-]+)+$")
}

/// Asset keys: `<slot or category>.<item>.<variant>` (world ruling 22).
fn asset_key_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"^[a-z0-9-]+\.[a-z0-9-]+\.[a-z0-9-]+$")
}

/// Versions look like `2027.1`.
fn version_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"^[0-9]{4}\.[1-9][0-9]*$")
}

fn tag_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"^[a-z0-9-]{1,24}$")
}

fn set_id_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    pattern(&CELL, r"^[a-z0-9-]{1,32}$")
}

/// A display text: trimmed, not empty, within `max` characters, no control characters.
fn text_problem(text: &str, max: usize) -> Option<String> {
    if text.trim().is_empty() {
        Some("is empty".into())
    } else if text.trim() != text {
        Some("has leading or trailing whitespace".into())
    } else if text.chars().count() > max {
        Some(format!("is longer than {max} characters"))
    } else if text.chars().any(char::is_control) {
        Some("has a control character".into())
    } else {
        None
    }
}

/// Every rule of the catalog; an empty list means the catalog is valid.
pub fn check(catalog: &Catalog) -> Vec<String> {
    check_with_counts(catalog, &EXPECTED_COUNTS)
}

fn check_with_counts(catalog: &Catalog, counts: &[(Category, usize)]) -> Vec<String> {
    let mut problems = Vec::new();
    if !version_pattern().is_match(&catalog.version) {
        problems.push(format!("version {:?} does not look like 2027.1", catalog.version));
    }
    if catalog.currency.name != CURRENCY_NAME {
        problems.push(format!("currency name {:?} is not {CURRENCY_NAME:?}", catalog.currency.name));
    }

    let mut ids = HashSet::new();
    let mut asset_keys = HashSet::new();
    let mut names = HashSet::new();
    for item in &catalog.items {
        let id = &item.id;
        let mut problem = |text: String| problems.push(format!("{id}: {text}"));
        if id.len() > MAX_KEY_LEN || !id_pattern().is_match(id) {
            problem("the id is not of the form category.item with [a-z0-9-] parts".into());
        }
        if !ids.insert(id.as_str()) {
            problem("the id is used twice".into());
        }
        let id_prefix = match (&item.category, &item.slot) {
            (Category::Apparel, Some(slot)) => format!("apparel.{slot}."),
            (Category::Gear, Some(slot)) => format!("gear.{slot}."),
            (category, _) => format!("{}.", category.as_str()),
        };
        if !id.starts_with(&id_prefix) {
            problem(format!("the id does not start with {id_prefix}"));
        }

        if let Some(text) = text_problem(&item.name, MAX_NAME_CHARS) {
            problem(format!("the name {text}"));
        }
        if !names.insert(item.name.as_str()) {
            problem(format!("the name {:?} is used twice", item.name));
        }
        if let Some(text) = item.description.as_deref().and_then(|d| text_problem(d, MAX_DESCRIPTION_CHARS)) {
            problem(format!("the description {text}"));
        }

        let key = &item.asset_key;
        if key.len() > MAX_KEY_LEN || !asset_key_pattern().is_match(key) {
            problem(format!("the asset key {key:?} is not of the form <slot or category>.<item>.<variant>"));
        }
        if !asset_keys.insert(key.as_str()) {
            problem(format!("the asset key {key:?} is used twice"));
        }
        let key_head = match item.category {
            Category::Apparel | Category::Gear => item.slot.clone().unwrap_or_default(),
            category => category.as_str().to_string(),
        };
        if key.split('.').next() != Some(key_head.as_str()) {
            problem(format!("the asset key {key:?} does not start with {key_head:?}"));
        }

        if item.payer != item.category.payer() {
            problem(format!("{:?} is paid by {:?}, not {:?}", item.category, item.category.payer(), item.payer));
        }
        let (low, high) = item.category.price_range();
        if item.payer == Payer::Free {
            if item.price != 0 {
                problem("a free item costs 0".into());
            }
        } else if item.price <= 0 || item.price % 10 != 0 {
            problem(format!("the price {} is not a positive multiple of 10", item.price));
        }
        if item.price > MAX_PRICE || item.price < low || item.price > high {
            problem(format!("the price {} is outside {low}..={high}", item.price));
        }

        match (item.category, item.slot.as_deref()) {
            (Category::Apparel, Some(slot)) if validate::is_apparel_item_slot(slot) => {}
            (Category::Apparel, Some(slot)) => problem(format!("{slot:?} is not an apparel slot")),
            (Category::Apparel, None) => problem("apparel needs a slot".into()),
            (Category::Gear, Some(slot)) if validate::is_gear_slot(slot) => {}
            (Category::Gear, Some(slot)) => problem(format!("{slot:?} is not a gear slot")),
            (Category::Gear, None) => problem("gear needs a slot".into()),
            (_, Some(_)) => problem("only apparel and gear have a slot".into()),
            (_, None) => {}
        }
        if (item.category == Category::Decor) != item.decor_slot.is_some() {
            problem("decorSlot is present exactly on decor".into());
        }
        match (&item.footprint, item.category) {
            (Some(Footprint { w, d }), Category::Furniture) => {
                if !(1..=MAX_FOOTPRINT_SIDE).contains(w) || !(1..=MAX_FOOTPRINT_SIDE).contains(d) {
                    problem(format!("the footprint {w}x{d} is outside 1..={MAX_FOOTPRINT_SIDE}"));
                }
            }
            (None, Category::Furniture) => problem("furniture needs a footprint".into()),
            (Some(_), _) => problem("only furniture has a footprint".into()),
            (None, _) => {}
        }

        match (item.stackable, item.max_owned) {
            (true, _) if item.category != Category::Furniture => problem("only furniture stacks".into()),
            (true, Some(max)) if (2..=MAX_OWNED_LIMIT).contains(&max) => {}
            (true, _) => problem(format!("a stackable item needs maxOwned in 2..={MAX_OWNED_LIMIT}")),
            (false, Some(_)) => problem("maxOwned is only for stackable items".into()),
            (false, None) => {}
        }

        if let Some(requires) = &item.requires {
            if requires.is_empty() {
                problem("requires is empty; leave it out instead".into());
            }
            if requires.iter().collect::<HashSet<_>>().len() != requires.len() {
                problem("requires names an item twice".into());
            }
            if requires.contains(id) {
                problem("requires itself".into());
            }
            if item.is_free() {
                problem("a free item has no prerequisites".into());
            }
        }
        if item.retired == Some(false) {
            problem("retired is written only when true".into());
        }
        if let Some(tags) = &item.tags {
            if tags.is_empty() || tags.iter().any(|t| !tag_pattern().is_match(t)) {
                problem("tags must be a non-empty list of [a-z0-9-] words".into());
            }
            if tags.iter().collect::<HashSet<_>>().len() != tags.len() {
                problem("a tag is listed twice".into());
            }
        }
        if let Some(avail) = &item.availability {
            if !matches!(item.category, Category::Apparel | Category::Gear | Category::Furniture | Category::Decor) {
                problem("availability is only for apparel, gear, furniture and decor".into());
            }
            let from = month_day(&avail.from);
            if from.is_none() {
                problem(format!("availability {:?} is not a day of the year as MM-DD", avail.from));
            }
            let to = month_day(&avail.to);
            if to.is_none() {
                problem(format!("availability {:?} is not a day of the year as MM-DD", avail.to));
            }
            if from.is_some() && from == to {
                problem("availability starts and ends on the same day".into());
            }
        }
        if item.reward == Some(false) {
            problem("reward is written only when true".into());
        }
        if item.is_reward() {
            if !matches!(item.category, Category::Apparel | Category::Furniture | Category::Decor) {
                problem("reward is only for apparel, furniture and decor".into());
            }
            if item.stackable {
                problem("a reward item does not stack".into());
            }
            if item.requires.is_some() || item.availability.is_some() || item.sets.is_some() {
                problem("a reward item has no requires, availability or sets".into());
            }
        }
        if item.decorative == Some(false) {
            problem("decorative is written only when true".into());
        }
        if item.decorative == Some(true) {
            let allowed =
                item.category == Category::Furniture || (item.category == Category::Apparel && item.slot.as_deref() == Some("desk"));
            if !allowed {
                problem("decorative is only for furniture and desk ornaments".into());
            }
        }
        if item.zone.is_some() && item.category != Category::Furniture {
            problem("zone is only for furniture".into());
        }
        if let Some(item_sets) = &item.sets {
            if item_sets.is_empty() {
                problem("sets is empty; leave it out instead".into());
            }
            if item_sets.iter().collect::<HashSet<_>>().len() != item_sets.len() {
                problem("sets names a set twice".into());
            }
            if matches!(item.category, Category::Character | Category::Room) {
                problem("characters and rooms are not in sets".into());
            }
        }
    }

    let mut defined_sets = HashSet::new();
    if let Some(catalog_sets) = &catalog.sets {
        if catalog_sets.is_empty() {
            problems.push("sets is empty; leave it out instead".into());
        }
        let mut set_names = HashSet::new();
        for set in catalog_sets {
            if !set_id_pattern().is_match(&set.id) {
                problems.push(format!("set {:?}: the id is not 1-32 of [a-z0-9-]", set.id));
            }
            if !defined_sets.insert(set.id.as_str()) {
                problems.push(format!("set {}: the id is used twice", set.id));
            }
            if let Some(text) = text_problem(&set.name, 12) {
                problems.push(format!("set {}: the name {text}", set.id));
            }
            if !set_names.insert(set.name.as_str()) {
                problems.push(format!("set {}: the name {:?} is used twice", set.id, set.name));
            }
            if let Some(text) = set.description.as_deref().and_then(|d| text_problem(d, MAX_DESCRIPTION_CHARS)) {
                problems.push(format!("set {}: the description {text}", set.id));
            }
        }
    }
    let mut set_counts: HashMap<&str, usize> = HashMap::new();
    for item in &catalog.items {
        if let Some(item_sets) = &item.sets {
            let mut seen_for_item = HashSet::new();
            for set_id in item_sets {
                if !defined_sets.contains(set_id.as_str()) {
                    problems.push(format!("{}: sets names {set_id}, which the catalog does not define", item.id));
                } else if seen_for_item.insert(set_id.as_str()) {
                    *set_counts.entry(set_id.as_str()).or_insert(0) += 1;
                }
            }
        }
    }
    if let Some(catalog_sets) = &catalog.sets {
        let mut checked_sets = HashSet::new();
        for set in catalog_sets {
            if checked_sets.insert(set.id.as_str()) && set_counts.get(set.id.as_str()).copied().unwrap_or(0) < 2 {
                problems.push(format!("set {}: fewer than two items are in it", set.id));
            }
        }
    }

    let by_id: HashMap<&str, &Item> = catalog.items.iter().map(|item| (item.id.as_str(), item)).collect();
    for item in &catalog.items {
        for target in item.requires() {
            match by_id.get(target.as_str()) {
                None => problems.push(format!("{}: requires {target}, which is not in the catalog", item.id)),
                Some(required) => {
                    if required.is_reward() {
                        problems.push(format!("{}: requires {target}, which is a reward", item.id));
                    }
                    if required.payer != Payer::Treasury {
                        problems.push(format!("{}: requires {target}, which the treasury does not buy", item.id));
                    }
                    if required.is_retired() && !item.is_retired() {
                        problems.push(format!("{}: requires {target}, which is retired", item.id));
                    }
                }
            }
        }
    }
    if let Some(id) = first_cycle(catalog, &by_id) {
        problems.push(format!("{id}: its requires form a cycle"));
    }

    // Room expansions unlock in file order: each requires exactly the one before it.
    let rooms: Vec<&Item> = catalog.items.iter().filter(|item| item.category == Category::Room).collect();
    for (index, room) in rooms.iter().enumerate() {
        let expected: Vec<String> = if index == 0 { Vec::new() } else { vec![rooms[index - 1].id.clone()] };
        if room.requires() != expected.as_slice() {
            problems.push(format!("{}: a room expansion requires exactly the one before it ({expected:?})", room.id));
        }
    }

    for item in &catalog.items {
        if item.category == Category::Facility
            && !item.requires().iter().any(|r| by_id.get(r.as_str()).is_some_and(|t| t.category == Category::Room))
        {
            problems.push(format!("{}: a facility requires a room expansion", item.id));
        }
        if item.category == Category::Pet
            && !item.requires().iter().any(|r| by_id.get(r.as_str()).is_some_and(|t| t.category == Category::Facility))
        {
            problems.push(format!("{}: a pet requires a facility", item.id));
        }
    }

    for &(category, expected) in counts {
        let count = catalog.items.iter().filter(|item| item.category == category).count();
        if count != expected {
            problems.push(format!("{} items of category {}, expected {expected}", count, category.as_str()));
        }
    }
    problems
}

/// The first item (in file order) on a `requires` cycle, by depth-first search.
fn first_cycle<'a>(catalog: &'a Catalog, by_id: &HashMap<&str, &'a Item>) -> Option<&'a str> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Open,
        Done,
    }
    fn visit<'a>(item: &'a Item, by_id: &HashMap<&str, &'a Item>, marks: &mut HashMap<&'a str, Mark>) -> Option<&'a str> {
        match marks.get(item.id.as_str()) {
            Some(Mark::Done) => return None,
            Some(Mark::Open) => return Some(item.id.as_str()),
            None => {}
        }
        marks.insert(item.id.as_str(), Mark::Open);
        for target in item.requires() {
            if let Some(next) = by_id.get(target.as_str())
                && let Some(found) = visit(next, by_id, marks)
            {
                return Some(found);
            }
        }
        marks.insert(item.id.as_str(), Mark::Done);
        None
    }
    let mut marks = HashMap::new();
    catalog.items.iter().find_map(|item| visit(item, by_id, &mut marks))
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::routing::get;

    use super::*;

    fn source_value() -> Value {
        serde_json::from_str(SOURCE).unwrap()
    }

    /// The shipped catalog with one change, run through parsing and checking; returns the error.
    fn broken(change: impl FnOnce(&mut Value)) -> String {
        let mut value = source_value();
        change(&mut value);
        match parse_and_check(&value.to_string()) {
            Ok(_) => panic!("the broken catalog passed"),
            Err(error) => error,
        }
    }

    fn at<'a>(value: &'a mut Value, id: &str) -> &'a mut Value {
        value["items"].as_array_mut().unwrap().iter_mut().find(|item| item["id"] == id).unwrap()
    }

    fn assert_refused(error: &str, expected: &str) {
        assert!(error.contains(expected), "expected {expected:?} in {error:?}");
    }

    #[test]
    fn the_built_in_catalog_passes_every_check() {
        let catalog = load().unwrap();
        assert_eq!(check(catalog), Vec::<String>::new());
        assert_eq!(catalog.version, "2027.1");
        assert_eq!(catalog.currency.name, "金币");
        for (category, expected) in EXPECTED_COUNTS {
            assert_eq!(catalog.items.iter().filter(|i| i.category == category).count(), expected, "{category:?}");
        }
        assert_eq!(catalog.items.len(), 72);
    }

    #[test]
    fn the_eight_characters_are_the_ui_models() {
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
        let characters: Vec<&str> = builtin().items.iter().filter(|i| i.category == Category::Character).map(|i| i.id.as_str()).collect();
        assert_eq!(characters.len(), 8);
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
            ["room.open-plan", "room.lounge", "room.meeting-room", "room.rooftop"]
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
        assert_refused(
            &broken(|v| at(v, "apparel.head.cap-blue")["id"] = "apparel.top.cap-blue".into()),
            "does not start with apparel.head.",
        );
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
        assert_refused(
            &broken(|v| at(v, "furniture.radio")["assetKey"] = "decor.radio.default".into()),
            "does not start with \"furniture\"",
        );
        assert_refused(&broken(|v| at(v, "apparel.head.cap-blue")["assetKey"] = "apparel.cap.blue".into()), "does not start with \"head\"");
    }

    #[test]
    fn every_category_has_its_exact_count() {
        let error = broken(|v| {
            let items = v["items"].as_array_mut().unwrap();
            items.retain(|item| item["id"] != "apparel.desk.duck-yellow");
        });
        assert_refused(&error, "19 items of category apparel, expected 20");
        let error = broken(|v| {
            let mut extra = at(v, "furniture.radio").clone();
            extra["id"] = "furniture.radio-2".into();
            extra["name"] = "第二台收音机".into();
            extra["assetKey"] = "furniture.radio.two".into();
            v["items"].as_array_mut().unwrap().push(extra);
        });
        assert_refused(&error, "31 items of category furniture, expected 30");
    }

    #[test]
    fn slots_belong_to_apparel_only() {
        assert_refused(&broken(|v| at(v, "furniture.radio")["slot"] = "desk".into()), "only apparel and gear have a slot");
        assert_refused(
            &broken(|v| at(v, "apparel.face.glasses-round").as_object_mut().unwrap().remove("slot").map(|_| ()).unwrap()),
            "apparel needs a slot",
        );
        assert_refused(
            &broken(|v| at(v, "apparel.face.glasses-round")["slot"] = "accessory".into()),
            "\"accessory\" is not an apparel slot",
        );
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
            "id": "gear.chair.cushion",
            "category": "gear",
            "name": "工学坐垫",
            "price": 120,
            "payer": "member",
            "slot": "chair",
            "stackable": false,
            "assetKey": "chair.cushion.default"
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
            "id": "pet.cat-orange",
            "category": "pet",
            "name": "橘猫",
            "price": 1200,
            "payer": "treasury",
            "stackable": false,
            "requires": ["facility.tea-corner"],
            "assetKey": "pet.cat-orange.default"
        })
    }

    #[test]
    fn the_2027_1_items_pass_the_new_rules_unchanged() {
        let loaded_catalog = load().unwrap();
        assert!(check(loaded_catalog).is_empty());
        assert_eq!(loaded_catalog.items.len(), 72);
        assert!(loaded_catalog.sets.is_none());
        for item in &loaded_catalog.items {
            assert!(
                item.availability.is_none()
                    && item.sets.is_none()
                    && item.reward.is_none()
                    && item.decorative.is_none()
                    && item.zone.is_none()
            );
        }
        for cat in [Category::Gear, Category::Facility, Category::Pet] {
            assert_eq!(loaded_catalog.items.iter().filter(|i| i.category == cat).count(), 0);
        }
        assert_eq!(serde_json::to_value(builtin()).unwrap(), source_value());
        assert_eq!(serde_json::to_string(catalog()).unwrap(), serde_json::to_string(&source_value()).unwrap());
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
            "id": "decor.window.sea",
            "category": "decor",
            "name": "海景窗",
            "price": 600,
            "payer": "treasury",
            "decorSlot": "window",
            "stackable": false,
            "assetKey": "decor.window.sea"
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
            "id": "apparel.desk.trophy-100",
            "category": "apparel",
            "name": "百次交付奖杯",
            "price": 300,
            "payer": "member",
            "slot": "desk",
            "stackable": false,
            "reward": true,
            "assetKey": "desk.trophy.hundred"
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
        assert_refused(&broken(|v| at(v, "furniture.radio")["zone"] = "attic".into()), "does not match WorldCatalog");
    }

    #[test]
    fn sets_are_defined_once_and_hold_two_items() {
        let mut value = source_value();
        value["sets"] = serde_json::json!([{ "id": "cozy-lounge", "name": "温馨休息区", "description": "沙发、茶几和落地灯" }]);
        at(&mut value, "furniture.radio")["sets"] = serde_json::json!(["cozy-lounge"]);
        at(&mut value, "furniture.speaker")["sets"] = serde_json::json!(["cozy-lounge"]);
        assert!(parse_and_check(&value.to_string()).is_ok());

        assert_refused(
            &broken(|v| {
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
}
