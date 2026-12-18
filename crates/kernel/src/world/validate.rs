//! Input rules of the world routes (names, tone, slots, ids). The kernel checks everything itself
//! and never trusts the interface.

/// `ApparelSlot`: the five equipment slots (the character is `MemberProfile.characterKey`, not a
/// slot). The same list is the CHECK on `member_equipment.slot`.
pub const APPAREL_SLOTS: [&str; 5] = ["top", "bottom", "head", "face", "desk"];

/// `TonePreset`.
pub const TONE_PRESETS: [&str; 7] = ["default", "warm", "concise", "humorous", "formal", "calm", "energetic"];

pub fn is_apparel_slot(slot: &str) -> bool {
    APPAREL_SLOTS.contains(&slot)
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
}
