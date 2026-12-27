//! Files on the disk against the files of a tree git has: which of them that tree does not have, by name and by
//! content. The disk itself is asked and not `git status`, which passes over what an index says to pass over and
//! over every repository inside another one. Links are not followed. Only reads; blocking.

use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use super::watch::Watch;
use super::{files, journal};
use crate::util;

/// The files of a tree by their paths, with git's ids of their contents. A repository inside is not one of them.
pub(super) type Tree = BTreeMap<String, String>;

/// A path relative to the folder that was looked through, and what tells this state of it from another one.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Seen {
    pub name: String,
    pub stamp: String,
}

#[derive(Debug, Default)]
pub(super) struct Strays {
    /// All files that were there.
    pub count: u64,
    /// Not in the tree, or with another content.
    pub files: Vec<Seen>,
    /// Folders with a `.git` of their own.
    pub repositories: Vec<Seen>,
    /// What could not be read, and why.
    pub unsure: Vec<Seen>,
    /// The folder is a link: what it leads to was not looked at, is not in the copy, and stays when the copy goes.
    pub is_link: bool,
}

fn stamp(meta: &Metadata) -> String {
    let changed = meta.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map_or(0, |at| at.as_nanos());
    format!("{}:{changed}", meta.len())
}

/// Looks through `root` but for its own `.git`. Stopped, it says nothing of use.
pub(super) fn look(root: &Path, tree: &Tree, watch: &Watch) -> Strays {
    let mut found = Strays::default();
    match files::is_link(root) {
        Ok(false) => {}
        Ok(true) => {
            found.is_link = true;
            return found;
        }
        Err(error) => {
            found.unsure.push(Seen { name: ".".into(), stamp: error.to_string() });
            return found;
        }
    }
    let mut open = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = open.pop() {
        let entries = match fs::read_dir(&dir).and_then(Iterator::collect::<io::Result<Vec<_>>>) {
            Ok(entries) => entries,
            Err(error) => {
                let name = if prefix.is_empty() { "." } else { prefix.trim_end_matches('/') };
                found.unsure.push(Seen { name: name.into(), stamp: error.to_string() });
                continue;
            }
        };
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (rel, path) = (format!("{prefix}{name}"), entry.path());
            if name.eq_ignore_ascii_case(".git") {
                if !prefix.is_empty() {
                    let inside = all(&path, None, |_| true);
                    found.repositories.push(Seen { name: prefix.trim_end_matches('/').into(), stamp: digest(&inside.files) });
                    found.unsure.extend(inside.unsure.into_iter().map(|one| Seen { name: join(&rel, &one.name), ..one }));
                }
                continue;
            }
            // A name that is not text cannot be compared with what git says.
            let odd = name.contains(char::REPLACEMENT_CHARACTER);
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => open.push((path, format!("{rel}/"))),
                Ok(meta) => {
                    found.count += 1;
                    if !watch.saw() {
                        return found;
                    }
                    match content(&path, &meta) {
                        Ok(now) if !odd && tree.get(&rel) == Some(&now) => {}
                        Ok(now) => found.files.push(Seen { name: rel, stamp: now }),
                        Err(error) => found.unsure.push(Seen { name: rel, stamp: error.to_string() }),
                    }
                }
                Err(error) => found.unsure.push(Seen { name: rel, stamp: error.to_string() }),
            }
        }
    }
    for list in [&mut found.files, &mut found.repositories, &mut found.unsure] {
        list.sort_by(|a, b| a.name.cmp(&b.name));
    }
    found
}

/// Git's id of what is at `path`: the bytes of a file, the target of a link.
fn content(path: &Path, meta: &Metadata) -> io::Result<String> {
    if meta.file_type().is_symlink() {
        return Ok(journal::blob_id_bytes(fs::read_link(path)?.to_string_lossy().as_bytes()));
    }
    journal::blob_id_file(path)?.ok_or_else(|| io::ErrorKind::NotFound.into())
}

fn join(above: &str, name: &str) -> String {
    match (above, name) {
        ("", _) => name.into(),
        (_, "") => above.into(),
        _ => format!("{above}/{name}"),
    }
}

/// Every file at or below a path, by its path from there.
#[derive(Debug, Default)]
pub(super) struct All {
    pub files: Vec<Seen>,
    /// What could not be looked at, and why: then `files` is not all of it.
    pub unsure: Vec<Seen>,
    pub bytes: u64,
}

/// What is at or below `path`, links not followed; nothing there is nothing. Files are told apart by their size and time.
/// Those `counts` says yes to are new to the watch.
pub(super) fn all(path: &Path, watch: Option<&Watch>, counts: impl Fn(&str) -> bool) -> All {
    walk(path, watch, counts, false)
}

/// The same by what is in the files.
pub(super) fn contents(path: &Path, watch: &Watch) -> All {
    walk(path, Some(watch), |_| true, true)
}

fn walk(path: &Path, watch: Option<&Watch>, counts: impl Fn(&str) -> bool, contents: bool) -> All {
    let (mut found, mut open) = (All::default(), vec![(path.to_path_buf(), String::new())]);
    while let Some((path, rel)) = open.pop() {
        let look = || -> io::Result<Option<Metadata>> {
            let meta = match fs::symlink_metadata(&path) {
                Err(error) if rel.is_empty() && journal::is_absent(&error) => return Ok(None),
                meta => meta?,
            };
            Ok(Some(meta))
        };
        let inside = look().and_then(|meta| match meta {
            Some(meta) if meta.is_dir() && !files::is_link(&path)? => {
                fs::read_dir(&path)?.collect::<io::Result<Vec<_>>>().map(|entries| (None, entries))
            }
            meta => Ok((meta, Vec::new())),
        });
        let (meta, entries) = match inside {
            Ok(inside) => inside,
            Err(error) => {
                found.unsure.push(Seen { name: rel, stamp: error.to_string() });
                continue;
            }
        };
        if let Some(meta) = meta {
            if watch.is_some_and(|watch| if counts(&rel) { !watch.saw() } else { watch.is_cancelled() }) {
                return found;
            }
            found.bytes += if meta.is_file() { meta.len() } else { 0 };
            match if contents { content(&path, &meta) } else { Ok(stamp(&meta)) } {
                Ok(stamp) => found.files.push(Seen { name: rel, stamp }),
                Err(error) => found.unsure.push(Seen { name: rel, stamp: error.to_string() }),
            }
            continue;
        }
        open.extend(entries.into_iter().map(|entry| (entry.path(), join(&rel, &entry.file_name().to_string_lossy()))));
    }
    for list in [&mut found.files, &mut found.unsure] {
        list.sort_by(|a, b| a.name.cmp(&b.name));
    }
    found
}

/// How many files are below `path`, as far as that can be told while they are being deleted.
pub(super) fn count(path: &Path) -> u64 {
    let (mut files, mut open) = (0, vec![path.to_path_buf()]);
    while let Some(dir) = open.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => open.push(entry.path()),
                _ => files += 1,
            }
        }
    }
    files
}

/// One text for all of `seen`.
pub(super) fn digest(seen: &[Seen]) -> String {
    let mut hash = Sha256::new();
    for one in seen {
        for part in [&one.name, &one.stamp] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
    }
    util::hex(&hash.finalize())
}
