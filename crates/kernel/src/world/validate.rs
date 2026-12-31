//! Input rules of the world routes (names, tone, slots, ids). The kernel checks everything itself
//! and never trusts the interface.
//!
//! Text fields (world name, member display name, tone text, catchphrase, habit): first the ends are
//! trimmed with the session title's set (JavaScript `trim()`, `repo::trim_session_title`); then
//! the limits count Unicode code points of the trimmed text; then the trimmed text must not hold a
//! character that is not allowed where it stands (`is_allowed_at`). The trimmed text is what gets
//! stored. `text_cases.json` pins the rules; the interface reads the same file.
//!
//! Never allowed: control characters (Unicode Cc: line feed, carriage return, tab, U+0085 …),
//! bidi controls (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069), zero-width characters
//! (U+180E, U+200B, U+200C, U+2060, U+FEFF) and the line and paragraph separators (U+2028,
//! U+2029). The zero width joiner U+200D is allowed only between emoji, so sequences like 👨‍💻
//! work: the character before it is in U+2190–U+2BFF or U+1F000–U+1FAFF or is U+FE0F, and the
//! character after it is in U+2190–U+2BFF or U+1F000–U+1FAFF.

/// `ApparelSlot`: clothes, headwear, glasses and the desk ornament.
#[cfg(test)]
pub const APPAREL_SLOTS: [&str; 5] = ["top", "bottom", "head", "face", "desk"];
/// Slots an apparel item may name: the five of `ApparelSlot` and the hand-held slot.
pub const APPAREL_ITEM_SLOTS: [&str; 6] = ["top", "bottom", "head", "face", "desk", "hand"];
/// `GearSlot`: a member's own desk equipment.
pub const GEAR_SLOTS: [&str; 3] = ["chair", "monitor", "deskset"];
/// `EquipmentSlot`: every slot of the catalog and of the equipment routes, in this order the CHECK on `member_equipment.slot`
/// (sql/009_world_rebuild.sql).
pub const EQUIPMENT_SLOTS: [&str; 9] = ["top", "bottom", "head", "face", "desk", "hand", "chair", "monitor", "deskset"];

/// `TonePreset`.
pub const TONE_PRESETS: [&str; 7] = ["default", "warm", "concise", "humorous", "formal", "calm", "energetic"];

/// `WorldProfile.displayName`: 1..=24 characters after trimming.
pub const WORLD_NAME_MAX: usize = 24;
/// `WorldMemberProfile.displayName`: 1..=16 characters after trimming (null restores the default).
pub const MEMBER_NAME_MAX: usize = 16;
/// `WorldMemberProfile.toneText`: 0..=60 characters after trimming.
pub const TONE_TEXT_MAX: usize = 60;
/// `WorldMemberProfile.catchphrase`: 0..=20 characters after trimming.
pub const CATCHPHRASE_MAX: usize = 20;
/// `MemberAid`: the aids a member can be drawn with, free looks like the characters.
pub const MEMBER_AIDS: [&str; 7] =
    ["wheelchair-blue", "wheelchair-coral", "wheelchair-power", "cane", "white-cane", "crutch", "hearing-aid"];

pub fn is_member_aid(aid: &str) -> bool {
    MEMBER_AIDS.contains(&aid)
}

/// `WorldMemberProfile.habit`: 0..=20 characters after trimming.
pub const HABIT_MAX: usize = 20;

/// Longest `characterKey` (the column's CHECK).
pub const CHARACTER_KEY_MAX: usize = 96;
/// Longest member id in a path.
pub const AGENT_ID_MAX: usize = 128;

#[cfg(test)]
pub fn is_apparel_slot(slot: &str) -> bool {
    APPAREL_SLOTS.contains(&slot)
}

pub fn is_equipment_slot(slot: &str) -> bool {
    EQUIPMENT_SLOTS.contains(&slot)
}

/// An owned item's id: `own_` and 16 lower-case hex digits.
pub fn is_owned_id(id: &str) -> bool {
    id.len() == 20 && id.starts_with("own_") && id[4..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_apparel_item_slot(slot: &str) -> bool {
    APPAREL_ITEM_SLOTS.contains(&slot)
}

pub fn is_gear_slot(slot: &str) -> bool {
    GEAR_SLOTS.contains(&slot)
}

pub fn is_tone_preset(preset: &str) -> bool {
    TONE_PRESETS.contains(&preset)
}

/// Why a text field was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextError {
    /// Shorter than the minimum after trimming (only an empty text, since every minimum is 0 or 1).
    TooShort,
    /// Longer than the maximum after trimming.
    TooLong,
    /// Holds a control, bidi-control, zero-width or line-separator character.
    Forbidden,
}

const ZWJ: char = '\u{200D}';

/// Characters never allowed in a world text, wherever they stand.
fn never_allowed(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'
                | '\u{200C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{FEFF}'
        )
}

