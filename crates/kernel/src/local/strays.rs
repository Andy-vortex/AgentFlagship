//! Files on the disk against the files of a tree git has: which of them that tree does not have, by name and by
//! content. The disk itself is asked and not `git status`, which passes over what an index says to pass over and
//! over every repository inside another one. Links are not followed. Only reads; blocking.

use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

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
}

fn stamp(meta: &Metadata) -> String {
    let changed = meta.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map_or(0, |at| at.as_nanos());
    format!("{}:{changed}", meta.len())
}

/// Looks through `root` but for its own `.git`.
pub(super) fn look(root: &Path, tree: &Tree) -> Strays {
    let mut found = Strays::default();
    // A link in its place leads to files that are not in it.
    if !matches!(files::is_link(root), Ok(false)) {
        found.unsure.push(Seen { name: ".".into(), stamp: "a link".into() });
        return found;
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
                    let state = all(&path).map_or_else(|error| error.to_string(), |files| digest(&files));
                    found.repositories.push(Seen { name: prefix.trim_end_matches('/').into(), stamp: state });
                }
                continue;
            }
            // A name that is not text cannot be compared with what git says.
            let odd = name.contains(char::REPLACEMENT_CHARACTER);
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => open.push((path, format!("{rel}/"))),
                Ok(meta) => {
                    found.count += 1;
                    match tree.get(&rel).filter(|_| !odd) {
                        None => found.files.push(Seen { name: rel, stamp: stamp(&meta) }),
                        Some(id) => match content(&path, &meta) {
                            Ok(now) if now == *id => {}
                            Ok(now) => found.files.push(Seen { name: rel, stamp: now }),
                            Err(error) => found.unsure.push(Seen { name: rel, stamp: error.to_string() }),
                        },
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

/// Every file at or below `path`, by its path from there. Nothing there is nothing.
pub(super) fn all(path: &Path) -> io::Result<Vec<Seen>> {
    let (mut found, mut open) = (Vec::new(), vec![(path.to_path_buf(), String::new())]);
    while let Some((path, rel)) = open.pop() {
        let meta = match fs::symlink_metadata(&path) {
            Err(error) if rel.is_empty() && journal::is_absent(&error) => break,
            meta => meta?,
        };
        if !meta.is_dir() || files::is_link(&path)? {
            found.push(Seen { name: rel, stamp: stamp(&meta) });
            continue;
        }
        for entry in fs::read_dir(&path)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            open.push((entry.path(), if rel.is_empty() { name } else { format!("{rel}/{name}") }));
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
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
