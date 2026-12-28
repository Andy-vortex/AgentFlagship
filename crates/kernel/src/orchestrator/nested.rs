//! Another work tree or repository inside of a member's own. As long as Git finds it sound it names the folder and
//! nothing in it. While its registration is being removed, cannot be read or is gone, the same folder is a plain one to
//! Git, and every file in it a new file of the member. So Git may say that a folder is another repository, but not that
//! it is none. That is looked for on the disk: a folder with a `.git` of its own is somebody else's, whatever is in that
//! `.git`, and so is one that a registration of this repository names. When both are gone, nothing tells it from a
//! folder the member made (docs/kernel-contract/README.md).

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use crate::worktree::{self, Registered};

/// The folders on the way to a file, from the outside in.
fn above(file: &str) -> impl Iterator<Item = &str> {
    file.match_indices('/').map(|(at, _)| &file[..at]).filter(|folder| !folder.is_empty())
}

fn inner(folder: &str) -> String {
    format!(
        "成员的工作目录里还套着另一个工作树 / 仓库：{folder}；它里面的文件不会被收进这次交付。不要移动、改动或删除它（它可能不是你的）；要交付的文件请放在它外面"
    )
}

/// Git still has a registration for the folder, which has no `.git`, and nothing tells whether that is an old one.
fn left_over(folder: &str, why: &str) -> String {
    format!(
        "git 里还有一条登记指着 {folder}，这个文件夹自己却没有 .git：多半是以前的工作树留下的旧登记，它现在只是一个普通文件夹。但没法确认（{why}），所以它里面的文件没有收进这次交付。最简单的办法是换一个文件夹名来放；不要移动、改动或删除它和那条登记"
    )
}

fn unsure(folder: &str, why: impl std::fmt::Display) -> String {
    format!("看不出 {folder} 是不是另一个工作树 / 仓库（{why}），它里面的文件没有收进这次交付")
}

/// One look at a member's tree. What it has seen of a folder it does not look at again.
pub struct Look<'a> {
    root: &'a Path,
    registered: Option<Registered>,
    seen: HashSet<String>,
}

impl<'a> Look<'a> {
    pub fn new(root: &'a Path) -> Look<'a> {
        Look { root, registered: None, seen: HashSet::new() }
    }

    /// `Err` tells which folder below the root on the way to `file` is another work tree or repository, or cannot be
    /// told from one. A member is told this and works on: what it finds there may be the work of another one, so it is
    /// told to leave it alone. The root itself is the member's own.
    pub fn at(&mut self, file: &str) -> Result<(), String> {
        // Git ends the name of a folder with `/` when it will not look into it, for it is another repository. That is
        // a "yes", and the `.git` it was told by may be gone by now. A submodule has a plain name.
        if let Some(folder) = file.strip_suffix('/') {
            return Err(inner(folder));
        }
        for folder in above(file) {
            if self.seen.contains(folder) {
                continue;
            }
            let path = self.root.join(folder);
            // Before the `.git`: Git takes a work tree away in the other order, its files first and its registration last.
            let registered = match &mut self.registered {
                Some(known) => known,
                unread => unread.insert(worktree::registered_below(self.root).map_err(|why| unsure(folder, why))?),
            };
            match path.join(".git").symlink_metadata() {
                Ok(_) => return Err(inner(folder)),
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(e) => return Err(unsure(folder, e)),
            }
            match registered.has(&path) {
                Ok(false) => {}
                Ok(true) => return Err(registered.may_be_old(&path).map_or_else(|| inner(folder), |why| left_over(folder, why))),
                Err(why) => return Err(unsure(folder, why)),
            }
            self.seen.insert(folder.into());
        }
        Ok(())
    }
}

/// [`Look::at`] for all of these files.
pub fn none_in<'a>(root: &Path, files: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
    let mut look = Look::new(root);
    files.into_iter().try_for_each(|file| look.at(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_folder_on_the_way_is_looked_at_and_the_own_one_is_not() {
        let dir = crate::util::test_dir("nested");
        for folder in [".git", "src/file", "src/folder/.git", "src/.github", "src/x.git", "plain/deep"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join("src/file/.git"), "gitdir: nowhere\n").unwrap();
        std::fs::write(dir.join("src/.gitignore"), "x\n").unwrap();
        let own =
            ["a.txt", "src/a.txt", "src/.github/a.yml", "src/x.git/a", "src/.gitignore", "plain/deep/a", "gone/a", "src/.gitignore/a"];
        assert_eq!(none_in(&dir, own), Ok(()));
        // A submodule is named like a file: that it was moved on is the member's own work.
        assert_eq!(none_in(&dir, ["src/folder"]), Ok(()));
        for (file, inner) in [
            ("src/file/a.txt", "src/file"),
            ("src/folder/deep/down/a.txt", "src/folder"),
            ("src/folder/", "src/folder"),
            ("src/file/", "src/file"),
            // Git has just said so, and its `.git` is gone since.
            ("plain/deep/", "plain/deep"),
            ("gone/", "gone"),
        ] {
            let told = none_in(&dir, ["a.txt", "src/a.txt", file]).unwrap_err();
            assert!(told.contains(&format!("还套着另一个工作树 / 仓库：{inner}；")), "{file}: {told}");
            assert!(told.contains("不要移动、改动或删除它（它可能不是你的）"), "{file}: {told}");
        }
    }

    #[test]
    fn what_cannot_be_looked_at_is_not_missing() {
        let dir = crate::util::test_dir("nested-unsure");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        // No system takes such a name: an error that says nothing of what is there.
        let told = none_in(&dir, ["a.txt", "a\0b/x"]).unwrap_err();
        assert!(told.starts_with("看不出 a\0b 是不是另一个工作树 / 仓库（"), "{told:?}");
        // A `.git` that leads nowhere is there.
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::create_dir(dir.join("target")).unwrap();
        crate::util::dir_link(&dir.join("inner/.git"), &dir.join("target"));
        std::fs::remove_dir(dir.join("target")).unwrap();
        assert!(!dir.join("inner/.git").exists() && none_in(&dir, ["inner/x"]).unwrap_err().contains("仓库：inner；"));
        // The registrations are a part of it.
        std::fs::create_dir_all(dir.join(".git/worktrees")).unwrap();
        std::fs::create_dir(dir.join("src")).unwrap();
        assert_eq!(none_in(&dir, ["src/x"]), Ok(()));
        let shut = crate::util::NoEntry::new(&dir.join(".git/worktrees"));
        let told = none_in(&dir, ["src/x"]).unwrap_err();
        assert!(told.starts_with("看不出 src 是不是另一个工作树 / 仓库（"), "{told}");
        assert_eq!(none_in(&dir, ["x"]), Ok(()), "no folder, so no other tree");
        drop(shut);
        assert_eq!(none_in(&dir, ["src/x"]), Ok(()));
    }
}