/// The emoji ranges a zero width joiner may join.
pub fn is_emoji(c: char) -> bool {
    matches!(c, '\u{2190}'..='\u{2BFF}' | '\u{1F000}'..='\u{1FAFF}')
}

/// Whether `chars[i]` is allowed where it stands (see the module comment).
pub fn is_allowed_at(chars: &[char], i: usize) -> bool {
    let c = chars[i];
    if c == ZWJ {
        let before = i.checked_sub(1).map(|j| chars[j]);
        let after = chars.get(i + 1).copied();
        return before.is_some_and(|b| is_emoji(b) || b == '\u{FE0F}') && after.is_some_and(is_emoji);
    }
    !never_allowed(c)
}

/// Whether every character of `text` is allowed where it stands. No trimming and no length check;
/// `clean_text` does those.
pub fn is_clean_text(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).all(|i| is_allowed_at(&chars, i))
}

/// `text` without every character that is not allowed where it stands (judged on `text` as
/// given). No trimming, no length limit. The result always passes `is_clean_text`: a joiner that
/// stays has emoji on both sides, and emoji are never removed.
pub fn strip_disallowed(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).filter(|&i| is_allowed_at(&chars, i)).map(|i| chars[i]).collect()
}

/// Makes any stored text fit the rules of a field with at most `max` code points: strips the
/// characters not allowed, trims, keeps the first `max` code points, and strips and trims again (a
/// cut can leave a joiner or a space at the end). For data written to the database without going
/// through the routes. The result passes `clean_text(result, 0, max)` unchanged.
pub fn sanitize_text(raw: &str, max: usize) -> String {
    let stripped = strip_disallowed(raw);
    let cut: String = trim(&stripped).chars().take(max).collect();
    trim(&strip_disallowed(&cut)).to_string()
}

/// The ends trimmed the way session titles are (JavaScript `trim()`).
pub fn trim(raw: &str) -> &str {
    crate::repo::trim_session_title(raw)
}

/// Trims `raw` and checks it: `min..=max` characters (code points), then every character allowed
/// where it stands. Returns the trimmed text, which is what gets stored.
pub fn clean_text(raw: &str, min: usize, max: usize) -> Result<String, TextError> {
    let trimmed = trim(raw);
    let count = trimmed.chars().count();
    if count < min {
        return Err(TextError::TooShort);
    }
    if count > max {
        return Err(TextError::TooLong);
    }
    if !is_clean_text(trimmed) {
        return Err(TextError::Forbidden);
    }
    Ok(trimmed.to_string())
}

/// A member id in a path: 1..=128 of `[A-Za-z0-9._:@-]`.
pub fn is_agent_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= AGENT_ID_MAX
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'-'))
}

/// A catalog item id: `^[a-z0-9]+(\.[a-z0-9-]+)+$` (lower-case letters, digits, dots between
/// segments, hyphens after the first segment).
pub fn is_catalog_id(id: &str) -> bool {
    let mut segments = id.split('.');
    let first = segments.next().unwrap_or_default();
    let rest: Vec<&str> = segments.collect();
    !first.is_empty()
        && first.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && !rest.is_empty()
        && rest.iter().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}

