use std::collections::BTreeSet;
use std::fs;

use super::*;
use crate::local::writeback::volume_ignores_case;
use crate::util::test_dir;

const NONE: &BTreeSet<String> = &BTreeSet::new();

fn pair(a: &str, b: &str) -> Vec<(String, String)> {
    vec![(a.to_string(), b.to_string())]
}

// Microsoft's list and what Git for Windows refuses, and nothing that only looks like them.
#[test]
fn device_names_in_any_case_and_with_any_ending() {
    let devices = [
        "CON",
        "prn",
        "Aux",
        "nul",
        "aux.txt",
        "NUL.tar.gz",
        "com1",
        "COM9.log",
        "lpt1",
        "LPT9.x",
        "conin$",
        "CONOUT$.txt",
        "aux .txt",
        "LPT0",
    ];
    for name in devices.into_iter().chain(["com\u{b9}", "COM\u{b2}.txt", "lpt\u{b3}.a"]) {
        assert!(is_device(name), "{name}");
        assert!(unusable_on_windows(name).is_some_and(|why| why.contains("未纳入") && why.contains("不会改动")), "{name}");
    }
    for name in ["COM0", "com0.txt", "com10", "COM", "lpt", "auxiliary", "con-1", "console", "my.aux", "nul_", "com\u{2074}", "a.con"] {
        assert!(!is_device(name) && unusable_on_windows(name).is_none(), "{name}");
    }
    for name in ["尾点.", "尾格 ", "a. .", "x.txt "] {
        assert!(!is_device(name) && unusable_on_windows(name).is_some_and(|why| why.contains("结尾")), "{name}");
    }
}

// Read off the folder, so it goes by what this disk really does.
#[test]
fn a_name_comes_back_as_the_disk_spells_it() {
    let root = test_dir("names-spelled");
    fs::create_dir_all(root.join("Src/Deep")).unwrap();
    fs::write(root.join("Src/Deep/Readme.md"), b"x").unwrap();
    let mut names = Names::new(&root);
    assert_eq!(names.on_disk("Src/Deep/Readme.md"), "Src/Deep/Readme.md");
    assert_eq!(names.on_disk("Src/no/such.md"), "Src/no/such.md");
    let other = names.on_disk("src/deep/README.md");
    assert_eq!(other, if volume_ignores_case(&root) { "Src/Deep/Readme.md" } else { "src/deep/README.md" });
}

// A renaming in the case alone, of a file or of the folders above it, with the same content or another: nobody may
// see the deletion without the file that comes for it.
#[test]
fn a_renaming_in_the_case_alone_is_found_as_a_pair() {
    let root = test_dir("names-twins");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/Readme.md"), b"x").unwrap();
    let ignores = volume_ignores_case(&root);
    let of = |changes: &[(&str, bool)], stays: &BTreeSet<String>| twins(&root, ignores, changes, stays);
    let found = |pairs: Vec<(String, String)>| if ignores { pairs } else { Vec::new() };
    for changes in [[("src/README.md", true), ("src/Readme.md", false)], [("src/Readme.md", false), ("src/README.md", true)]] {
        assert_eq!(of(&changes, NONE), found(pair("src/README.md", "src/Readme.md")));
    }
    assert_eq!(of(&[("SRC/Readme.md", true), ("src/Readme.md", false)], NONE), found(pair("SRC/Readme.md", "src/Readme.md")));
    // One that comes beside a file of the result that nobody changed.
    let stays = BTreeSet::from(["src/Readme.md".to_string()]);
    assert_eq!(of(&[("src/README.md", true)], &stays), found(pair("src/README.md", "src/Readme.md")));
    // The user's own file is no change of the member's: that is a conflict, and told as one.
    assert!(of(&[("src/README.md", true), ("src/other.md", true)], NONE).is_empty());
    assert!(of(&[("src/Readme.md", true)], NONE).is_empty());
}

// The two ways to write an é: one file on a Mac, two files elsewhere.
#[test]
fn two_spellings_of_one_letter_are_one_file_where_the_disk_says_so() {
    let root = test_dir("names-form");
    let (whole, parts) = ("\u{e9}.txt", "e\u{301}.txt");
    fs::write(root.join(parts), b"x").unwrap();
    let one = root.join(whole).exists();
    let found = twins(&root, volume_ignores_case(&root), &[(whole, true), (parts, false)], NONE);
    assert_eq!(found, if one { pair(whole, parts) } else { Vec::new() });
}
