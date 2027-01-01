//! LI1-A: the identity of a registered folder, and what comparing two of them says.

use std::fs;
use std::path::Path;

use super::{SameFolder, compare_identity, root_identity};
use crate::util::test_dir;

fn compare(registered: &str, now: &str) -> SameFolder {
    compare_identity(Some(registered), Some(now))
}

/// What a comparison of the folder at `path` with `registered` has to say: `known`, or `Unknown` on a disk
/// that gives no identity. `root_identity_by_platform` holds NTFS and ReFS to giving one.
fn assert_says(registered: Option<&str>, path: &Path, known: SameFolder) {
    let expected = if registered.is_some() { known } else { SameFolder::Unknown };
    let now = root_identity(path);
    assert_eq!(compare_identity(registered, now.as_deref()), expected, "{registered:?} and {now:?}");
}

#[test]
fn the_same_folder_is_the_same_also_after_changes_inside_and_a_rename() {
    let dir = test_dir("li1-same");
    let (before, after) = (dir.join("before"), dir.join("after"));
    fs::create_dir(&before).unwrap();
    let registered = root_identity(&before);
    assert_says(registered.as_deref(), &before, SameFolder::Same);

    fs::write(before.join("inside"), "x").unwrap();
    fs::create_dir(before.join("sub")).unwrap();
    fs::remove_file(before.join("inside")).unwrap();
    assert_says(registered.as_deref(), &before, SameFolder::Same);

    fs::rename(&before, &after).unwrap();
    assert_says(registered.as_deref(), &after, SameFolder::Same);
    // Nothing is at the registered path now.
    assert_eq!(compare_identity(registered.as_deref(), root_identity(&before).as_deref()), SameFolder::Unknown);
}

/// The old folder still exists under another name, so no file system can have given its number again.
#[test]
fn a_new_folder_in_the_place_of_a_renamed_one_is_different() {
    let dir = test_dir("li1-swapped");
    let (place, away) = (dir.join("place"), dir.join("away"));
    fs::create_dir(&place).unwrap();
    let registered = root_identity(&place);
    fs::rename(&place, &away).unwrap();
    fs::create_dir(&place).unwrap();
    assert_says(registered.as_deref(), &place, SameFolder::Different);
}

#[cfg(windows)]
#[test]
fn a_folder_deleted_and_made_again_is_different() {
    let dir = test_dir("li1-again");
    let place = dir.join("place");
    fs::create_dir(&place).unwrap();
    let registered = root_identity(&place);
    fs::remove_dir(&place).unwrap();
    fs::create_dir(&place).unwrap();
    assert_says(registered.as_deref(), &place, SameFolder::Different);
}

/// Whether an identity has the creation time in it.
#[cfg(unix)]
fn has_time(identity: &str) -> bool {
    identity.split(':').count() == 4
}

/// ext4 and others can give the inode number again at once; the creation time tells the two apart.
#[cfg(unix)]
#[test]
fn a_folder_deleted_and_made_again_is_different_where_the_disk_tells_the_time() {
    use std::os::unix::fs::MetadataExt;
    let dir = test_dir("li1-again");
    let (place, probe) = (dir.join("place"), dir.join("probe"));
    fs::create_dir(&place).unwrap();
    let registered = root_identity(&place).unwrap();
    let first = fs::metadata(&place).unwrap();
    // The clock of the disk goes in steps; the new folder has to be made in a later one. As in the test of
    // `contain::volume::folder_identity`.
    while let Ok(made) = first.created() {
        fs::create_dir(&probe).unwrap();
        let now = fs::metadata(&probe).unwrap().created().unwrap();
        fs::remove_dir(&probe).unwrap();
        if now != made {
            break;
        }
    }
    fs::remove_dir(&place).unwrap();
    fs::create_dir(&place).unwrap();
    let now = root_identity(&place).unwrap();
    let number_again = fs::metadata(&place).unwrap().ino() == first.ino();
    let says = compare(&registered, &now);
    println!("li1-again: {registered} then {now}, inode number given again: {number_again}, {says:?}");
    match (has_time(&registered), has_time(&now)) {
        (true, true) => assert_eq!(says, SameFolder::Different),
        (true, false) => assert_eq!(says, SameFolder::Unknown),
        // Without a time in the row only the number is left, and it may have been given again.
        (false, _) => assert_eq!(says, if number_again { SameFolder::Same } else { SameFolder::Different }),
    }
}

