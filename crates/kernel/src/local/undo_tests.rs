//! What an undo looks at before it does anything.

use std::fs;

use super::super::journal::{OpStatus, blob_id_bytes};
use super::super::writeback::{Change, MODE_FILE};
use super::*;
use crate::util::test_dir;

// One of the names of a renaming in the case alone finds the file of the other: the file with the old name looks back in
// its place already, and what is left to do is to delete the new name, with the only copy there is. A record from a disk
// that tells the two apart can be undone on one that does not.
#[test]
fn an_undo_of_two_names_that_are_one_file_here_deletes_neither() {
    let (base, root, sources) = (test_dir("lp1r-twins-base"), test_dir("lp1r-twins-user"), test_dir("lp1r-twins-new"));
    let project = registry::LocalProject {
        id: "p".into(),
        root_path: root.to_path_buf(),
        root_identity: None,
        mirror_path: base.join("mirror"),
        consent_at: 1,
        consent_text_hash: String::new(),
        ignore_user: Vec::new(),
        limits: Value::Null,
        last_sync_sha: None,
        last_sync_at: None,
        status: registry::Status::Ready,
        status_detail: String::new(),
        created_at: 1,
        updated_at: 1,
    };
    let place = Place { project, base: base.to_path_buf() };
    fs::write(root.join("before.md"), "one").unwrap();
    fs::write(sources.join("one"), "one").unwrap();
    let hash = || Some(blob_id_bytes(b"one"));
    let change = |path: &str, kind: OpKind, new: bool| Change {
        path: path.into(),
        kind,
        old_hash: hash().filter(|_| !new),
        new_hash: hash().filter(|_| new),
        old_mode: (!new).then_some(MODE_FILE),
        new_mode: new.then_some(MODE_FILE),
        new_source: new.then(|| sources.join("one")),
        keep_replaced: false,
        traits: Default::default(),
    };
    let request = Request {
        id: "wb-1".into(),
        root: root.to_path_buf(),
        changes: vec![change("after.md", OpKind::Add, true), change("before.md", OpKind::Delete, false)],
        new_dirs: BTreeSet::new(),
        allow_sensitive: BTreeSet::new(),
        replaced_dir: None,
        prune_dirs: Vec::new(),
    };
    fs::create_dir_all(place.journal()).unwrap();
    assert!(matches!(writer(&root).apply(&place.journal(), &request), Ok(Outcome::Applied(_))));
    let dir = place.dir_of("wb-1");
    let mut record = super::super::journal::read(&dir).unwrap();
    assert!(record.ops.iter().all(|op| op.status == OpStatus::Done));
    (record.ops[0].path, record.ops[1].path) = ("README.md".into(), "Readme.md".into());
    super::super::journal::write(&dir, &record).unwrap();
    fs::rename(root.join("after.md"), root.join("README.md")).unwrap();

    let names = || fs::read_dir(&*root).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
    let came = put_back(&place, "wb-1", "un-1", &[]);
    if volume_ignores_case(&root) {
        let Took::Not(said) = came else { panic!("the undo was begun: {:?}", names()) };
        assert!(said.contains("“Readme.md”和“README.md”在这个磁盘上是同一个文件") && said.contains(AS_IT_IS), "{said}");
        assert_eq!(names(), ["README.md"]);
        assert!(!place.dir_of("un-1").exists());
    } else {
        // Two files here, and it is a renaming like any other.
        assert!(matches!(came, Took::Back(found, 2, _) if found.kept.is_empty()));
        assert_eq!(names(), ["Readme.md"]);
    }
    assert_eq!(fs::read(root.join(&names()[0])).unwrap(), b"one");
}
