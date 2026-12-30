use super::*;
use crate::util::{dir_link, test_dir};

/// A folder that is not there, on a disk that is.
fn missing(root: &Path) {
    let json = {
        let found = find(root);
        assert_eq!(found, Whereabouts::NotThere);
        found.json()
    };
    let text = json["message"].as_str().unwrap();
    for word in ["移动", "改名", "删除", "磁盘"] {
        assert!(text.contains(word), "every way it can have gone is named: {text}");
    }
}

#[test]
fn a_folder_that_is_not_found_is_told_apart_from_one_that_is() {
    let outer = test_dir("away");
    let folder = outer.join("资料");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(find(&folder), Whereabouts::There);
    assert_eq!(find(&folder).json(), json!({ "state": "there", "message": null }));
    let moved = outer.join("别处");
    std::fs::rename(&folder, &moved).unwrap();
    missing(&folder);
    // Gone together with the folder above it.
    missing(&folder.join("里面"));
    // A link in its place, or above it, or a file: not the folder the user agreed to.
    dir_link(&folder, &moved);
    std::fs::create_dir(moved.join("里面")).unwrap();
    assert_eq!(find(&folder), Whereabouts::Replaced);
    assert_eq!(find(&folder.join("里面")), Whereabouts::Replaced);
    std::fs::write(outer.join("文件"), "x").unwrap();
    assert_eq!(find(&outer.join("文件")), Whereabouts::Replaced);
}

#[cfg(windows)]
#[test]
fn a_drive_that_is_not_connected_is_not_called_a_deleted_folder() {
    let free =
        ('D'..='Z').rev().find(|letter| std::fs::metadata(format!("{letter}:\\")).is_err_and(|e| e.kind() == io::ErrorKind::NotFound));
    let Some(letter) = free else { return };
    let found = find(Path::new(&format!("{letter}:\\资料\\工作")));
    assert_eq!(found, Whereabouts::DiskAway(format!("{letter}:")));
    let text = found.json()["message"].as_str().unwrap().to_string();
    assert!(text.contains(&format!("（{letter}:）现在没连上")) && !text.contains("删除"), "{text}");
    assert_eq!(disk_of(Path::new(r"\\server\share\资料")), Some(PathBuf::from(r"\\server\share\")));
}

#[cfg(unix)]
#[test]
fn a_disk_that_is_not_mounted_is_not_called_a_deleted_folder() {
    for (path, disk) in [
        ("/Volumes/af-no-such-disk/资料", Some("/Volumes/af-no-such-disk")),
        ("/mnt/af-no-such-disk/资料/工作", Some("/mnt/af-no-such-disk")),
        ("/run/media/me/af-no-such-disk/资料", Some("/run/media/me/af-no-such-disk")),
        ("/media/af-no-such-disk/资料", Some("/media/af-no-such-disk")),
        ("/home/me/资料", None),
        ("/Volumes", None),
    ] {
        assert_eq!(disk_of(Path::new(path)).as_deref(), disk.map(Path::new), "{path}");
        if let Some(disk) = disk {
            assert_eq!(find(Path::new(path)), Whereabouts::DiskAway(disk.into()));
        }
    }
}

#[tokio::test]
async fn a_disk_that_does_not_answer_is_not_called_missing() {
    let (answer, wait) = std::sync::mpsc::channel::<()>();
    let look = move || {
        let _ = wait.recv();
        Whereabouts::NotThere
    };
    let found = within(Duration::from_millis(20), look).await;
    drop(answer);
    assert_eq!(found, Whereabouts::NoAnswer);
    let text = found.json()["message"].as_str().unwrap().to_string();
    assert!(text.contains("还不知道") && !text.contains("删除"), "{text}");
}
