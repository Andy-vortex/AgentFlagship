//! What stands in the working tree of the copy and is nowhere else, before git puts the copy back at a commit. A sync,
//! an undo and a planning do that without asking anybody, and the user may have just been told that something is only there.
//!
//! So it goes out of the way first, as it is, to a folder next to the copy (`<data>/local/<id>/set-aside/<when>/`): files
//! the user finds with any program, not a branch of a repository nobody shows them. Moving needs no room on the disk,
//! takes along what git would not record (a repository inside, what an ignore rule names), and changes nothing git has.
//! What cannot be moved, or told, stops all of it: then nothing is cleared and nothing goes on.
//!
//! Not moved: what git has at that place, in the commit it goes back to or the one it was at; what this very sync has put
//! there, as it put it; and what the user's folder has at the same place, byte for byte, which is what a sync that was
//! killed leaves.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use serde_json::json;

use super::out::same_bytes;
use super::*;
use crate::local::strays::{self, Tree};
use crate::local::{journal, unmerged};
use crate::{logging, util};

pub const SET_ASIDE: &str = "set-aside";
/// Names in a sentence.
const NAMED: usize = 5;

/// What the caller knows of the files that are there.
pub(super) enum Known<'a> {
    Nothing,
    /// This area has put some of them there, since the copy was clean.
    Placed,
    /// The copy was clean at this commit, and only git has worked in it since.
    From(&'a str),
}

/// What git calls changed, new or ignored, by its name with `/`; a folder it names as one ends with that.
pub(super) async fn differing(mirror: &Path) -> Result<Vec<String>, MirrorError> {
    let args = ["--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=all", "--ignored=matching", "--no-renames"];
    let listed = git(mirror, &args, SYNC_GIT_LIMIT).await?;
    let names = listed.split('\0').filter(|entry| !entry.is_empty()).map(|entry| entry.get(3..).map(str::to_string));
    names.collect::<Option<_>>().ok_or_else(|| MirrorError::Git("git status: a line without a name".into()))
}

struct Look<'a, S: ?Sized> {
    area: &'a Area,
    source: &'a S,
    placed: bool,
    trees: Vec<Tree>,
}

impl<S: Source + ?Sized> Look<'_, S> {
    /// The file `rel` at `path` can be had again without the copy. What cannot be read cannot.
    fn is_elsewhere(&self, rel: &str, path: &Path) -> bool {
        let Ok(meta) = fs::symlink_metadata(path) else { return false };
        if !meta.is_file() {
            return false;
        }
        if self.placed && self.area.has_placed(path, &meta) {
            return true;
        }
        if self.trees.iter().any(|tree| tree.contains_key(rel))
            && let Ok(Some(id)) = journal::blob_id_file(path)
            && self.trees.iter().any(|tree| tree.get(rel) == Some(&id))
        {
            return true;
        }
        let theirs = under(&self.area.root, rel);
        let alike = self.source.stamp(&theirs).is_ok_and(|stamp| stamp.is_file && !stamp.cloud && stamp.len == meta.len());
        alike && same_bytes(self.source, &theirs, path).unwrap_or(false)
    }
}

fn names(files: &[String]) -> String {
    let first = files.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join("、");
    if files.len() > NAMED { format!("{first} 等 {} 个", files.len()) } else { first }
}

/// The first folder on the way to `rel` that is a link. What `rel` names is then not in the copy at all; the link is.
fn link_on_the_way(mirror: &Path, rel: &str) -> Result<Option<String>, MirrorError> {
    for (at, _) in rel.match_indices('/') {
        if is_link(&under(mirror, &rel[..at]))? {
            return Ok(Some(rel[..at].to_string()));
        }
    }
    Ok(None)
}

