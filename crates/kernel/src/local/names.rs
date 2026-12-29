//! Names as the user's disk has them. On Windows, and on most Macs, `Readme.md` and `README.md` are one file; on
//! a Mac so are the two ways to write an `é`. Whoever takes two such names for two files deletes the user's file
//! where it was only to be renamed. Only reads names, never what is in a file.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use super::drift;

/// The names in the folders below `root`, each folder listed once.
pub(crate) struct Names {
    root: PathBuf,
    listed: HashMap<PathBuf, Vec<String>>,
}

impl Names {
    pub fn new(root: &Path) -> Names {
        Names { root: root.to_path_buf(), listed: HashMap::new() }
    }

    /// `rel` as the disk spells it, as far as there is something under that name; the rest as given. No link on
    /// the way may lead elsewhere: the caller has looked.
    pub fn on_disk(&mut self, rel: &str) -> String {
        let (mut dir, mut out) = (self.root.clone(), String::new());
        let mut there = true;
        for part in rel.split('/') {
            let path = dir.join(part);
            there = there && fs::symlink_metadata(&path).is_ok();
            let name = if there { self.spelled(&dir, part) } else { part.to_string() };
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(&name);
            dir = dir.join(name);
        }
        out
    }

    /// The name in the list of `dir` under which `name`, which is there, is found. One that cannot be listed is
    /// taken as it was asked for.
    fn spelled(&mut self, dir: &Path, name: &str) -> String {
        let listed = self.listed.entry(dir.to_path_buf()).or_insert_with(|| {
            let entries = fs::read_dir(dir).into_iter().flatten().flatten();
            entries.filter_map(|entry| entry.file_name().into_string().ok()).collect()
        });
        if listed.iter().any(|known| known == name) {
            return name.to_string();
        }
        let lower = name.to_lowercase();
        let found = listed
            .iter()
            .find(|known| known.to_lowercase() == lower)
            .or_else(|| listed.iter().find(|known| is_same(&dir.join(known), &dir.join(name))));
        found.cloned().unwrap_or_else(|| name.to_string())
    }
}

#[cfg(unix)]
fn is_same(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |path: &Path| fs::symlink_metadata(path).map(|meta| (meta.dev(), meta.ino())).ok();
    id(a).is_some_and(|known| Some(known) == id(b))
}

#[cfg(not(unix))]
fn is_same(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false)
}

/// Whether the two are one path in another case, or with letters like é written the other way.
pub(crate) fn is_spelling(a: &str, b: &str) -> bool {
    let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
    nfc.normalize(&a.to_lowercase()) == nfc.normalize(&b.to_lowercase())
}

/// Those of `changes` (a path, and whether there is to be a file afterwards) that this disk takes for the file of
/// another one, or for one of `stays`: files that are not changed. Each with that other name. To be asked of all
/// changes, before any of them is left out as done already: a renaming in the case alone looks half done, as the
/// new name finds the old file, and with only the other half left the file is gone.
pub(crate) fn twins(root: &Path, ignores_case: bool, changes: &[(&str, bool)], stays: &BTreeSet<String>) -> Vec<(String, String)> {
    let mut names = Names::new(root);
    let fold = |rel: &str| if ignores_case { rel.to_lowercase() } else { rel.to_string() };
    let quiet: HashMap<String, &String> = stays.iter().map(|rel| (fold(rel), rel)).collect();
    let mut out = Vec::new();
    let mut same: BTreeMap<String, Vec<(&str, bool)>> = BTreeMap::new();
    for &(rel, after) in changes {
        // Where a link leads nothing is looked for; the write-back refuses it by itself.
        let there = if drift::behind_a_link(root, rel) { rel.to_string() } else { names.on_disk(rel) };
        let other = [fold(&there), fold(rel)].iter().find_map(|key| quiet.get(key)).filter(|other| other.as_str() != rel);
        out.extend(other.map(|other| (rel.to_string(), (*other).clone())));
        same.entry(fold(&there)).or_default().push((rel, after));
    }
    for mut group in same.into_values().filter(|group| group.len() > 1) {
        // The one that is to be there is the one the member made.
        group.sort_by_key(|(_, after)| !after);
        let (made, _) = group[0];
        out.extend(group[1..].iter().filter(|(rel, _)| *rel != made).map(|(rel, _)| (made.to_string(), (*rel).to_string())));
    }
    out
}

/// Why Windows programs cannot use a file or folder with this name, or take it for another one. In words for the
/// user, after the name.
pub(crate) fn unusable_on_windows(name: &str) -> Option<&'static str> {
    if is_device(name) {
        return Some(
            "这个名字在 Windows 上不能当普通文件名用（aux、con、com1 这类是留给设备的），成员的工作副本里放不了，未纳入；你文件夹里的原件不会改动",
        );
    }
    // Windows takes them off when a program asks for the file: `a.` opens `a`, somebody else's content.
    name.ends_with(['.', ' '])
        .then_some("名字以点或空格结尾，Windows 的程序会把它认成去掉结尾的另一个名字，未纳入；你文件夹里的原件不会改动")
}

/// Why the result of a member who made this file is not taken, on Windows.
pub(crate) fn not_taken(file: &str) -> Option<String> {
    let unusable = cfg!(windows) && file.split('/').any(|part| unusable_on_windows(part).is_some());
    unusable.then(|| {
        format!(
            "成员新建的“{file}”用了 Windows 上不能当普通文件名用的名字（aux、con 这类设备名，或者以点、空格结尾），这次的成果没有收进来，你的文件夹没有改动。请换个名字再做"
        )
    })
}

/// A name that Windows keeps for a device, alone or before a dot, in any case:
/// <https://learn.microsoft.com/windows/win32/fileio/naming-a-file>. The digits are 1 to 9 and the superscript
/// ¹, ² and ³, which it names too. Not in that list are `CONIN$` and `CONOUT$`, which the console has, and `LPT0`:
/// Git for Windows refuses all three (tried with 2.x: `COM0` it takes), and the copy is a Git repository.
pub(crate) fn is_device(name: &str) -> bool {
    let stem = name.split(['.', ':']).next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let digit = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    stem == "LPT0"
        || digit.is_some_and(|digit| matches!(digit, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{b9}" | "\u{b2}" | "\u{b3}"))
}

#[cfg(test)]
#[path = "names_tests.rs"]
mod tests;
