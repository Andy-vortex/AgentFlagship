//! Where the user's folder of a project is now, as far as that can be told, for the panel of a project whose
//! folder is not found any more. Only reads. "Deleted" is never said as a fact: a folder that is not there looks
//! the same whether it was deleted, moved or renamed, or is on a disk that has another drive letter today.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::recognize::{self, Stranger};
use super::registry::LocalProject;
use super::{journal, registry};

/// A network drive that is gone can take minutes to say so.
const PATIENCE: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Whereabouts {
    There,
    /// The disk or the network place it is on, by this name, is not connected.
    DiskAway(String),
    NotThere,
    /// Something is at its place, but not the folder the user agreed to: a link, or a file.
    Replaced,
    Unreadable,
    NoAnswer,
    /// A folder is there, and not known to be the one that was registered: why, and the digest of what is there.
    Stranger(Stranger, String),
}

impl Whereabouts {
    /// `LocalProjectFolder`.
    pub fn json(&self) -> Value {
        let (state, message) = match self {
            Whereabouts::There => ("there", None),
            Whereabouts::DiskAway(name) => (
                "diskAway",
                Some(format!(
                    "文件夹所在的磁盘或网络位置（{name}）现在没连上：可能没插好、没挂上，或者换了盘符。文件夹不一定有问题，接好后再重新读取就行。"
                )),
            ),
            Whereabouts::NotThere => (
                "notThere",
                Some("原来的位置找不到这个文件夹了：可能被移动、改名或删除，也可能是它所在的磁盘没挂上，或者换了盘符。".into()),
            ),
            Whereabouts::Replaced => {
                ("replaced", Some("原来的位置现在是一个链接或者文件，不是当初导入的那个文件夹，所以不会读取它，也不会往里写。".into()))
            }
            Whereabouts::Unreadable => ("unreadable", Some("原来的位置读不了，请检查权限。文件夹还在不在，现在看不出来。".into())),
            Whereabouts::NoAnswer => ("noAnswer", Some("等了几秒，文件夹所在的磁盘或网络位置没有回应，还不知道文件夹在不在。".into())),
            Whereabouts::Stranger(why, _) => (
                why.key(),
                Some(format!(
                    "{}，所以不会往里写，也不会在里面撤销。请把登记时的那个文件夹放回来。如果这里的就是你的项目文件夹（比如从备份恢复过、换过磁盘），可以重新认它：以后就写进这个文件夹，停在半路的写回和撤销也会在这里接着收拾；以前写回到原来那个文件夹的，不能在这里撤销。",
                    why.words()
                )),
            ),
        };
        let mut told = json!({ "state": state, "message": message });
        if let Whereabouts::Stranger(_, digest) = self {
            told["shown"] = json!(digest);
        }
        told
    }
}

/// Looks for the folder `root`, and gives up after [`PATIENCE`].
pub(super) async fn look(root: &Path) -> Whereabouts {
    let root = root.to_path_buf();
    within(PATIENCE, move || find(&root)).await
}

/// [`look`], and whether the folder that is there is the one that was registered.
pub(super) async fn look_at(project: &LocalProject) -> Whereabouts {
    let project = project.clone();
    within(PATIENCE, move || match find(&project.root_path) {
        Whereabouts::There => recognize::to_ask(&project).map_or(Whereabouts::There, |(why, digest)| Whereabouts::Stranger(why, digest)),
        other => other,
    })
    .await
}

async fn within(patience: Duration, look: impl FnOnce() -> Whereabouts + Send + 'static) -> Whereabouts {
    match tokio::time::timeout(patience, tokio::task::spawn_blocking(look)).await {
        Ok(Ok(found)) => found,
        Ok(Err(_)) | Err(_) => Whereabouts::NoAnswer,
    }
}

fn find(root: &Path) -> Whereabouts {
    match fs::symlink_metadata(root) {
        Ok(_) if !registry::in_place(root) || !root.is_dir() => Whereabouts::Replaced,
        Ok(_) => match fs::read_dir(root) {
            Ok(_) => Whereabouts::There,
            Err(e) if journal::is_absent(&e) => Whereabouts::NotThere,
            Err(_) => Whereabouts::Unreadable,
        },
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Whereabouts::Unreadable,
        Err(e) => match disk_of(root) {
            Some(disk) if fs::metadata(&disk).is_err_and(|e| e.kind() != io::ErrorKind::PermissionDenied) => {
                Whereabouts::DiskAway(disk.to_string_lossy().trim_end_matches('\\').to_string())
            }
            _ if journal::is_absent(&e) => Whereabouts::NotThere,
            _ => Whereabouts::Unreadable,
        },
    }
}

/// The place that is only there while the disk of `path` is: the drive or the share on Windows, elsewhere the
/// folder where systems put the disks that come and go. `None` when `path` is not on such a disk by its name.
fn disk_of(path: &Path) -> Option<PathBuf> {
    let parts: Vec<Component> = path.components().collect();
    if cfg!(windows) {
        return matches!(parts.first(), Some(Component::Prefix(_))).then(|| parts.iter().take(2).collect());
    }
    let names: Vec<&str> = parts.iter().filter_map(|part| part.as_os_str().to_str()).collect();
    let depth = match names.as_slice() {
        ["/", "Volumes" | "mnt", _, ..] => 3,
        // `/media/<user>/<disk>`, or `/media/<disk>` on systems without the user in it.
        ["/", "media", user, _, ..] if Path::new("/media").join(user).is_dir() => 4,
        ["/", "media", _, ..] => 3,
        ["/", "run", "media", _, _, ..] => 5,
        _ => return None,
    };
    Some(parts.iter().take(depth).collect())
}

#[cfg(test)]
#[path = "away_tests.rs"]
mod tests;
