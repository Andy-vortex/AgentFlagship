/// The tests of a matrix that is run in parts, side by side: as one test the big ones took up to ten minutes on
/// Windows CI. `$cases` are all cases of the matrix and `$of_part` those of each part. It does not compile unless
/// every part has its one test, in order, and the parts add up to the whole; `CasesOfPart` holds the rest.
macro_rules! matrix_in_parts {
    ($run:expr, $cases:expr, $of_part:expr; $($part:literal $test:ident),+ $(,)?) => {
        const _: () = {
            let tests = [$($part),+];
            assert!(tests.len() == $of_part.len(), "every part needs its one test");
            let (mut part, mut sum) = (0, 0);
            while part < tests.len() {
                assert!(tests[part] == part, "the parts need their tests in order, one each");
                sum += $of_part[part];
                part += 1;
            }
            assert!(sum == $cases, "the parts do not add up to the matrix");
        };
        $(#[test]
        fn $test() {
            $run($part);
        })+
    };
}

mod accept_and_r2;
mod accept_matrix;
mod by_rename;
mod last_look;
mod look_accept_tests;
#[cfg(windows)]
mod one_handle;
mod r3_io_matrix;
mod r3_tamper_and_fixes;
mod r4_regressions;
mod r5_cleanup;
mod r6_left;
mod r7_folder_away;
mod recovery;
mod safety_and_busy;
mod state_machine;
mod touch_only;
mod traits;
mod undo_and_matrix;

use super::*;
use crate::local::journal::{OpKind, blob_id_bytes};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::util::dir_link as make_dir_link;
#[cfg(windows)]
use crate::util::dir_link as make_junction;

fn fast_tuning(ignore_case: Option<bool>) -> Tuning {
    Tuning { busy_delay: Duration::from_millis(1), busy_retries: 3, ignore_case }
}

fn writer(hooks: TestHooks) -> Writer {
    Writer::with_test_tuning(fast_tuning(None), hooks)
}

fn plain_writer() -> Writer {
    writer(TestHooks::default())
}

/// The cases that one part of a matrix comes by, its own and those of the other parts.
#[derive(Default)]
struct CasesOfPart {
    all: BTreeSet<String>,
    own: usize,
}

impl CasesOfPart {
    /// Whether this part is to run the case. To be asked once for every case of the whole matrix.
    fn is_own(&mut self, case: &str, own: bool) -> bool {
        assert!(self.all.insert(case.to_string()), "case {case} is there twice");
        self.own += usize::from(own);
        own
    }

    fn assert_count(&self, cases: usize, of_part: usize) {
        assert_eq!((self.all.len(), self.own), (cases, of_part), "cases of the matrix and of this part");
    }
}

/// Which way files are placed in a matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vol {
    Links,
    /// As on exFAT and FAT32: every placement is a rename that replaces nothing.
    NoLinks,
}

impl Vol {
    fn hooks(self) -> TestHooks {
        TestHooks { no_hard_links: self == Vol::NoLinks, ..Default::default() }
    }
}

fn write_src(dir: &Path, name: &str, bytes: &[u8]) -> (PathBuf, String) {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&p, bytes).unwrap();
    (p, blob_id_bytes(bytes))
}

fn write_file(root: &Path, rel: &str, bytes: &[u8]) -> String {
    let p = root.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&p, bytes).unwrap();
    blob_id_bytes(bytes)
}

fn mk_add(path: &str, src: PathBuf, hash: String) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Add,
        old_hash: None,
        new_hash: Some(hash),
        old_mode: None,
        new_mode: Some(MODE_FILE),
        new_source: Some(src),
        keep_replaced: false,
        traits: Default::default(),
    }
}

fn mk_modify(path: &str, old_hash: String, src: PathBuf, new_hash: String) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Modify,
        old_hash: Some(old_hash),
        new_hash: Some(new_hash),
        old_mode: Some(MODE_FILE),
        new_mode: Some(MODE_FILE),
        new_source: Some(src),
        keep_replaced: false,
        traits: Default::default(),
    }
}

fn mk_delete(path: &str, old_hash: String) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Delete,
        old_hash: Some(old_hash),
        new_hash: None,
        old_mode: Some(MODE_FILE),
        new_mode: None,
        new_source: None,
        keep_replaced: false,
        traits: Default::default(),
    }
}

fn mk_chmod(path: &str, hash: String, old_mode: u32, new_mode: u32) -> Change {
    Change {
        path: path.to_string(),
        kind: OpKind::Chmod,
        old_hash: Some(hash.clone()),
        new_hash: Some(hash),
        old_mode: Some(old_mode),
        new_mode: Some(new_mode),
        new_source: None,
        keep_replaced: false,
        traits: Default::default(),
    }
}

fn mk_req(id: &str, root: &Path, changes: Vec<Change>) -> Request {
    Request {
        id: id.to_string(),
        root: root.to_path_buf(),
        changes,
        new_dirs: BTreeSet::new(),
        allow_sensitive: BTreeSet::new(),
        replaced_dir: None,
        prune_dirs: Vec::new(),
    }
}

/// Recursive snapshot of `root` including directory markers (keyed with trailing `/` and empty bytes)
/// and regular file bytes.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = fs::read_dir(cur).unwrap().map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                out.insert(format!("{rel}@link"), Vec::new());
            } else if meta.is_dir() {
                out.insert(format!("{rel}/"), Vec::new());
                walk(base, &path, out);
            } else if meta.is_file() {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Assert no entry anywhere under `root` starts with `.agentoffice-`.
fn assert_no_tmp(root: &Path) {
    fn walk(cur: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(cur).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.to_ascii_lowercase().starts_with(TMP_PREFIX) {
                found.push(entry.path().to_string_lossy().into_owned());
            }
            if entry.file_type().unwrap().is_dir() {
                walk(&entry.path(), found);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found);
    assert!(found.is_empty(), "leftover temporary files: {found:?}");
}

fn busy_error() -> io::Error {
    #[cfg(windows)]
    {
        io::Error::from_raw_os_error(32)
    }
    #[cfg(unix)]
    {
        io::Error::from_raw_os_error(nix::errno::Errno::EBUSY as i32)
    }
}