/// Moves what is only in the copy out of the way of a `reset --hard` to `commit` and a `clean`. `Err`: nothing may be
/// cleared.
pub(super) async fn clear_the_way<S: Source + ?Sized>(
    area: &Area,
    mirror: &Path,
    commit: &str,
    source: &S,
    known: Known<'_>,
) -> Result<(), MirrorError> {
    if commit != "HEAD" {
        // Only the index: from here on git compares the files with where they go back to.
        git(mirror, &["reset", "--quiet", commit], SYNC_GIT_LIMIT).await?;
    }
    let mut there = Vec::new();
    let mut links = HashSet::new();
    for name in differing(mirror).await? {
        let rel = name.trim_end_matches('/');
        // A name that is no text is not the name on the disk.
        if rel.contains(char::REPLACEMENT_CHARACTER) {
            return Err(stuck(std::slice::from_ref(&name), "名字不是能识别的文字", None));
        }
        if let Some(link) = link_on_the_way(mirror, rel)? {
            // The link alone goes, never what it leads to. Git may name it too, or only files behind it.
            links.insert(link);
            continue;
        }
        match fs::symlink_metadata(under(mirror, rel)) {
            Ok(meta) => there.push((rel.to_string(), meta.is_dir())),
            // Git has it, and puts it back.
            Err(e) if journal::is_absent(&e) => {}
            Err(e) => return Err(stuck(std::slice::from_ref(&name), &e.to_string(), None)),
        }
    }
    there.retain(|(rel, _)| !links.contains(rel));
    there.extend(links.into_iter().map(|link| (link, false)));
    if there.is_empty() {
        return Ok(());
    }
    let mut look = Look { area, source, placed: matches!(known, Known::Placed), trees: Vec::new() };
    for rev in [Some(commit), if let Known::From(before) = known { Some(before) } else { None }].into_iter().flatten() {
        look.trees.push(unmerged::tree(&mirror.join(".git"), rev).await.map_err(unmerged::UnmergedError::into_mirror_error)?);
    }
    let mut only_here = Vec::new();
    for (rel, is_dir) in there {
        let path = under(mirror, &rel);
        if !is_dir {
            if !look.is_elsewhere(&rel, &path) {
                only_here.push((rel, 1));
            }
            continue;
        }
        // As one, or not at all: a repository, or a folder an ignore rule names.
        let inside = strays::all(&path, None, |_| true);
        let own = |one: &strays::Seen| !look.is_elsewhere(&format!("{rel}/{}", one.name), &path.join(&one.name));
        if !inside.unsure.is_empty() || inside.files.iter().any(own) {
            only_here.push((format!("{rel}/"), inside.files.len().max(1)));
        }
    }
    if only_here.is_empty() {
        return Ok(());
    }
    let when = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let to = area.base.join(SET_ASIDE).join(format!("{when}-{}", util::uuid_prefix(4)));
    let (mut moved, mut files) = (Vec::new(), 0);
    for (n, (name, many)) in only_here.iter().enumerate() {
        let rel = name.trim_end_matches('/');
        if let Err(error) = area.move_out(&under(mirror, rel), &under(&to, rel)) {
            let left: Vec<String> = only_here[n..].iter().map(|(name, _)| name.clone()).collect();
            if !moved.is_empty() {
                told(area, &to, &moved, files);
            }
            return Err(stuck(&left, &error.to_string(), (!moved.is_empty()).then_some(&to)));
        }
        moved.push(name.clone());
        files += many;
    }
    told(area, &to, &moved, files);
    Ok(())
}

fn stuck(left: &[String], why: &str, to: Option<&PathBuf>) -> MirrorError {
    let some = to.map(|to| format!("另外一些已经原样挪到 {}。", to.display())).unwrap_or_default();
    MirrorError::OnlyHere(format!(
        "程序里保存的那一份里有别处可能没有的内容（{}），没能先挪出来：{why}。所以没有更新，也没有清掉它。{some}请关掉可能正在用它的程序再试。",
        names(left)
    ))
}

static NEWS: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> = LazyLock::new(Mutex::default);

fn told(area: &Area, to: &Path, moved: &[String], files: usize) {
    let text = format!(
        "程序里保存的那一份里有 {files} 个没有记录过的文件或改动（{}），别处可能没有。更新之前已经原样挪到 {}，没有删。要留的请从那里拿走，不要的可以自己删掉。",
        names(moved),
        to.display()
    );
    logging::warn("LOCAL", "内部副本里没有记录过的内容挪到了旁边", json!({ "to": to.to_string_lossy(), "files": files }));
    NEWS.lock().unwrap_or_else(|p| p.into_inner()).entry(area.base.clone()).or_default().push(text);
}

/// What was moved out of the copy in `base` and nobody was told of in a conversation yet, for the user.
pub fn news(base: &Path) -> Option<String> {
    let all = NEWS.lock().unwrap_or_else(|p| p.into_inner()).remove(base)?;
    Some(all.join("\n"))
}

/// Everything that was moved out and is still there, the latest first, for the user. Looks at the disk.
pub fn list(base: &Path) -> serde_json::Value {
    let at = base.join(SET_ASIDE);
    if !files::stands(base).unwrap_or(false) || !files::stands(&at).unwrap_or(false) {
        return json!([]);
    }
    let mut all: Vec<PathBuf> = fs::read_dir(&at).map(|all| all.flatten().map(|one| one.path()).collect()).unwrap_or_default();
    all.sort();
    let told = all.iter().rev().filter_map(|dir| {
        let inside = strays::all(dir, None, |_| true);
        let first: Vec<&str> = inside.files.iter().take(NAMED).map(|one| one.name.as_str()).collect();
        let is_empty = inside.files.is_empty() && inside.unsure.is_empty();
        (!is_empty).then(|| json!({ "path": dir.to_string_lossy(), "files": inside.files.len(), "names": first }))
    });
    json!(told.collect::<Vec<_>>())
}

#[cfg(test)]
#[path = "aside_tests.rs"]
mod tests;
