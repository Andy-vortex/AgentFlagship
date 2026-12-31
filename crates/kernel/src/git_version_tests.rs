use super::*;
use crate::util::test_dir;

/// Printed as if by the git with this minor number of the same major version.
fn at(minor: u32, rest: &str) -> String {
    format!("git version {}.{minor}{rest}", MIN_GIT.0)
}

#[test]
fn a_version_is_read_whatever_follows_its_two_numbers() {
    let read = |text: &str| text.trim().strip_prefix("git version ").and_then(parse_version).map(|(version, _)| version);
    for (printed, version) in [
        ("git version 2.36.0.windows.1\n", "2.36.0.windows.1"),
        ("git version 2.36.0 (Apple Git-137)\n", "2.36.0"),
        ("git version 2.36.0-rc1\n", "2.36.0-rc1"),
        ("git version 2.36-rc1", "2.36-rc1"),
        ("git version 2.36.0.67.gabc1234\r\n", "2.36.0.67.gabc1234"),
        ("git version 2.36", "2.36"),
    ] {
        assert_eq!(read(printed).as_deref(), Some(version), "{printed:?}");
    }
    for unread in ["", "git version ", "git version 2", "git version x.36", "git version 2.x", "2.36.0", "xcode-select: note: no tools"] {
        assert_eq!(read(unread), None, "{unread:?}");
    }
}

#[test]
fn the_least_version_is_enough_and_one_below_is_not() {
    assert_eq!(MIN_GIT, (2, 36), "`worktree list -z` needs it");
    let (major, minor) = MIN_GIT;
    for rest in ["", ".0", ".0.windows.1", ".0 (Apple Git-137)", "-rc1", ".0-rc1"] {
        assert!(matches!(judge_output(&at(minor, rest)), Installed::Ready(_)), "{rest}");
        assert!(matches!(judge_output(&at(minor + 1, rest)), Installed::Ready(_)), "{rest}");
        assert!(matches!(judge_output(&at(minor - 1, rest)), Installed::TooOld(_)), "{rest}");
    }
    // Numbers, not text, and the major one first.
    assert!(matches!(judge_output(&at(9, ".5")), Installed::TooOld(_)));
    assert!(matches!(judge_output(&at(100, ".0")), Installed::Ready(_)));
    assert!(matches!(judge_output(&format!("git version {}.0.0", major + 1)), Installed::Ready(_)));
    assert!(matches!(judge_output(&format!("git version {}.99.0", major - 1)), Installed::TooOld(_)));
}

#[test]
fn a_refusal_says_what_there_is_what_is_needed_and_where_to_get_it() {
    assert_eq!(judge_output("git version 2.47.1").enough(), Ok(()));
    assert_eq!(
        judge_output("git version 2.35.1.windows.2").enough().unwrap_err(),
        "这台电脑上的 Git 是 2.35.1.windows.2，版本太旧，至少要 2.36。请到 https://git-scm.com/downloads 升级后再试"
    );
    assert_eq!(
        Installed::Missing.enough().unwrap_err(),
        "这台电脑上没有找到 Git，需要 2.36 或更新的版本。请到 https://git-scm.com/downloads 安装后再试"
    );
    // Not knowing is not enough either, and does not pass for an old or a missing one.
    let unread = judge_output("\n  xcode-select: note  \nmore");
    assert_eq!(
        (unread.version(), unread.clone()),
        (None, Installed::Unknown(NoAnswer { ended: Ended::Exited, words: "xcode-select: note".into() }))
    );
    assert_eq!(
        unread.enough().unwrap_err(),
        "没有问到这台电脑上 Git 的版本（它回答的是：xcode-select: note），至少要 2.36。请稍后再试；一直这样的话，到 https://git-scm.com/downloads 重新安装"
    );
}

#[tokio::test]
async fn the_git_of_this_computer_is_asked() {
    let dir = test_dir("git-version");
    let found = installed(&dir).await;
    assert!(matches!(&found, Installed::Ready(v) if v.starts_with(|c: char| c.is_ascii_digit())), "{found:?}");
    assert_eq!(need(&dir).await, Ok(()));
    // A folder git cannot be started in is no old git and no missing one.
    let nowhere = installed(&dir.join("gone")).await;
    assert!(matches!(nowhere, Installed::Unknown(_)), "{nowhere:?}");
    assert_eq!(need(&dir.join("gone")).await, Ok(()), "what was known is still known");
}
