//! Which registrations are older than a member's work tree. Git keeps the registration of a work tree whose folder is
//! gone, and the kernel removes the folder of a member without asking what was in it. The member that is given the same
//! place afterwards would be told for ever that its plain folder is another work tree.
//!
//! Before a work tree is made there is nothing at its place, so nothing that is registered below that place then is
//! really there. That list is kept beside Git's own data of the new work tree, comes to an end with it, and is of no
//! other one. Later a registration on the list does not count as long as it is still the very same: the same name, the
//! same `gitdir`, and the same folder (`contain::volume::folder_identity`). Times of files say nothing here, for a
//! program can set them. Whatever is missing for that is told as "cannot be told", and the folder is not taken.

use std::path::Component;

use serde_json::{Value, json};

use super::*;

const LIST: &str = "agentoffice-registered-before.json";

/// What was registered below a place while nothing was there.
pub struct Before(Fit<Vec<Value>>);

/// To be asked right before a work tree is made at `dir`.
pub fn before(workspace: &Path, dir: &Path) -> Before {
    Before(list(workspace, dir))
}

fn list(workspace: &Path, dir: &Path) -> Fit<Vec<Value>> {
    if !super::super::answers::absent(dir) {
        return Err("创建前那里已经有东西".into());
    }
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else { return Err("没有位置".into()) };
    let root = fs::canonicalize(parent).map_err(|e| shut(parent, &e))?.join(name);
    let (own, _) = storage(workspace)?.ok_or_else(|| lacks(&workspace.join(".git")))?;
    let registry = common(&own)?.join("worktrees");
    if super::super::answers::absent(&registry) {
        return Ok(vec![]);
    }
    let mut found = Vec::new();
    for entry in within(&registry)?.iter().map(fs::DirEntry::path) {
        // One whose place cannot be told may be below: that is written down, and speaks for nothing later.
        let gitdir = text(&entry.join("gitdir")).ok();
        match gitdir.as_deref().and_then(|written| written_place(&entry, written).ok()).and_then(|tree| to_be(&tree)) {
            // Only of a place where nothing is: a tree that is somewhere else can be led to from here later on.
            Some(tree) if !below(&tree, &root) => {}
            Some(_) => found.push(json!({"name": name_of(&entry), "gitdir": gitdir, "folder": identity(&entry).ok()})),
            None => found.push(json!({"name": name_of(&entry)})),
        }
    }
    Ok(found)
}

fn name_of(entry: &Path) -> String {
    entry.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn identity(entry: &Path) -> Fit<String> {
    contain::volume::folder_identity(entry).map_err(|e| shut(entry, &e))
}

/// The real path of what need not be there.
fn to_be(tree: &Path) -> Option<PathBuf> {
    for known in tree.ancestors() {
        match fs::canonicalize(known) {
            Ok(real) => {
                let rest = tree.strip_prefix(known).ok()?;
                return rest.components().all(|part| matches!(part, Component::Normal(_))).then(|| real.join(rest));
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return None,
        }
    }
    None
}

fn below(tree: &Path, root: &Path) -> bool {
    // Nothing is there that could tell how its name is really written.
    let plain = |path: &Path| if cfg!(windows) { path.to_string_lossy().to_lowercase().into() } else { path.to_path_buf() };
    let (tree, root) = (plain(tree), plain(root));
    tree != root && tree.starts_with(&root)
}

impl Before {
    /// Keeps the list with the work tree that was made at `dir`.
    pub fn keep(self, dir: &Path) {
        let kept = self.0.and_then(|list| {
            let (own, _) = storage(dir)?.ok_or_else(|| lacks(&dir.join(".git")))?;
            let file = own.join(LIST);
            fs::write(&file, Value::Array(list).to_string()).map_err(|e| shut(&file, &e))
        });
        if let Err(why) = kept {
            // Its member is told so if it ever matters.
            crate::logging::warn("worktree", "no list of the older registrations", json!({"tree": dir.display().to_string(), "why": why}));
        }
    }
}

/// What the list says of a registration that names a place in the work tree.
pub(super) enum Age {
    /// From before the work tree: nothing of it is there.
    Older,
    Newer,
    Unknown(String),
}

/// The list of the work tree whose own data are in `own`.
pub(super) struct Known(Fit<Vec<Value>>);

impl Known {
    pub(super) fn of(own: &Path) -> Known {
        let file = own.join(LIST);
        if super::super::answers::absent(&file) {
            return Known(Err("这个工作目录没有创建时的登记名单".into()));
        }
        let read = text(&file).ok().and_then(|text| serde_json::from_str(&text).ok());
        Known(read.ok_or_else(|| format!("读不出这个工作目录创建时的登记名单 {}", shown(&file).display())))
    }

    pub(super) fn age(&self, entry: &Path) -> Age {
        let list = match &self.0 {
            Ok(list) => list,
            Err(why) => return Age::Unknown(why.clone()),
        };
        let Some(then) = list.iter().find(|one| one["name"] == name_of(entry).as_str()) else { return Age::Newer };
        let (Some(gitdir), Some(folder)) = (then["gitdir"].as_str(), then["folder"].as_str()) else {
            return Age::Unknown("这个工作目录创建时，这条登记没能认清".into());
        };
        match (text(&entry.join("gitdir")), identity(entry)) {
            (Ok(now), Ok(same)) if now == gitdir && same == folder => Age::Older,
            (Ok(_), Ok(_)) => Age::Newer,
            (Err(why), _) | (_, Err(why)) => Age::Unknown(why),
        }
    }
}
