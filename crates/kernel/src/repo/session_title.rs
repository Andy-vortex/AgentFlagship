//! The session title rule, the same in both kernels and in the UI's `checkSessionTitle`:
//! trim the ends, then 1 to 100 Unicode code points with no control character (category Cc).
//! `session_title_cases.json` pins it; the TypeScript kernel's test reads the same file.

/// Upper bound in Unicode code points (not bytes, not UTF-16 units).
pub const SESSION_TITLE_MAX: usize = 100;

/// What is trimmed from both ends: JavaScript's `String.prototype.trim` set (WhiteSpace and
/// LineTerminator). Rust's `str::trim` differs on two code points: it also trims U+0085 and does
/// not trim U+FEFF. U+180E is trimmed by neither.
const TRIMMED: &[char] = &[
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}',
    '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}', '\u{FEFF}',
];

/// The title with its ends trimmed (see `TRIMMED`).
pub fn trim_session_title(raw: &str) -> &str {
    raw.trim_matches(TRIMMED)
}

/// The trimmed title, or the message of the `400 INVALID_SESSION` that refuses it.
pub fn check_session_title(raw: &str) -> Result<String, String> {
    let title = trim_session_title(raw);
    if title.is_empty() {
        return Err("会话标题不能为空".into());
    }
    // Category Cc is exactly U+0000..U+001F and U+007F..U+009F, which is `char::is_control`.
    if title.chars().any(char::is_control) {
        return Err("会话标题不能包含换行、制表符等控制字符".into());
    }
    let length = title.chars().count();
    if length > SESSION_TITLE_MAX {
        return Err(format!("会话标题最多 {SESSION_TITLE_MAX} 个字符，现在是 {length} 个"));
    }
    Ok(title.to_string())
}

/// The title the kernel gives a session created without one: `工作区 · <last folder name>`
/// (`默认会话` without a folder name), held to the same rule as a typed title. A control
/// character in the folder name becomes a space, the result is cut to [`SESSION_TITLE_MAX`]
/// code points (a cut never splits a code point) and trimmed again, so it always passes
/// [`check_session_title`].
pub fn default_session_title(workspace: &str) -> String {
    let segment = workspace.split(['/', '\\']).rfind(|s| !s.is_empty()).unwrap_or_default();
    let cleaned: String = segment.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name = match trim_session_title(&cleaned) {
        "" => "默认会话",
        name => name,
    };
    let full = format!("工作区 · {name}");
    let cut: String = full.chars().take(SESSION_TITLE_MAX).collect();
    trim_session_title(&cut).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn default_titles_follow_the_rule() {
        let long_ascii = "a".repeat(300);
        let long_cjk = "项".repeat(200);
        let emoji = "😀".repeat(150);
        // The cut lands on a space right after the prefix "工作区 · " (6 code points).
        let space_at_cut = format!("{} {}", "b".repeat(93), "c".repeat(50));
        let cases: Vec<(String, String)> = vec![
            ("/home/me/project".into(), "工作区 · project".into()),
            ("D:\\work\\项目\\".into(), "工作区 · 项目".into()),
            ("".into(), "工作区 · 默认会话".into()),
            ("///".into(), "工作区 · 默认会话".into()),
            ("/tmp/ \t\n".into(), "工作区 · 默认会话".into()),
            ("/tmp/a\nb\u{7f}c\u{85}".into(), "工作区 · a b c".into()),
            (format!("/x/{long_ascii}"), format!("工作区 · {}", "a".repeat(94))),
            (format!("/x/{long_cjk}"), format!("工作区 · {}", "项".repeat(94))),
            (format!("/x/{emoji}"), format!("工作区 · {}", "😀".repeat(94))),
            (format!("/x/{space_at_cut}"), format!("工作区 · {}", "b".repeat(93))),
            (format!("/x/{}  y", "d".repeat(93)), format!("工作区 · {}", "d".repeat(93))),
        ];
        for (workspace, expected) in cases {
            let title = default_session_title(&workspace);
            assert_eq!(title, expected, "{workspace:?}");
            assert_eq!(check_session_title(&title), Ok(title.clone()), "{workspace:?}");
            assert!(title.chars().count() <= SESSION_TITLE_MAX);
        }
    }

    #[test]
    fn titles_follow_the_shared_cases() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("session_title_cases.json")).unwrap();
        assert!(cases.len() >= 30);
        for case in &cases {
            let name = case["name"].as_str().unwrap();
            let expected = match (case.get("title"), case.get("error")) {
                (Some(title), None) => Ok(title.as_str().unwrap().to_string()),
                (None, Some(error)) => Err(error.as_str().unwrap().to_string()),
                _ => panic!("{name}: a case has either title or error"),
            };
            assert_eq!(check_session_title(case["input"].as_str().unwrap()), expected, "{name}");
        }
    }

    #[test]
    fn the_trimmed_set_is_javascript_trim() {
        // Every code point the two trims disagree on, and the one that left White_Space.
        assert_eq!(trim_session_title("\u{FEFF}x\u{FEFF}"), "x");
        assert_eq!("\u{FEFF}x".trim(), "\u{FEFF}x");
        assert_eq!(trim_session_title("\u{85}x\u{85}"), "\u{85}x\u{85}");
        assert_eq!("\u{85}x".trim(), "x");
        assert_eq!(trim_session_title("\u{180E}x"), "\u{180E}x");
        // Apart from those, the set is Rust's White_Space.
        for c in (0..=0x10FFFFu32).filter_map(char::from_u32) {
            let in_set = TRIMMED.contains(&c);
            let expected = (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}';
            assert_eq!(in_set, expected, "U+{:04X}", c as u32);
        }
    }

    #[test]
    fn control_is_exactly_category_cc() {
        for c in (0..=0x10FFFFu32).filter_map(char::from_u32) {
            let cc = matches!(c as u32, 0..=0x1F | 0x7F..=0x9F);
            assert_eq!(c.is_control(), cc, "U+{:04X}", c as u32);
        }
    }
}
