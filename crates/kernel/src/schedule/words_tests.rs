use super::{hidden, plain};
use crate::orchestrator::intent::is_exact_plan_approval;

// O4c-R M3: every kind of line break and of space is stored as the plain one, tabs stay.
#[test]
fn line_breaks_and_spaces_become_plain() {
    assert_eq!(plain("一\r\n二\r三\n四"), "一\n二\n三\n四");
    let spaces =
        "\u{A0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200A}\u{202F}\u{205F}\u{3000}";
    for space in spaces.chars() {
        let text = plain(&format!("一{space}二"));
        assert_eq!(text, "一 二", "{:x}", u32::from(space));
        assert_eq!(hidden(&text), None);
    }
    assert_eq!(plain("\t缩进"), "\t缩进");
    assert_eq!(hidden("\t缩进\n第二行"), None);
}

// O4c-R M3: the invisible parts of an emoji are fine where they belong and nowhere else.
#[test]
fn emoji_keep_their_invisible_parts() {
    for text in ["好的 ❤️ 谢谢", "家 👨‍👩‍👧", "👩🏽‍💻 写代码", "🏳️‍🌈", "☀︎ 晴", "1️⃣ 第一件", "#️⃣", "🤷‍♂️", "👍🏻", "🇨🇳", "❤️\n❤️"]
    {
        assert_eq!(hidden(&plain(text)), None, "{text}");
    }
    for (text, at, what) in [
        ("确认\u{FE0F}方案", 3, "字形变体符号"),
        ("a\u{FE0E}", 2, "字形变体符号"),
        ("1\u{FE0F} 件", 2, "字形变体符号"),
        ("\u{FE0F}好", 1, "字形变体符号"),
        ("❤\u{FE0F}\u{FE0F}", 3, "字形变体符号"),
        ("确\u{200D}认", 2, "零宽连接符"),
        ("❤\u{200D}认", 2, "零宽连接符"),
        ("认\u{200D}❤", 2, "零宽连接符"),
        ("👨\u{200D}", 2, "零宽连接符"),
        ("👨\u{200D}\u{200D}👩", 2, "零宽连接符"),
        ("好\u{FE00}", 2, "字形变体符号"),
    ] {
        assert_eq!(hidden(text), Some((at, what)), "{text:?}");
    }
}

// O4c-R M3: characters nobody can see are refused, each kind by its name and with its place.
#[test]
fn other_invisible_characters_are_refused_by_name() {
    for (from, to, what) in [
        (0x00, 0x08, "控制字符"),
        (0x0B, 0x0C, "控制字符"),
        (0x0E, 0x1F, "控制字符"),
        (0x7F, 0x9F, "控制字符"),
        (0xAD, 0xAD, "软连字符"),
        (0x034F, 0x034F, "隐形格式符号"),
        (0x061C, 0x061C, "改变文字方向的符号"),
        (0x115F, 0x1160, "空白占位字"),
        (0x17B4, 0x17B5, "隐形格式符号"),
        (0x180B, 0x180F, "字形变体符号"),
        (0x200B, 0x200B, "零宽空格"),
        (0x200C, 0x200D, "零宽连接符"),
        (0x200E, 0x200F, "改变文字方向的符号"),
        (0x2028, 0x2029, "特殊换行符"),
        (0x202A, 0x202E, "改变文字方向的符号"),
        (0x2060, 0x2060, "零宽连接符"),
        (0x2061, 0x2065, "隐形格式符号"),
        (0x2066, 0x2069, "改变文字方向的符号"),
        (0x206A, 0x206F, "隐形格式符号"),
        (0x3164, 0x3164, "空白占位字"),
        (0xFE00, 0xFE0F, "字形变体符号"),
        (0xFEFF, 0xFEFF, "零宽空格（文件开头标记）"),
        (0xFFA0, 0xFFA0, "空白占位字"),
        (0xFFF0, 0xFFFB, "隐形格式符号"),
        (0xE0000, 0xE007F, "隐形标签"),
        (0xE0100, 0xE01EF, "隐形标签"),
    ] {
        for code in from..=to {
            let c = char::from_u32(code).unwrap();
            let text = plain(&format!("确认{c}方案"));
            assert_eq!(hidden(&text), Some((3, what)), "{code:x}");
        }
    }
}

// O4c-R M3: an approval phrase written with odd spaces is one once it is stored.
#[test]
fn a_phrase_with_odd_spaces_is_an_approval_phrase() {
    for text in ["approve\u{A0}plan", "approve\u{3000}plan", "\u{3000}确认方案\r\n", "Approve\u{2003}Plan!"] {
        assert!(is_exact_plan_approval(&plain(text)), "{text:?}");
    }
}
