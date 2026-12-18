//! The built-in catalog (`GET /api/world/catalog`): compiled into the kernel, checked at start,
//! never loaded from disk or network. Item ids are permanent; an item is only ever retired.

use std::sync::OnceLock;

use serde_json::{Value, json};

/// Display name of the currency.
pub const CURRENCY_NAME: &str = "金币";

/// The `WorldCatalog`. Until the catalog block lands it has no items.
pub fn catalog() -> &'static Value {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    CATALOG.get_or_init(|| json!({ "version": "0", "currency": { "name": CURRENCY_NAME }, "items": [] }))
}

/// One `WorldCatalogItem` by id.
pub fn item(id: &str) -> Option<&'static Value> {
    catalog()["items"].as_array()?.iter().find(|item| item["id"] == id)
}