#[cfg(unix)]
#[test]
fn a_renamed_folder_keeps_its_number_and_its_time() {
    let dir = test_dir("li1-renamed");
    let (before, after) = (dir.join("before"), dir.join("after"));
    fs::create_dir(&before).unwrap();
    let registered = root_identity(&before).unwrap();
    fs::rename(&before, &after).unwrap();
    let now = root_identity(&after).unwrap();
    println!("li1-renamed: with the creation time: {}", has_time(&registered));
    assert_eq!(now, registered);
    assert_eq!(compare(&registered, &now), SameFolder::Same);
}

#[cfg(windows)]
#[test]
fn only_a_drive_of_this_computer_has_an_identity() {
    for real in [r"\\?\C:\work", r"C:\work", r"\\?\D:\"] {
        assert!(super::on_a_drive(Path::new(real)), "{real}");
    }
    let others = [r"\\?\UNC\server\share\work", r"\\server\share\work", r"\\?\Volume{0}\work", r"\\.\C:\work", r"\work", "work", ""];
    for real in others {
        assert!(!super::on_a_drive(Path::new(real)), "{real}");
    }
}

/// The share Windows makes of each drive for administrators leads to the same folder, and says NTFS with the
/// same number: only the way there makes it unknown. Where that share is off or closed to this user
/// nothing can be looked at, and the test above is what is left.
#[cfg(windows)]
#[test]
fn a_folder_reached_over_the_network_has_no_identity() {
    let dir = test_dir("li1-share");
    let text = dir.to_str().unwrap();
    let (drive, rest) = text.split_once(":\\").unwrap();
    let share = format!(r"\\localhost\{drive}$\{rest}");
    if fs::metadata(&share).is_err() {
        eprintln!("no administrative share here");
        return;
    }
    assert_eq!(root_identity(Path::new(&share)), None);
    assert_says(None, Path::new(&share), SameFolder::Unknown);
}

#[test]
fn posix_identities_without_a_time_are_compared_by_inode_only() {
    assert_eq!(compare("posix:1:42", "posix:1:42"), SameFolder::Same);
    // Mounted again: another device number.
    assert_eq!(compare("posix:1:42", "posix:2:42"), SameFolder::Same);
    assert_eq!(compare("posix:1:42", "posix:1:43"), SameFolder::Different);
    assert_eq!(compare("posix:18446744073709551615:18446744073709551615", "posix:0:18446744073709551615"), SameFolder::Same);
}

#[test]
fn posix_identities_with_a_time_are_compared_by_inode_and_time() {
    assert_eq!(compare("posix:1:42:7", "posix:1:42:7"), SameFolder::Same);
    // Mounted again: another device number.
    assert_eq!(compare("posix:1:42:7", "posix:2:42:7"), SameFolder::Same);
    // Deleted and made again, with the inode number given again.
    assert_eq!(compare("posix:1:42:7", "posix:1:42:8"), SameFolder::Different);
    assert_eq!(compare("posix:1:42:7", "posix:1:43:7"), SameFolder::Different);
    assert_eq!(compare("posix:1:42:7", "posix:1:43:8"), SameFolder::Different);
}

