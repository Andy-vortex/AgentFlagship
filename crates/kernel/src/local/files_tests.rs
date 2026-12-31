use super::*;
use crate::util::test_dir;
use serde_json::json;

const ID: &str = "0123456789ab";

#[test]
fn write_report_never_truncates_existing_report_when_legacy_tmp_aliases_it() {
    let data = test_dir("files-tmpn-no-trunc");
    let root = test_dir("files-tmpn-no-trunc-root");
    let dir = data.join("local").join(ID);
    fs::create_dir_all(&dir).unwrap();

    write_report(&data, ID, &root, &json!({ "v": 1 })).unwrap();
    let report_path = dir.join(REPORT);
    let before = fs::read(&report_path).unwrap();
    let legacy_tmp = dir.join(format!("{REPORT}.tmp"));
    fs::hard_link(&report_path, &legacy_tmp).unwrap();

    write_report(&data, ID, &root, &json!({ "v": 2 })).unwrap();

    assert_eq!(read_report(&data, ID), Some(json!({ "v": 2 })));
    assert_eq!(fs::read(&legacy_tmp).unwrap(), before, "legacy hard-linked report.json.tmp must not be truncated in place");
    let mut names: Vec<String> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, vec![REPORT.to_string(), format!("{REPORT}.tmp")]);
}

#[test]
fn legacy_garbage_tmp_does_not_block_report() {
    let data = test_dir("files-tmpn-legacy-garbage");
    let root = test_dir("files-tmpn-legacy-garbage-root");
    let dir = data.join("local").join(ID);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{REPORT}.tmp")), b"{garbage").unwrap();

    write_report(&data, ID, &root, &json!({ "ok": true })).unwrap();
    assert_eq!(read_report(&data, ID), Some(json!({ "ok": true })));
}

#[test]
fn is_report_tmp_name_recognizes_legacy_and_unique_only() {
    assert!(is_report_tmp_name("report.json.tmp"));
    assert!(is_report_tmp_name("report.json.4242-0-0123456789ab.tmp"));
    assert!(!is_report_tmp_name("report.json.unknown.tmp"));
    assert!(!is_report_tmp_name("report.json"));
}
