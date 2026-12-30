use super::*;
use crate::util::test_dir;

#[test]
fn change_never_truncates_existing_notes_when_legacy_tmp_aliases_it() {
    let data = test_dir("notes-tmpn-no-trunc");
    let local = data.join("local");
    fs::create_dir_all(&local).unwrap();

    change(&data, |notes| {
        notes.checked_at = Some(100);
        notes.problem = Some("before".into());
    })
    .unwrap();

    let file = local.join(FILE);
    let before = fs::read(&file).unwrap();
    let legacy_tmp = local.join(format!("{FILE}.tmp"));
    fs::hard_link(&file, &legacy_tmp).unwrap();

    change(&data, |notes| {
        notes.checked_at = Some(200);
        notes.problem = Some("after".into());
    })
    .unwrap();

    let loaded = read(&data).unwrap();
    assert_eq!(loaded.checked_at, Some(200));
    assert_eq!(loaded.problem.as_deref(), Some("after"));
    assert_eq!(fs::read(&legacy_tmp).unwrap(), before, "legacy hard-linked leftovers.json.tmp must not be truncated in place");
    let mut names: Vec<String> = fs::read_dir(&local).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, vec![FILE.to_string(), format!("{FILE}.tmp")]);
}

#[test]
fn legacy_garbage_tmp_does_not_block_notes() {
    let data = test_dir("notes-tmpn-legacy-garbage");
    let local = data.join("local");
    fs::create_dir_all(&local).unwrap();
    fs::write(local.join(format!("{FILE}.tmp")), b"{not-json-garbage").unwrap();

    change(&data, |notes| {
        notes.checked_at = Some(42);
    })
    .unwrap();

    assert_eq!(read(&data).unwrap().checked_at, Some(42));
}
