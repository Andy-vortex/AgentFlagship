//! The built-in catalog (`GET /api/world/catalog`): `assets/world-catalog.json`, compiled into the
//! kernel and checked once at start-up (`load`; a catalog that fails is a start-up error), never
//! loaded from disk or network. Item ids are permanent; an item is only ever retired.
//!
//! Parsing is strict: an unknown field or an explicit `null` anywhere is refused. `check` holds
//! every rule of the catalog; the unit tests (`tests.rs`,
//! `tests_rules.rs`) break the file one rule at a time.

use std::sync::OnceLock;

use axum::http::StatusCode;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::server::json_response;

mod check;
mod season;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_rules;

pub use check::check;
pub use season::{Availability, Day, month_day, today};

/// Display name of the currency.
pub const CURRENCY_NAME: &str = "金币";

/// The catalog file, as compiled in.
const SOURCE: &str = include_str!("../../../assets/world-catalog.json");

/// How many items each category has in this version of the catalog (retired ones included).
///
/// The one place where the numbers are written down, together with `EXPECTED_SETS`: the tests here, of the UI
/// (`packages/ui/test/fixtures/catalogCounts.ts`) and of the contract
/// (`packages/kernel-conformance/test/world-catalog.test.ts`) all read them here.
/// 并入别的小世界块时由计划方重算。
pub const EXPECTED_COUNTS: [(Category, usize); 8] = [
    (Category::Character, 16),
    (Category::Apparel, 107),
    (Category::Gear, 12),
    (Category::Furniture, 78),
    (Category::Decor, 38),
    (Category::Room, 6),
    (Category::Facility, 10),
    (Category::Pet, 6),
];
/// How many sets it has: outfits, furnishings and seasons.
#[cfg(test)]
const EXPECTED_SETS: usize = 25;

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
    #[cfg(test)]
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
    #[cfg(test)]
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
#[cfg(test)]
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
