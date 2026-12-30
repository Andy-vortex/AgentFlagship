//! An error of the system in words for the user: of which kind it is, and its number and name, by which its reason can
//! be looked for on any system. What the system itself says of it is in its own language, so it comes last, in brackets.

use std::io;

use super::journal::inside_own;

/// What can be the matter, as far as it makes a difference to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    InUse,
    Denied,
    ReadOnly,
    Gone,
    Full,
    Failing,
    Other,
}

impl Kind {
    fn words(self) -> &'static str {
        match self {
            Kind::InUse => "被占用",
            Kind::Denied => "没有权限",
            Kind::ReadOnly => "磁盘是只读的",
            Kind::Gone => "磁盘不在了或者连不上",
            Kind::Full => "空间不够",
            Kind::Failing => "读写出错",
            Kind::Other => "其他错误",
        }
    }
}

/// The errors that are of a certain kind, or that can be met here at all.
#[cfg(windows)]
const KNOWN: &[(i32, &str, Kind)] = &[
    (32, "ERROR_SHARING_VIOLATION", Kind::InUse),
    (33, "ERROR_LOCK_VIOLATION", Kind::InUse),
    (170, "ERROR_BUSY", Kind::InUse),
    (303, "ERROR_DELETE_PENDING", Kind::InUse),
    (1224, "ERROR_USER_MAPPED_FILE", Kind::InUse),
    (5, "ERROR_ACCESS_DENIED", Kind::Denied),
    (65, "ERROR_NETWORK_ACCESS_DENIED", Kind::Denied),
    (1314, "ERROR_PRIVILEGE_NOT_HELD", Kind::Denied),
    (19, "ERROR_WRITE_PROTECT", Kind::ReadOnly),
    (6009, "ERROR_FILE_READ_ONLY", Kind::ReadOnly),
    (15, "ERROR_INVALID_DRIVE", Kind::Gone),
    (20, "ERROR_BAD_UNIT", Kind::Gone),
    (21, "ERROR_NOT_READY", Kind::Gone),
    (53, "ERROR_BAD_NETPATH", Kind::Gone),
    (55, "ERROR_DEV_NOT_EXIST", Kind::Gone),
    (59, "ERROR_UNEXP_NET_ERR", Kind::Gone),
    (64, "ERROR_NETNAME_DELETED", Kind::Gone),
    (67, "ERROR_BAD_NET_NAME", Kind::Gone),
    (433, "ERROR_NO_SUCH_DEVICE", Kind::Gone),
    (1167, "ERROR_DEVICE_NOT_CONNECTED", Kind::Gone),
    (1231, "ERROR_NETWORK_UNREACHABLE", Kind::Gone),
    (1617, "ERROR_DEVICE_REMOVED", Kind::Gone),
    (39, "ERROR_HANDLE_DISK_FULL", Kind::Full),
    (112, "ERROR_DISK_FULL", Kind::Full),
    (1295, "ERROR_DISK_QUOTA_EXCEEDED", Kind::Full),
    (23, "ERROR_CRC", Kind::Failing),
    (27, "ERROR_SECTOR_NOT_FOUND", Kind::Failing),
    (29, "ERROR_WRITE_FAULT", Kind::Failing),
    (30, "ERROR_READ_FAULT", Kind::Failing),
    (483, "ERROR_DEVICE_HARDWARE_ERROR", Kind::Failing),
    (1117, "ERROR_IO_DEVICE", Kind::Failing),
    (1392, "ERROR_FILE_CORRUPT", Kind::Failing),
    (1393, "ERROR_DISK_CORRUPT", Kind::Failing),
    (1, "ERROR_INVALID_FUNCTION", Kind::Other),
    (2, "ERROR_FILE_NOT_FOUND", Kind::Other),
    (3, "ERROR_PATH_NOT_FOUND", Kind::Other),
    (4, "ERROR_TOO_MANY_OPEN_FILES", Kind::Other),
    (6, "ERROR_INVALID_HANDLE", Kind::Other),
    (8, "ERROR_NOT_ENOUGH_MEMORY", Kind::Other),
    (50, "ERROR_NOT_SUPPORTED", Kind::Other),
    (80, "ERROR_FILE_EXISTS", Kind::Other),
    (87, "ERROR_INVALID_PARAMETER", Kind::Other),
    (121, "ERROR_SEM_TIMEOUT", Kind::Other),
    (123, "ERROR_INVALID_NAME", Kind::Other),
    (145, "ERROR_DIR_NOT_EMPTY", Kind::Other),
    (183, "ERROR_ALREADY_EXISTS", Kind::Other),
    (206, "ERROR_FILENAME_EXCED_RANGE", Kind::Other),
    (225, "ERROR_VIRUS_INFECTED", Kind::Other),
    (267, "ERROR_DIRECTORY", Kind::Other),
    (1450, "ERROR_NO_SYSTEM_RESOURCES", Kind::Other),
    (1920, "ERROR_CANT_ACCESS_FILE", Kind::Other),
];

