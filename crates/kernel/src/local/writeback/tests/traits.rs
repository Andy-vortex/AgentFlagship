//! The name of a file as the user's disk spells it. A write-back keeps it, and an undo gives it back.

use super::*;
use crate::local::journal::{self};
use crate::util::test_dir;
use std::fs;
use std::path::Path;

fn applied(data: &Path, req: &Request) {
    let out = plain_writer().apply(data, req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)), "{out:?}");
}

fn undone(data: &Path, record: &str, id: &str) {
    applied(data, &undo_request(&data.join(record), id).unwrap());
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

// The user has `A.TXT` and the member calls it `a.txt`: written over, deleted, and each taken back, the file has the
// name the user gave it.
#[test]
fn the_users_file_keeps_its_name_whatever_the_member_calls_it() {
    if !volume_ignores_case(&test_dir("wt-name-probe")) {
        return;
    }
    let (root, data, src) = (test_dir("wt-name-root"), test_dir("wt-name-data"), test_dir("wt-name-src"));
    let (ha, hb) = (write_file(&root, "Src/A.TXT", b"old a"), write_file(&root, "Src/B.TXT", b"old b"));
    let before = snapshot(&root);
    let (new, hash) = write_src(&src, "new", b"new a");
    applied(&data, &mk_req("wb_t", &root, vec![mk_modify("src/a.txt", ha, new, hash), mk_delete("src/b.txt", hb)]));
    assert_eq!(names_in(&root.join("Src")), ["A.TXT"]);
    assert_eq!(fs::read(root.join("Src/A.TXT")).unwrap(), b"new a");
    let spelled: Vec<Option<String>> = journal::read(&data.join("wb_t")).unwrap().ops.into_iter().map(|op| op.traits.spelled).collect();
    assert_eq!(spelled, [Some("Src/A.TXT".to_string()), Some("Src/B.TXT".to_string())]);
    undone(&data, "wb_t", "un_t");
    assert_eq!(snapshot(&root), before);
}

// A record can be damaged or tampered with: the other name is held to the same rules as the path.
#[test]
fn a_name_in_the_record_that_leads_elsewhere_is_refused() {
    let (root, data) = (test_dir("wt-bad-root"), test_dir("wt-bad-data"));
    let hash = write_file(&root, "d.txt", b"old");
    applied(&data, &mk_req("wb_t", &root, vec![mk_delete("d.txt", hash)]));
    let record = data.join("wb_t");
    let good = journal::read(&record).unwrap();
    for bad in ["../d.txt", "other.txt", "sub/d.txt", "d.txt/"] {
        let mut journal = good.clone();
        journal.ops[0].traits.spelled = Some(bad.into());
        journal::write(&record, &journal).unwrap();
        assert!(undo_request(&record, "un_t").is_err(), "{bad}");
    }
}