#[test]
fn a_time_on_one_side_only_counts_when_it_was_registered() {
    // Registered before the time was kept: the inode number decides, as it did then.
    assert_eq!(compare("posix:1:42", "posix:1:42:7"), SameFolder::Same);
    assert_eq!(compare("posix:1:42", "posix:2:42:7"), SameFolder::Same);
    assert_eq!(compare("posix:1:42", "posix:1:43:7"), SameFolder::Different);
    // Registered with the time, and the disk does not tell it now.
    assert_eq!(compare("posix:1:42:7", "posix:1:42"), SameFolder::Unknown);
    assert_eq!(compare("posix:1:42:7", "posix:1:43"), SameFolder::Unknown);
}

#[test]
fn windows_identities_are_compared_by_number_and_time() {
    assert_eq!(compare("windows:42-7", "windows:42-7"), SameFolder::Same);
    // The top folders of two disks.
    assert_eq!(compare("windows:42-7", "windows:42-8"), SameFolder::Different);
    // A new folder that was given the creation time of the old one.
    assert_eq!(compare("windows:42-7", "windows:43-7"), SameFolder::Different);
    let largest = format!("windows:{}-7", u128::MAX);
    assert_eq!(compare(&largest, &largest), SameFolder::Same);
}

/// Each is compared with itself too: that two texts are equal does not make them the same folder.
#[test]
fn what_cannot_be_read_is_unknown_on_either_side() {
    let good = ["posix:1:42", "posix:1:42:7", "windows:42-7"];
    let bad = [
        "",
        " ",
        "posix",
        "posix:",
        "posix::",
        "posix:42",
        "posix:1:",
        "posix::42",
        "posix:1:42:",
        "posix:1:42:7:1",
        "posix:1:42:7:",
        "posix:1:42:-7",
        "posix:1:42:+7",
        "posix:1:42:07",
        "posix:1:42:0",
        "posix:1:42:x",
        "posix:1:42:7 ",
        "posix:1:42:340282366920938463463374607431768211456",
        "posix:1::7",
        "posix:1:042:7",
        "posix:1:-42:7",
        "posix:1:0:7",
        "posix::42:7",
        "posix:-1:42:7",
        "posix:01:42:7",
        "posix:1:42 ",
        " posix:1:42",
        "posix:1:+42",
        "posix:1:-42",
        "posix:1:042",
        "posix:x:42",
        "posix:1:0x2a",
        "posix:1:0",
        "posix:1:18446744073709551616",
        "POSIX:1:42",
        "posix:42-7",
        "windows:",
        "windows:42",
        "windows:42-",
        "windows:-7",
        "windows:42:7",
        "windows:42-7-1",
        "windows:42-07",
        "windows:0-7",
        "windows:42-0",
        "windows:340282366920938463463374607431768211456-7",
        "42-7",
        "这个文件夹",
    ];
    for bad in bad {
        assert_eq!(compare(bad, bad), SameFolder::Unknown, "{bad:?}");
        assert_eq!(compare_identity(Some(bad), None), SameFolder::Unknown, "{bad:?}");
        for good in good {
            assert_eq!(compare(bad, good), SameFolder::Unknown, "{bad:?} and {good:?}");
            assert_eq!(compare(good, bad), SameFolder::Unknown, "{good:?} and {bad:?}");
        }
    }
}

#[test]
fn a_missing_identity_or_one_of_another_system_is_unknown() {
    assert_eq!(compare_identity(None, None), SameFolder::Unknown);
    for good in ["posix:1:42", "posix:1:42:7", "windows:42-7"] {
        // Registered on Windows before there was an identity, or not readable now.
        assert_eq!(compare_identity(None, Some(good)), SameFolder::Unknown);
        assert_eq!(compare_identity(Some(good), None), SameFolder::Unknown);
    }
    for posix in ["posix:1:42", "posix:1:42:7"] {
        assert_eq!(compare(posix, "windows:42-7"), SameFolder::Unknown);
        assert_eq!(compare("windows:42-7", posix), SameFolder::Unknown);
    }
}