#[cfg(windows)]
fn known(code: i32) -> (Kind, Option<String>) {
    let of = KNOWN.iter().find(|(number, ..)| *number == code);
    of.map_or((Kind::Other, None), |(_, name, kind)| (*kind, Some((*name).to_string())))
}

#[cfg(unix)]
fn known(code: i32) -> (Kind, Option<String>) {
    use nix::errno::Errno;
    let errno = Errno::from_raw(code);
    let kind = match errno {
        Errno::EBUSY | Errno::ETXTBSY | Errno::EAGAIN => Kind::InUse,
        Errno::EACCES | Errno::EPERM => Kind::Denied,
        Errno::EROFS => Kind::ReadOnly,
        Errno::ENODEV
        | Errno::ENXIO
        | Errno::ESTALE
        | Errno::ENOTCONN
        | Errno::ETIMEDOUT
        | Errno::EHOSTDOWN
        | Errno::EHOSTUNREACH
        | Errno::ENETDOWN
        | Errno::ENETUNREACH => Kind::Gone,
        Errno::ENOSPC | Errno::EDQUOT => Kind::Full,
        Errno::EIO => Kind::Failing,
        _ => Kind::Other,
    };
    (kind, (errno != Errno::UnknownErrno).then(|| format!("{errno:?}")))
}

/// The number of the system in `error`, also of one that is within another one.
pub(super) fn number_of(error: &io::Error) -> Option<i32> {
    let inside = || inside_own(error).or_else(|| error.get_ref()?.downcast_ref::<io::Error>());
    error.raw_os_error().or_else(|| number_of(inside()?))
}

/// The number with its name, such as `EACCES(13)`.
fn number(code: i32) -> String {
    match known(code).1 {
        Some(name) => format!("{name}({code})"),
        None => code.to_string(),
    }
}

/// Of which kind the error with this number is, and the number.
fn kind(code: i32) -> String {
    format!("{}，错误码 {}", known(code).0.words(), number(code))
}

/// The error within a sentence, with what the system says of it.
pub(super) fn error(error: &io::Error) -> String {
    let Some(code) = number_of(error) else { return format!("{}（系统没有给出错误码）", without_number(error)) };
    let text = io::Error::from_raw_os_error(code).to_string();
    let text = text.rsplit_once(" (os error").map_or(text.as_str(), |(text, _)| text).trim_end_matches(['。', '.', ' ']);
    format!("{}（系统原文：{text}）", kind(code))
}

/// Found by the program itself: what it calls that is for the log.
fn without_number(error: &io::Error) -> &'static str {
    match inside_own(error).unwrap_or(error).kind() {
        io::ErrorKind::NotFound => "要用的文件或文件夹不在了",
        io::ErrorKind::AlreadyExists => "同名的文件已经有了",
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => "文件的内容前后对不上，多半是正有程序在改它",
        io::ErrorKind::InvalidInput => "那里不是普通文件",
        io::ErrorKind::Unsupported => "这个磁盘不支持要做的操作",
        io::ErrorKind::PermissionDenied => Kind::Denied.words(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::WriteZero => Kind::Full.words(),
        _ => "程序自己的核对没有通过",
    }
}

/// Behind something that is said already: the number alone.
pub(super) fn with_number(code: Option<i32>) -> String {
    code.map(|code| format!("（错误码 {}）", number(code))).unwrap_or_default()
}

/// Behind a guess at what is the matter: what the system said.
pub(super) fn aside(code: Option<i32>) -> String {
    code.map(|code| format!("（系统报的是：{}）", kind(code))).unwrap_or_default()
}

/// The same as a sentence of its own.
pub(super) fn sentence(code: Option<i32>) -> String {
    code.map(|code| format!("系统报的是：{}。", kind(code))).unwrap_or_default()
}

/// A filename or path as it is safe to put in a sentence for the user: normal characters stay as they are so the user
/// can find the file, while control characters (newlines, tabs, etc.) and invisible or bidi formatting characters that
/// could break or spoof the sentence are written out (`\n`, `\r`, `\t`, `\u{202e}`, ...).
pub(super) fn name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control()
                || matches!(
                    c,
                    '\u{061c}'
                        | '\u{200b}'..='\u{200f}'
                        | '\u{2028}'..='\u{202e}'
                        | '\u{2060}'..='\u{206f}'
                        | '\u{feff}'
                        | '\u{e0000}'..='\u{e0fff}'
                ) =>
            {
                out.push_str(&c.escape_unicode().to_string());
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "said_tests.rs"]
mod tests;
