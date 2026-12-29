use std::io;

use super::*;
use crate::local::journal::own;

/// The numbers are written out: what is told must not come from the table that is tried here.
const fn on(windows: i32, linux: i32, macos: i32) -> i32 {
    if cfg!(windows) {
        windows
    } else if cfg!(target_os = "macos") {
        macos
    } else {
        linux
    }
}

/// Said of `code`, also when it is of the program's own files or within another error: the kind in Chinese and the name
/// with the number first; what the system says, which can be English, only behind that in brackets.
fn is_told(code: i32, words: &str, names: [&str; 2]) {
    let name = if cfg!(windows) { names[0] } else { names[1] };
    let expected = format!("{words}，错误码 {name}({code})");
    let raw = || io::Error::from_raw_os_error(code);
    for told in [raw(), own(raw()), io::Error::new(io::ErrorKind::Unsupported, raw()), own(io::Error::other(raw()))] {
        let said = error(&told);
        let rest = said.strip_prefix(&expected).unwrap_or_else(|| panic!("{expected}\n{said}"));
        let text = rest.strip_prefix("（系统原文：").and_then(|rest| rest.strip_suffix('）')).unwrap_or_else(|| panic!("{said}"));
        assert!(!text.is_empty() && !text.contains("os error") && !text.ends_with(['。', '.', ' ']), "{said}");
    }
    assert_eq!(with_number(Some(code)), format!("（错误码 {name}({code})）"));
    assert_eq!(aside(Some(code)), format!("（系统报的是：{expected}）"));
    assert_eq!(sentence(Some(code)), format!("系统报的是：{expected}。"));
}

macro_rules! kinds {
    ($($test:ident: $words:literal, [$(($windows:literal, $linux:literal, $macos:literal, $on_windows:literal, $on_unix:literal)),+];)*) => {
        $(#[test]
        fn $test() {
            $(is_told(on($windows, $linux, $macos), $words, [$on_windows, $on_unix]);)+
        })*
    };
}

kinds! {
    one_that_is_in_use: "被占用", [
        (32, 16, 16, "ERROR_SHARING_VIOLATION", "EBUSY"),
        (33, 26, 26, "ERROR_LOCK_VIOLATION", "ETXTBSY")
    ];
    one_without_the_right: "没有权限", [
        (5, 13, 13, "ERROR_ACCESS_DENIED", "EACCES"),
        (1314, 1, 1, "ERROR_PRIVILEGE_NOT_HELD", "EPERM")
    ];
    a_disk_that_is_read_only: "磁盘是只读的", [(19, 30, 30, "ERROR_WRITE_PROTECT", "EROFS")];
    a_disk_that_is_gone: "磁盘不在了或者连不上", [
        (21, 19, 19, "ERROR_NOT_READY", "ENODEV"),
        (55, 6, 6, "ERROR_DEV_NOT_EXIST", "ENXIO"),
        (64, 116, 70, "ERROR_NETNAME_DELETED", "ESTALE")
    ];
    a_disk_that_is_full: "空间不够", [
        (112, 28, 28, "ERROR_DISK_FULL", "ENOSPC"),
        (1295, 122, 69, "ERROR_DISK_QUOTA_EXCEEDED", "EDQUOT")
    ];
    a_disk_that_fails: "读写出错", [(1117, 5, 5, "ERROR_IO_DEVICE", "EIO")];
    any_other_one: "其他错误", [(206, 36, 63, "ERROR_FILENAME_EXCED_RANGE", "ENAMETOOLONG")];
}

#[test]
fn a_number_without_a_name_is_told_all_the_same() {
    assert!(error(&io::Error::from_raw_os_error(54321)).starts_with("其他错误，错误码 54321（系统原文："));
    assert_eq!([with_number(None), aside(None), sentence(None)], [""; 3]);
}

// What the program finds by itself has no number, and is named in English in the code: the user never sees that.
#[test]
fn an_error_of_the_programs_own_finding_is_told_in_chinese() {
    use io::ErrorKind::*;
    for kind in [NotFound, AlreadyExists, InvalidData, UnexpectedEof, InvalidInput, Unsupported, PermissionDenied, WriteZero, Other] {
        for told in [io::Error::new(kind, "source grew while copying"), own(io::Error::new(kind, "source grew while copying"))] {
            let said = error(&told);
            assert!(said.ends_with("（系统没有给出错误码）") && !said.contains(|c: char| c.is_ascii_alphabetic()), "{kind:?}: {said}");
        }
    }
    assert!(error(&io::Error::new(InvalidData, "source grew while copying")).contains("正有程序在改它"));
}
