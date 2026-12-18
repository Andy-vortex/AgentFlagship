//! Input rules of the world routes (names, tone, slots, ids). The kernel checks everything itself
//! and never trusts the interface.
//!
//! Text fields (world name, member display name, tone text, catchphrase) are trimmed of leading
//! and trailing whitespace (`char::is_whitespace`) first; their limits count Unicode scalar values
//! (code points) of the trimmed text, and the trimmed text is what gets stored. The trimmed text
//! must not contain a control character (Unicode Cc, which covers line feed, carriage return and
//! tab), a bidi control (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069), a zero-width
//! character (U+200B–U+200F, U+2060, U+FEFF) or a line or paragraph separator (U+2028, U+2029).

/// `ApparelSlot`: the five equipment slots (the character is `MemberProfile.characterKey`, not a
/// slot). The same list is the CHECK on `member_equipment.slot`.
pub const APPAREL_SLOTS: [&str; 5] = ["top", "bottom", "head", "face", "desk"];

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
/// Longest `characterKey` (the column's CHECK).
pub const CHARACTER_KEY_MAX: usize = 96;
/// Longest member id in a path.
pub const AGENT_ID_MAX: usize = 128;

pub fn is_apparel_slot(slot: &str) -> bool {
    APPAREL_SLOTS.contains(&slot)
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

/// Characters a world text may not contain (see the module comment).
pub fn is_forbidden_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}' | '\u{FEFF}')
}

/// Trims `raw` and checks it: `min..=max` characters (code points) and no forbidden character.
/// Returns the trimmed text, which is what gets stored.
pub fn clean_text(raw: &str, min: usize, max: usize) -> Result<String, TextError> {
    let trimmed = raw.trim();
    let count = trimmed.chars().count();
    if count < min {
        return Err(TextError::TooShort);
    }
    if count > max {
        return Err(TextError::TooLong);
    }
    if trimmed.chars().any(is_forbidden_char) {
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

/// `characterKey`: a catalog id of at most 96 characters for which `is_character` holds (an item of
/// the catalog with `category = 'character'`). The format is checked first, so `is_character` only
/// ever sees well-formed ids.
pub fn is_character_key(key: &str, is_character: &dyn Fn(&str) -> bool) -> bool {
    key.len() <= CHARACTER_KEY_MAX && is_catalog_id(key) && is_character(key)
}

/// Whether the built-in catalog has `id` as a `category = 'character'` item. Retired characters
/// still count: they are free and never bought, so retiring one only hides it from pickers.
pub fn catalog_character(id: &str) -> bool {
    super::catalog::item(id).is_some_and(|item| item["category"] == "character")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slot_list_is_the_table_check() {
        let sql = include_str!("../../sql/007_world.sql");
        let listed: Vec<String> = APPAREL_SLOTS.iter().map(|s| format!("'{s}'")).collect();
        assert!(sql.contains(&format!("CHECK (slot IN ({}))", listed.join(", "))));
        assert!(is_apparel_slot("face") && is_apparel_slot("desk") && !is_apparel_slot("accessory"));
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
            '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}', // zero width
            '\u{2028}', '\u{2029}', // line and paragraph separators
        ];
        for c in refused {
            assert!(is_forbidden_char(c), "U+{:04X}", c as u32);
            assert_eq!(clean_text(&format!("a{c}b"), 0, 60), Err(TextError::Forbidden), "U+{:04X} inside", c as u32);
        }
        // Zero-width and bidi characters are not whitespace, so they are not trimmed away either.
        for c in ['\u{200b}', '\u{feff}', '\u{202e}', '\u{2066}'] {
            assert_eq!(clean_text(&format!("{c}ab"), 1, 24), Err(TextError::Forbidden), "leading U+{:04X}", c as u32);
            assert_eq!(clean_text(&format!("ab{c}"), 1, 24), Err(TextError::Forbidden), "trailing U+{:04X}", c as u32);
        }
        for c in ['a', '中', ' ', '\u{3000}', '😀', 'é', '\u{301}', '-', '<', '&'] {
            assert!(!is_forbidden_char(c), "U+{:04X} is allowed", c as u32);
        }
        // Length is checked first; either way the text is refused.
        assert_eq!(clean_text("a\u{0}b", 0, 1), Err(TextError::TooLong));
        assert_eq!(clean_text("<b>&amp;</b>", 0, 20), Ok("<b>&amp;</b>".into()), "markup is plain text, stored as is");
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
    fn character_keys_are_catalog_ids_of_character_items() {
        let catalog = |id: &str| id == "character.male-a" || id == "character.female-d" || id == "a.b";
        for key in ["character.male-a", "character.female-d", "a.b"] {
            assert!(is_catalog_id(key) && is_character_key(key, &catalog), "{key}");
        }
        // Well-formed but not a character item of the catalog.
        assert!(is_catalog_id("character.male-z") && !is_character_key("character.male-z", &catalog));
        let asked = std::cell::Cell::new(0);
        let counting = |_: &str| {
            asked.set(asked.get() + 1);
            true
        };
        for key in [
            "",
            "character",
            "character.",
            ".male-a",
            "Character.male-a",
            "character.Male-a",
            "character..male-a",
            "character.male_a",
            "-character.male-a",
            "character/male-a",
            "character.male-a/../x",
            "character:male-a",
            " character.male-a",
            "character.male-a ",
            "kenney.character.male-a\\x",
        ] {
            assert!(!is_catalog_id(key), "{key:?}");
            assert!(!is_character_key(key, &counting), "{key:?}");
        }
        let long = format!("character.{}", "a".repeat(CHARACTER_KEY_MAX - 10));
        assert_eq!(long.len(), CHARACTER_KEY_MAX);
        assert!(is_character_key(&long, &counting));
        assert!(!is_character_key(&format!("{long}a"), &counting), "97 characters");
        assert_eq!(asked.get(), 1, "the catalog is only asked about well-formed keys");
    }

    #[test]
    fn the_built_in_catalog_decides_which_characters_exist() {
        // Every id the catalog lists as a character is accepted; nothing else is.
        let items = crate::world::catalog::catalog()["items"].as_array().cloned().unwrap_or_default();
        for item in &items {
            let id = item["id"].as_str().unwrap();
            assert_eq!(catalog_character(id), item["category"] == "character", "{id}");
        }
        assert!(!catalog_character("character.not-in-the-catalog"));
    }
}