/// `characterKey`: the id of a built-in catalog item with `category = 'character'`
/// (`catalog::is_character`); a catalog item id, not an asset key. Retired characters still count:
/// they are free and never bought, so retiring one only hides it from pickers.
pub fn is_character_key(key: &str) -> bool {
    key.len() <= CHARACTER_KEY_MAX && is_catalog_id(key) && super::catalog::is_character(key)
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn shared_cases() -> Value {
        serde_json::from_str(include_str!("text_cases.json")).unwrap()
    }

    /// `text_cases.json`: the same table the interface reads.
    #[test]
    fn texts_follow_the_shared_cases() {
        let table = shared_cases();
        let limits = &table["limits"];
        for (field, (min, max)) in [
            ("worldName", (1, WORLD_NAME_MAX)),
            ("memberName", (1, MEMBER_NAME_MAX)),
            ("toneText", (0, TONE_TEXT_MAX)),
            ("catchphrase", (0, CATCHPHRASE_MAX)),
            ("habit", (0, HABIT_MAX)),
        ] {
            assert_eq!((limits[field]["min"].as_u64(), limits[field]["max"].as_u64()), (Some(min), Some(max as u64)), "{field}");
        }
        let cases = table["cases"].as_array().unwrap();
        assert!(cases.len() >= 80);
        let mut wrong = Vec::new();
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let field = case["field"].as_str().unwrap();
            let (min, max) = (limits[field]["min"].as_u64().unwrap() as usize, limits[field]["max"].as_u64().unwrap() as usize);
            let expected = match (case.get("value"), case["error"].as_str()) {
                (Some(value), None) => Ok(value.as_str().unwrap().to_string()),
                (None, Some("tooShort")) => Err(TextError::TooShort),
                (None, Some("tooLong")) => Err(TextError::TooLong),
                (None, Some("forbidden")) => Err(TextError::Forbidden),
                _ => panic!("{name}: a case has a value or a known error"),
            };
            let got = clean_text(case["input"].as_str().unwrap(), min, max);
            if got != expected {
                wrong.push(format!("{name}: got {got:?}, expected {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{} of {} cases differ:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
    }

    #[test]
    fn the_slot_list_is_the_table_check() {
        let sql = include_str!("../../sql/007_world.sql");
        let listed: Vec<String> = APPAREL_SLOTS.iter().map(|s| format!("'{s}'")).collect();
        assert!(sql.contains(&format!("CHECK (slot IN ({}))", listed.join(", "))));
        assert!(is_apparel_slot("face") && is_apparel_slot("desk") && !is_apparel_slot("accessory"));
    }

    #[test]
    fn the_equipment_slots_are_the_rebuilt_table_check() {
        let sql = include_str!("../../sql/009_world_rebuild.sql");
        let listed: Vec<String> = EQUIPMENT_SLOTS.iter().map(|s| format!("'{s}'")).collect();
        assert!(sql.contains(&format!("CHECK (slot IN ({}))", listed.join(", "))));
        let joined: Vec<&str> = APPAREL_ITEM_SLOTS.iter().chain(GEAR_SLOTS.iter()).copied().collect();
        assert_eq!(joined.as_slice(), EQUIPMENT_SLOTS.as_slice());
        assert_eq!(&APPAREL_ITEM_SLOTS[..5], APPAREL_SLOTS.as_slice());
        assert!(is_apparel_item_slot("hand") && !is_apparel_item_slot("chair"));
        assert!(is_gear_slot("chair") && is_gear_slot("monitor") && is_gear_slot("deskset") && !is_gear_slot("hand"));
    }

    /// Every bound of every text field: exactly at the limit, one over, blank, trimmed, emoji and
    /// CJK counted by code point rather than byte.
    #[test]
    fn text_limits_count_code_points_of_the_trimmed_text() {
        for (max, min) in [(WORLD_NAME_MAX, 1), (MEMBER_NAME_MAX, 1), (TONE_TEXT_MAX, 0), (CATCHPHRASE_MAX, 0)] {
            let at = "办".repeat(max);
            assert_eq!(clean_text(&at, min, max), Ok(at.clone()), "{max} CJK characters ({} bytes) fit", at.len());
            assert_eq!(clean_text(&"办".repeat(max + 1), min, max), Err(TextError::TooLong), "{max} + 1");
            let emoji = "😀".repeat(max);
            assert_eq!(clean_text(&emoji, min, max), Ok(emoji.clone()), "a 4-byte emoji counts once");
            assert_eq!(clean_text(&format!("{emoji}a"), min, max), Err(TextError::TooLong));
            let padded = format!("  \t{at}\u{3000} \n");
            assert_eq!(clean_text(&padded, min, max), Ok(at.clone()), "surrounding whitespace is not counted and not kept");
            let blank = clean_text(" \t\u{3000}\n ", min, max);
            if min == 0 {
                assert_eq!(blank, Ok(String::new()), "an optional text may be blank and becomes empty");
            } else {
                assert_eq!(blank, Err(TextError::TooShort), "a blank name is refused");
                assert_eq!(clean_text("", min, max), Err(TextError::TooShort));
            }
        }
        assert_eq!(clean_text("a", 1, 1), Ok("a".into()));
        assert_eq!(clean_text(" 我的 办公室 ", 1, WORLD_NAME_MAX), Ok("我的 办公室".into()), "inner spaces stay");
        // An emoji with a skin tone is two code points.
        assert_eq!(clean_text("👍🏽", 1, 1), Err(TextError::TooLong));
        assert_eq!(clean_text("👍🏽", 1, 2), Ok("👍🏽".into()));
    }

    #[test]
    fn control_bidi_zero_width_and_line_breaks_are_refused_inside_the_text() {
        let refused = [
            '\u{0}', '\u{7}', '\t', '\n', '\r', '\u{1b}', '\u{7f}', '\u{85}', '\u{9f}', // Cc
            '\u{61c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', // bidi
            '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', // bidi isolates
            '\u{180e}', '\u{200b}', '\u{200c}', '\u{2060}', '\u{feff}', // zero width
            '\u{2028}', '\u{2029}', // line and paragraph separators
        ];
        for c in refused {
            assert!(never_allowed(c), "U+{:04X}", c as u32);
            assert!(!is_clean_text(&format!("a{c}b")), "U+{:04X} inside", c as u32);
            assert!(!is_clean_text(&format!("😀{c}😀")), "U+{:04X} between emoji", c as u32);
            assert_eq!(clean_text(&format!("a{c}b"), 0, 60), Err(TextError::Forbidden), "U+{:04X} inside", c as u32);
        }
        // Over every code point: exactly Cc and the list above are never allowed; the joiner is
        // decided by its neighbours.
        for c in (0..=0x10FFFFu32).filter_map(char::from_u32) {
            assert_eq!(never_allowed(c), c.is_control() || refused.contains(&c), "U+{:04X}", c as u32);
        }
        assert!(!never_allowed(ZWJ));
        // Bidi and zero-width characters are not trimmed, so they are refused at the ends too.
        for c in ['\u{200b}', '\u{202e}', '\u{2066}', '\u{200d}'] {
            assert_eq!(clean_text(&format!("{c}ab"), 1, 24), Err(TextError::Forbidden), "leading U+{:04X}", c as u32);
            assert_eq!(clean_text(&format!("ab{c}"), 1, 24), Err(TextError::Forbidden), "trailing U+{:04X}", c as u32);
        }
        for c in ['a', '中', ' ', '\u{3000}', '😀', 'é', '\u{301}', '-', '<', '&', '\u{fe0f}'] {
            assert!(!never_allowed(c), "U+{:04X} is allowed", c as u32);
        }
        // Length is checked first; either way the text is refused.
        assert_eq!(clean_text("a\u{0}b", 0, 1), Err(TextError::TooLong));
    }

    #[test]
    fn the_joiner_is_allowed_only_between_emoji() {
        // Edges of the two ranges, on each side.
        for (before, after, allowed) in [
            ('\u{2190}', '\u{2BFF}', true),
            ('\u{2BFF}', '\u{2190}', true),
            ('\u{1F000}', '\u{1FAFF}', true),
            ('\u{1FAFF}', '\u{1F000}', true),
            ('\u{FE0F}', '\u{1F308}', true),
            ('\u{218F}', '\u{1F4BB}', false),
            ('\u{2C00}', '\u{1F4BB}', false),
            ('\u{1EFFF}', '\u{1F4BB}', false),
            ('\u{1FB00}', '\u{1F4BB}', false),
            ('\u{1F468}', '\u{218F}', false),
            ('\u{1F468}', '\u{2C00}', false),
            ('\u{1F468}', '\u{1EFFF}', false),
            ('\u{1F468}', '\u{1FB00}', false),
            ('\u{1F468}', '\u{FE0F}', false),
            ('a', '\u{1F468}', false),
            ('\u{1F468}', 'a', false),
            ('\u{1F468}', ZWJ, false),
        ] {
            let text: String = [before, ZWJ, after].iter().collect();
            assert_eq!(is_clean_text(&text), allowed, "U+{:04X} ZWJ U+{:04X}", before as u32, after as u32);
        }
        assert!(!is_clean_text("\u{200D}") && !is_clean_text("\u{200D}😀") && !is_clean_text("😀\u{200D}"));
        assert_eq!(clean_text(" 👨\u{200D}💻 ", 1, 3), Ok("👨\u{200D}💻".into()), "three code points");
        assert_eq!(clean_text("👨\u{200D}💻", 1, 2), Err(TextError::TooLong));
    }

    /// `strip_disallowed` and `sanitize_text` (for W4's cleaning of stored data): the shared cases,
    /// then over generated mixes of every kind of character.
    #[test]
    fn stripping_and_sanitizing_always_leave_valid_text() {
        let table = shared_cases();
        for case in table["strip"].as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            assert_eq!(strip_disallowed(input), case["output"].as_str().unwrap(), "strip {input:?}");
        }
        for case in table["sanitize"].as_array().unwrap() {
            let (input, max) = (case["input"].as_str().unwrap(), case["max"].as_u64().unwrap() as usize);
            assert_eq!(sanitize_text(input, max), case["output"].as_str().unwrap(), "sanitize {input:?} {max}");
        }
        // Every string of up to 4 characters from a mix of allowed, never allowed, joiner, emoji,
        // FE0F and trimmed characters.
        let alphabet = ['a', '中', ' ', '\u{3000}', '\u{FEFF}', '\n', '\u{85}', '\u{200B}', '\u{202E}', ZWJ, '\u{FE0F}', '😀', '\u{2764}'];
        let mut texts = vec![String::new()];
        let mut level = vec![String::new()];
        for _ in 0..4 {
            level = level.iter().flat_map(|t| alphabet.iter().map(move |c| format!("{t}{c}"))).collect();
            texts.extend(level.iter().cloned());
        }
        assert!(texts.len() > 28_000);
        for text in &texts {
            let stripped = strip_disallowed(text);
            assert!(is_clean_text(&stripped), "strip {text:?} -> {stripped:?}");
            assert_eq!(strip_disallowed(&stripped), stripped, "strip is idempotent for {text:?}");
            if is_clean_text(text) {
                assert_eq!(&stripped, text, "a clean text is left alone");
            }
            for max in [0, 1, 2, 3, 60] {
                let sanitized = sanitize_text(text, max);
                assert_eq!(clean_text(&sanitized, 0, max), Ok(sanitized.clone()), "sanitize {text:?} {max}");
            }
        }
    }

    #[test]
    fn tone_presets_are_the_listed_ones() {
        for preset in TONE_PRESETS {
            assert!(is_tone_preset(preset));
        }
        for preset in ["", "Default", "DEFAULT", " warm", "warm ", "angry", "default\n"] {
            assert!(!is_tone_preset(preset), "{preset:?}");
        }
    }

    #[test]
    fn agent_ids_in_paths() {
        for id in ["codex", "claude", "api_1a2b3c4d", "a", "x.y-z_w:v@u", &"a".repeat(128)] {
            assert!(is_agent_id(id), "{id}");
        }
        for id in ["", &"a".repeat(129), "a b", "a/b", "a\\b", "..%2f", "中", "a\n", "a#b"] {
            assert!(!is_agent_id(id), "{id:?}");
        }
    }

    #[test]
    fn character_keys_are_character_items_of_the_built_in_catalog() {
        let items = crate::world::catalog::catalog()["items"].as_array().cloned().unwrap();
        let characters: Vec<&str> = items.iter().filter(|i| i["category"] == "character").map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(characters.len(), 16);
        for id in &characters {
            assert!(is_character_key(id), "{id}");
        }
        // Items of every other category are not characters.
        for item in items.iter().filter(|i| i["category"] != "character") {
            let id = item["id"].as_str().unwrap();
            assert!(is_catalog_id(id) && !is_character_key(id), "{id}");
        }
        // The asset key of a character is not its id.
        for item in items.iter().filter(|i| i["category"] == "character") {
            let asset = item["assetKey"].as_str().unwrap();
            if asset != item["id"] {
                assert!(!is_character_key(asset), "asset key {asset}");
            }
        }
        for key in [
            "",
            "character",
            "character.",
            ".male-a",
            "Character.male-a",
            "character.Male-a",
            "character..male-a",
            "character.male_a",
            "character/male-a",
            "character.male-a/../x",
            "character:male-a",
            " character.male-a",
            "character.male-a ",
            "character.male-z",
            "character.not-in-the-catalog",
        ] {
            assert!(!is_character_key(key), "{key:?}");
        }
        for key in ["", "character", ".male-a", "Character.male-a", "character..male-a", "character.male_a", "character/male-a", "-a.b"] {
            assert!(!is_catalog_id(key), "{key:?}");
        }
        assert!(is_catalog_id("character.male-z") && is_catalog_id("a.b-c.d"));
        assert!(!is_character_key(&format!("character.{}", "a".repeat(CHARACTER_KEY_MAX))), "over 96 characters");
    }
}
