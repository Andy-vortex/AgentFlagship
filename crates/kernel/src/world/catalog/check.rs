//! Every rule of the catalog (`check`): ids, texts, prices, slots, sets, references and counts.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;

use super::*;
use crate::world::validate;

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

pub(super) fn check_with_counts(catalog: &Catalog, counts: &[(Category, usize)]) -> Vec<String> {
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
        if item.zone.is_none() && item.category == Category::Furniture {
            problem("furniture needs a zone".into());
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
