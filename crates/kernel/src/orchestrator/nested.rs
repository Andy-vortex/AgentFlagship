//! Another work tree or repository inside of a member's own. As long as Git finds it sound it names the folder and
//! nothing in it. While its registration is being removed, cannot be read or is gone, the same folder is a plain one to
//! Git, and every file in it a new file of the member. So whose files these are is not asked of Git: a folder with a
//! `.git` of its own is somebody else's, whatever is in that `.git`.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

/// The folders on the way to a file, from the outside in. Git ends the name of a folder it does not look into with
/// `/`, so that one is among them. A submodule has a plain name in Git's lists and is no folder on the way.
fn above(file: &str) -> impl Iterator<Item = &str> {
    file.match_indices('/').map(|(at, _)| &file[..at]).filter(|folder| !folder.is_empty())
}

/// `Err` tells which folder below `root` on the way to one of these files has a `.git`, a file or a folder. One that
/// cannot be looked for is not "there is none". A member is told this and works on: what it finds there may be the work
/// of another one, so it is told to leave it alone. The `.git` of `root` itself is the member's own.
pub fn none_in<'a>(root: &Path, files: impl IntoIterator<Item = &'a str>) -> Result<(), String> {
    let mut seen = HashSet::new();
    for folder in files.into_iter().flat_map(above) {
        if !seen.insert(folder) {
            continue;
        }
        match root.join(folder).join(".git").symlink_metadata() {
            Ok(_) => {
                return Err(format!(
                    "成员的工作目录里还套着另一个工作树 / 仓库：{folder}；它里面的文件不会被收进这次交付。不要移动、改动或删除它（它可能不是你的）；要交付的文件请放在它外面"
                ));
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(e) => return Err(format!("看不出 {folder} 是不是另一个工作树 / 仓库（{e}），它里面的文件没有收进这次交付")),
        }
    }
    Ok(())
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
        ] {
            let told = none_in(&dir, ["a.txt", "src/a.txt", file]).unwrap_err();
            assert!(told.contains(&format!("还套着另一个工作树 / 仓库：{inner}；")), "{file}: {told}");
            assert!(told.contains("不要移动、改动或删除它（它可能不是你的）"), "{file}: {told}");
        }
    }
}
