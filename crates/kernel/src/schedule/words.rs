//! The words of a scheduled task as they are stored: what the user sees is what is said later.
//! Line breaks and the odd spaces Chinese input methods and web pages leave behind become plain
//! ones; the invisible parts of an emoji stay with their emoji; any other character nobody can see
//! is refused by name. The user approves no text here, so this is a separate, milder rule than the
//! one for workspace commands (`consent.rs`, whose table of characters it reads).

use std::sync::LazyLock;

use regex::Regex;

use crate::consent::is_hidden_character;

static PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\p{Extended_Pictographic}\p{Regional_Indicator}]$").expect("pictures"));

fn is_picture(c: char) -> bool {
    PICTURE.is_match(c.encode_utf8(&mut [0; 4]))
}

fn is_skin_tone(c: char) -> bool {
    ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
}

/// Line breaks as `\n`, and every space separator as a plain space.
pub fn plain(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\r' => '\n',
            '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            c => c,
        })
        .collect()
}

/// Whether the character at `at` is an invisible part of an emoji: a variation selector right after
/// its picture (or inside a keycap such as `1️⃣`), or a joiner between two pictures.
fn belongs_to_emoji(text: &[char], at: usize) -> bool {
    let before = |back: usize| at.checked_sub(back).map(|i| text[i]);
    let after = text.get(at + 1).copied();
    match text[at] {
        '\u{FE0F}' if after == Some('\u{20E3}') => before(1).is_some_and(|c| c.is_ascii_digit() || c == '#' || c == '*'),
        '\u{FE0E}' | '\u{FE0F}' => before(1).is_some_and(is_picture),
        '\u{200D}' => {
            let joined = match before(1) {
                Some(c) if c == '\u{FE0F}' || is_skin_tone(c) => before(2),
                other => other,
            };
            joined.is_some_and(is_picture) && after.is_some_and(is_picture)
        }
        _ => false,
    }
}

/// The first character nobody can see that does not belong to an emoji, with its place (from 1) and
/// its name. `text` is `plain` already; line breaks are for the caller to judge.
pub fn hidden(text: &str) -> Option<(usize, &'static str)> {
    let text: Vec<char> = text.chars().collect();
    let found = (0..text.len()).find(|&i| text[i] != '\n' && is_hidden_character(text[i]) && !belongs_to_emoji(&text, i))?;
    Some((found + 1, name(text[found])))
}

/// What a character nobody can see is called.
fn name(c: char) -> &'static str {
    match c {
        '\u{200B}' => "零宽空格",
        '\u{200C}' | '\u{200D}' | '\u{2060}' => "零宽连接符",
        '\u{FEFF}' => "零宽空格（文件开头标记）",
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => "改变文字方向的符号",
        '\u{00AD}' => "软连字符",
        '\u{2028}' | '\u{2029}' => "特殊换行符",
        '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}' => "空白占位字",
        '\u{180B}'..='\u{180F}' | '\u{FE00}'..='\u{FE0F}' => "字形变体符号",
        '\u{E0000}'..='\u{E0FFF}' => "隐形标签",
        c if c.is_control() => "控制字符",
        _ => "隐形格式符号",
    }
}

#[cfg(test)]
#[path = "words_tests.rs"]
mod tests;
