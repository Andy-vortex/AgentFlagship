//! Who may write into a user's folder, read from the sources, and the words of a write-back.

use std::path::{Path, PathBuf};

use super::super::held::FREE;
use super::*;

/// Every source file of the kernel but the tests: its path with `/`, and its code.
fn sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut out, mut stack) = (Vec::new(), vec![root.clone()]);
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                stack.push(path);
            } else if rel.ends_with(".rs") && !rel.ends_with("tests.rs") && !rel.contains("/tests/") {
                out.push((rel, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out
}

fn calling(what: &str) -> Vec<String> {
    let mut found: Vec<String> = sources().into_iter().filter(|(_, text)| text.contains(what)).map(|(rel, _)| rel).collect();
    found.sort();
    found
}

// Only the user writes into their folder: the end of a run whose plan they approved, and their click.
// A new caller has to be argued for here.
#[test]
fn only_an_approved_run_and_the_users_click_write_back() {
    assert_eq!(calling("publish::land("), ["orchestrator/batch_review.rs", "orchestrator/recovery_ops.rs"]);
    assert_eq!(calling("undo::undo("), ["orchestrator/recovery_ops.rs"]);
    assert_eq!(calling("lost::leave("), ["orchestrator/recovery_ops.rs"]);
    assert_eq!(calling("undo_write_back("), ["orchestrator/recovery_ops.rs", "run_routes.rs"]);
    assert_eq!(calling("recovery_ops::confirm("), ["run_routes.rs"]);
    let marks: Vec<String> = calling("\"userApproved\"");
    assert_eq!(marks, ["orchestrator/approve.rs", "orchestrator/batch_review.rs", "orchestrator/dispatch.rs"]);
    // The writer itself is used by these two and nobody else.
    let writers: Vec<String> = calling("writer(").into_iter().filter(|rel| rel.starts_with("local/")).collect();
    assert_eq!(writers, ["local/publish.rs", "local/undo.rs"]);
}

#[test]
fn a_write_back_is_summed_up_in_words() {
    let file = |before: bool, after: bool| Recorded {
        rel: "a".into(),
        before: before.then(|| (MODE_FILE, String::new())),
        after: after.then(|| (MODE_FILE, String::new())),
    };
    let mut all = vec![file(true, true); 5];
    all.extend(vec![file(false, true); 2]);
    assert_eq!(summary(&all), "已写回你的文件夹：改了 5 个文件、新建 2 个。");
    assert_eq!(summary(&[file(true, false)]), "已写回你的文件夹：删除 1 个文件。");
    assert!(summary(&[]).contains("没有需要写的"));
}

// The contract knows no `conflicts: null`; a client would take it for a broken answer.
#[test]
fn what_is_shown_has_no_field_that_the_record_has_not() {
    let record = serde_json::json!({"state": "writing", "at": 1, "message": ""});
    assert_eq!(super::shown(&record), record);
    let conflict = serde_json::json!({"state": "conflict", "conflicts": [{"path": "a", "text": "b", "hash": "c"}]});
    assert_eq!(super::shown(&conflict)["conflicts"], serde_json::json!([{"path": "a", "text": "b"}]));
}

// What the record names is all there is to tell the user of later.
#[test]
fn no_name_is_left_off_the_record() {
    let all: Vec<String> = (0..520).map(|n| format!("{n}.txt")).collect();
    let theirs =
        Theirs { kept: all.clone(), rescued: all.iter().map(|rel| (rel.clone(), PathBuf::from(rel))).collect(), ..Theirs::default() };
    let mut record = waiting("restored", String::new());
    theirs.list(&mut record);
    assert_eq!((&record["kept"], &record["rescued"]), (&json!(all), &json!(all)));
    assert_eq!(Theirs::of(&record), theirs);
    assert_eq!(unfinished_stuck("wb-1", &Held { files: all.clone(), ..Held::default() })["notRestored"], json!(all));
}

// Each of them alone is something to tell, in words of its own.
#[test]
fn what_a_power_cut_left_behind_is_told() {
    let one = || vec!["a.txt".to_string()];
    let each = [
        (Theirs { lost: one(), ..Theirs::default() }, "没能恢复"),
        (Theirs { from_backup: one(), ..Theirs::default() }, "备份恢复"),
        (Theirs { left: one(), ..Theirs::default() }, "没有删"),
    ];
    for (theirs, words) in each {
        assert!(!theirs.is_empty() && theirs.taken_back().contains("除了"), "{theirs:?}");
        let said = theirs.words("写回");
        assert!(said.contains(words) && said.contains("a.txt"), "{said}");
        let mut record = waiting("restored", String::new());
        theirs.list(&mut record);
        assert_eq!(Theirs::of(&record), theirs);
        let mut all = Theirs::default();
        all.add(theirs.clone());
        all.add(theirs.clone());
        assert_eq!(all, theirs, "named once");
        assert_eq!(shown(&record), json!({"state": "restored", "at": record["at"], "message": ""}));
    }
}

// A backup has the content of a file, and not all there was of it: nobody may say that it is as it was.
#[test]
fn what_is_not_back_with_the_content_is_said() {
    let theirs = Theirs { back: vec!["a.txt".into(), "b.txt".into()], ..Theirs::default() };
    let but = Theirs { kept: vec!["c.txt".into()], ..theirs.clone() };
    let all = [
        (theirs.taken_back_by_name(), "已经写进去的，内容都恢复成写回之前的了：a.txt、b.txt（"),
        (but.taken_back_by_name(), "除了下面点名的文件，已经写进去的，内容都恢复成写回之前的了：a.txt、b.txt（"),
        (put_back_words(&theirs.back, "上次写回"), "上次写回动过这些文件，又都退回到写回之前的状态了：a.txt、b.txt（"),
        (super::super::over::unsure_undo(false, &theirs), "没有撤销：已经换回去的，内容都恢复成撤销之前的了：a.txt、b.txt（"),
    ];
    for (said, begins) in all {
        assert!(said.starts_with(begins) && !said.contains("原样"), "{said}");
        for what in ["修改时间", "访问规则", "附加数据流", "扩展属性", "压缩标记", "不一定还在"] {
            assert!(said.contains(what), "{what}: {said}");
        }
    }
}

// Of one that stopped in the middle: every file by what it is now, and the rest only if there is any.
#[test]
fn every_file_of_an_unfinished_one_is_told_as_what_it_is() {
    let seen = |path: &str, now: Now| {
        let end = json!({"now": now, "untouched": false, "aside": null, "copy": null});
        Seen { path: path.into(), was: true, end: serde_json::from_value(end).unwrap() }
    };
    let mut held = Held {
        files: vec!["a".into()],
        seen: vec![seen("a", Now::Old), seen("b", Now::New), seen("c", Now::Other), seen("d", Now::Absent)],
        ..Held::default()
    };
    for (undo, rest) in [(false, false), (false, true), (true, false), (true, true)] {
        (held.undo, held.rest) = (undo, rest);
        let (what, act) = if undo { ("写回之前的内容", "撤销") } else { ("成员写的版本", "写回") };
        let others = format!(
            "这些文件现在是{what}：b。这些文件你在{act}过程中改过，保留了你的内容：c。这些文件现在不在原来的位置：d。{}",
            if rest { format!("这次{act}要动的其他文件，内容都和{act}之前一样。") } else { String::new() }
        );
        let words = held.words();
        assert!(words.starts_with(&format!("这些文件旁边的临时文件还没收拾掉：a。{FREE}{others}")), "{words}");
        assert!(held.half_words().starts_with(&others), "{}", held.half_words());
        assert_eq!(words.contains("其他文件"), rest, "{words}");
    }
    (held.undo, held.code) = (false, Some(5));
    let record = unfinished_stuck("wb-1", &held);
    assert_eq!(Held::of(&record), held);
    let keys = shown(&record).as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
    assert_eq!(keys, ["at", "id", "message", "notRestored", "state"].map(str::to_string).into(), "only what is for the user");
}

// The one that could not be ended is not there at all: that is said of it, as what it is now.
#[test]
fn a_file_that_could_not_be_ended_and_is_missing_is_told_as_that() {
    let end = json!({"now": Now::Absent, "untouched": false, "aside": null, "copy": null});
    let seen = vec![Seen { path: "a".into(), was: true, end: serde_json::from_value(end).unwrap() }];
    for (undo, what) in [(false, "这些文件还没恢复：a，"), (true, "这些文件撤销还没做完：a，")] {
        let held = Held { files: vec!["a".into()], seen: seen.clone(), undo, ..Held::default() };
        for words in [held.words(), held.half_words()] {
            assert!(words.contains(&format!("{what}它们现在不在原来的位置。")), "undo {undo}: {words}");
        }
    }
}

// One of those that could not be ended has what the user wrote meanwhile: "the others are as before" may not be all
// that is said then.
#[test]
fn a_file_the_user_changed_is_named_beside_the_others_that_are_as_before() {
    let end = json!({"now": Now::Other, "untouched": false, "aside": null, "copy": null});
    let seen = vec![Seen { path: "a".into(), was: true, end: serde_json::from_value(end).unwrap() }];
    let held = Held { files: vec!["a".into()], seen, rest: true, ..Held::default() };
    let words = held.half_words();
    assert!(words.starts_with("这些文件你在写回过程中改过，保留了你的内容：a。这次写回要动的其他文件，"), "{words}");
}

// What an earlier try left on the record counts until the next one says something else, and no longer.
#[test]
fn nothing_of_a_try_that_stopped_is_left_once_it_is_written() {
    let mut record = unfinished_stuck("wb-1", &Held { rest: true, ..Held::default() });
    assert_eq!((&record[REST], &record[ENDED]), (&json!(true), &Value::Null));
    assert!(shown(&record)[REST].is_null() && shown(&record)["unconfirmed"].is_null());
    record[ENDED] = json!("in");
    assert_eq!(shown(&record)["unconfirmed"], true);
    let again = onto(record.clone(), unfinished_stuck("wb-1", &Held::default()));
    assert!(shown(&again)["unconfirmed"].is_null() && again[REST] == false, "{again}");
    let done = written(record, false);
    assert!(done[REST].is_null() && done[ENDED].is_null() && shown(&done)["unconfirmed"].is_null(), "{done}");
}

// The new name finds the old file, so the half that comes looks done already: with the other half alone the only
// copy would be deleted.
#[test]
fn a_renaming_in_the_case_alone_is_refused_whole() {
    let root = util::test_dir("publish-case");
    fs::create_dir_all(root.join("src")).unwrap();
    let blob = |text: &str| Some((MODE_FILE, journal::blob_id_bytes(text.as_bytes())));
    let of = |rel: &str, before: Option<&str>, after: Option<&str>| Recorded {
        rel: rel.into(),
        before: before.and_then(blob),
        after: after.and_then(blob),
    };
    fs::write(root.join("src/Readme.md"), "one").unwrap();
    for text in ["one", "two"] {
        for (new, old) in [("src/README.md", "src/Readme.md"), ("SRC/Readme.md", "src/Readme.md")] {
            let changes = vec![of(new, None, Some(text)), of(old, Some("one"), None)];
            let left = still_to_write(&root, changes, BTreeSet::from([new.to_string()]));
            if !volume_ignores_case(&root) {
                // Two files here, both still to be done.
                assert_eq!(left.map(|all| all.len()).unwrap(), 2);
                continue;
            }
            let found = left.err().unwrap();
            assert_eq!(found, [Refusal { path: new.into(), reason: RefusalReason::CaseCollision(old.into()) }]);
            let said = refusals(&found);
            assert!(text_of(&said).contains(&format!("{new}：和“{old}”只差大小写")), "{said}");
        }
    }
    // The control: what is there already is left out, and the rest stays.
    let rest = vec![of("src/Readme.md", None, Some("one")), of("src/b.md", None, Some("b"))];
    let left = still_to_write(&root, rest, BTreeSet::new()).unwrap();
    assert_eq!(left.iter().map(|c| c.rel.as_str()).collect::<Vec<_>>(), ["src/b.md"]);
}

fn text_of(record: &Value) -> &str {
    text(record, "message")
}

#[test]
fn a_name_in_two_spellings_is_told_as_that_and_not_as_a_case() {
    let said = refusal_text("\u{e9}.txt", &RefusalReason::CaseCollision("e\u{301}.txt".into()));
    assert!(said.contains("两种写法") && !said.contains("大小写"), "{said}");
}

// `a.` finds `a` on Windows: it is refused before anybody looks what is in it.
#[cfg(windows)]
#[test]
fn a_name_windows_cannot_use_is_refused_before_it_is_looked_at() {
    let root = util::test_dir("publish-unsafe");
    fs::write(root.join("a"), "one").unwrap();
    for name in ["a.", "aux.txt", "sub/com1.log"] {
        let change = Recorded { rel: name.into(), before: None, after: Some((MODE_FILE, journal::blob_id_bytes(b"one"))) };
        let found = still_to_write(&root, vec![change], BTreeSet::new()).err().unwrap();
        assert_eq!(found, [Refusal { path: name.into(), reason: RefusalReason::UnsafePath }]);
    }
}

// It may be a file that the import left out, and then the user made nothing.
#[test]
fn a_file_that_is_there_already_is_not_blamed_on_the_user() {
    let said = conflict_text(&ConflictReason::AlreadyExists);
    assert!(!said.contains("你也新建") && said.contains("已经有同名的文件") && said.contains("导入时没有纳入"), "{said}");
}

fn place_of(root_path: PathBuf) -> Place {
    let project = registry::LocalProject {
        id: "p".into(),
        root_path,
        root_identity: None,
        mirror_path: "mirror".into(),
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
    Place { project, base: "data".into() }
}

// Which of the two ways to say it belongs to which end: with files that are in the way, what helps; with anything else,
// what the disk said. A start of the program and the end of the run ask the same.
#[test]
fn what_is_in_the_way_and_what_broke_are_not_mixed_up() {
    let place = place_of("root".into());
    let end = json!({"now": Now::New, "untouched": false, "aside": null, "copy": null});
    let seen = vec![Seen { path: "a".into(), was: true, end: serde_json::from_value(end).unwrap() }];
    for undo in [false, true] {
        let left = Held {
            files: vec!["a".into()],
            seen: seen.clone(),
            error: Some("磁盘报错：full。".into()),
            code: Some(5),
            undo,
            ..Held::default()
        };
        for (fate, helps) in [(Fate::Stuck(left.clone()), true), (Fate::Broken(left.clone()), false)] {
            let said = if undo {
                crate::local::undo::after(&place, "wb-1", &json!({"id": "un-1"}), Some(&fate), true).1
            } else {
                text_of(&settle::after(json!({"id": "wb-1", "state": "writing"}), Some(&fate), true)).to_string()
            };
            assert_eq!((said.contains(FREE), said.contains("磁盘报错：full。")), (helps, !helps), "undo {undo}: {said}");
        }
    }
}

// The copy has the file as one that cannot be run, since it was made a program after the copy was; the member only wrote
// in it. It is a program afterwards, also where the user's own version is written over, and it counts as done.
#[test]
fn a_program_stays_one_when_the_member_only_wrote_in_it() {
    let root = util::test_dir("lp1-program");
    std::fs::write(root.join("run.sh"), "new").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let now = mode_now(&root.join("run.sh"));
    let blob = |bytes: &[u8]| journal::blob_id_bytes(bytes);
    let written = Recorded { rel: "run.sh".into(), before: Some((MODE_FILE, blob(b"old"))), after: Some((MODE_FILE, blob(b"new"))) };
    let made = Recorded { after: Some((MODE_EXEC, blob(b"new"))), ..written.clone() };
    assert!(already_there(&root, &written));
    let place = place_of(root.to_path_buf());
    for (change, becomes) in [(&written, now), (&made, MODE_EXEC)] {
        let plan = Plan {
            changes: vec![change.clone()],
            all_changes: Vec::new(),
            contents: BTreeMap::new(),
            folders_before: BTreeSet::new(),
            folders_after: BTreeSet::new(),
            mine: [("run.sh".to_string(), Some(blob(b"the user's")))].into(),
            keep_mine: Vec::new(),
        };
        let request = request("wb-1", &place, &plan);
        assert_eq!((request.changes[0].old_mode, request.changes[0].new_mode), (Some(now), Some(becomes)));
    }
}

/// Whatever has no file of the user's to it, such as the folder of the journal that cannot be made.
#[test]
fn an_error_without_a_file_is_of_the_disk_with_the_programs_data() {
    let full = io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 });
    let said = disk_error(Path::new("nowhere"), &["a.txt".into()], None, full);
    assert!(said.starts_with("程序数据所在的磁盘报错：") && !said.contains("a.txt"), "{said}");
}

// L6b #1: cancelling an unfinished_half (without diskError) or unfinished_away must not blame another program.
#[test]
fn cancelling_half_or_away_unfinished_does_not_blame_in_use() {
    let half_rec = unfinished_half("wb-1", &Held { files: vec!["a.txt".into()], ..Held::default() });
    let cancelled_half = settle::cancelled(half_rec);
    let msg_half = text_of(&cancelled_half);
    assert!(msg_half.contains("a.txt") && msg_half.contains("可能写了一半"), "half cancelled: {msg_half}");
    assert!(!msg_half.contains("被别的程序占用") && !msg_half.contains("请关掉正在用这些文件的程序"), "half cancelled: {msg_half}");

    let away_rec = unfinished_away("wb-2", &["b.txt".into()], false);
    let cancelled_away = settle::cancelled(away_rec);
    let msg_away = text_of(&cancelled_away);
    assert!(msg_away.contains(AWAY) && msg_away.contains("b.txt") && msg_away.contains("下次派工"), "away cancelled: {msg_away}");
    assert!(!msg_away.contains("被别的程序占用") && !msg_away.contains("请关掉正在用这些文件的程序"), "away cancelled: {msg_away}");
}

// L6b #2: non-writable directory is told as permission/cannot-write (not in-use), and delete-pending uses softer wording.
#[test]
fn non_writable_dir_and_delete_pending_are_not_blamed_as_open_in_other_program() {
    let root = util::test_dir("l6b-dir-denied");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("sub/a.txt"), "hello").unwrap();
    {
        let _lock = util::NoRight::to_add(&root.join("sub"));
        let rec = held_up(&root, vec!["sub/a.txt".into()], None);
        let msg = text_of(&rec);
        assert_eq!(rec["state"], "failed", "{rec}");
        assert!(msg.contains("没有权限") && msg.contains("新建文件") && !msg.contains("正被其他程序打开"), "{msg}");
        assert_eq!(rec["denied"], json!(["sub/a.txt"]), "{rec}");
        assert!(rec.get("busy").is_none(), "{rec}");
    }
    #[cfg(windows)]
    {
        let rec = held_up(&root, vec!["sub/a.txt".into()], Some(303));
        let msg = text_of(&rec);
        assert!(msg.contains("系统还没放开") && msg.contains("sub/a.txt") && !msg.contains("正被其他程序打开"), "{msg}");
    }
}

// L6b #3 / L6B5: mixed denied + busy lists both, and every file the user has to deal with is named without truncation.
#[cfg(windows)]
#[test]
fn mixed_denied_and_busy_names_every_file() {
    use std::os::windows::fs::OpenOptionsExt;

    let root = util::test_dir("l6b-mixed");
    let mut denied_guards = Vec::new();
    let mut open_handles = Vec::new();
    let mut all = Vec::new();
    for i in 0..10 {
        let dname = format!("d{i:02}.txt");
        let dpath = root.join(&dname);
        fs::write(&dpath, "d").unwrap();
        denied_guards.push(util::NoRight::new(&dpath));
        all.push(dname);

        let bname = format!("b{i:02}.txt");
        let bpath = root.join(&bname);
        fs::write(&bpath, "b").unwrap();
        open_handles.push(fs::OpenOptions::new().read(true).share_mode(0).open(&bpath).unwrap());
        all.push(bname);
    }
    let rec = held_up(&root, all, Some(32));
    drop(open_handles);
    drop(denied_guards);
    let msg = text_of(&rec);
    for i in 0..10 {
        assert!(msg.contains(&format!("d{i:02}.txt")), "missing denied d{i:02}.txt: {msg}");
        assert!(msg.contains(&format!("b{i:02}.txt")), "missing busy b{i:02}.txt: {msg}");
    }
    assert!(!msg.contains("等 10 个文件"), "must not truncate user-actionable lists: {msg}");
    assert_eq!(rec["denied"].as_array().map(Vec::len), Some(10), "{rec}");
    assert_eq!(rec["busy"].as_array().map(Vec::len), Some(10), "{rec}");
}

// L6B5: 5 denied + 6 busy = 11 files (> 8): every filename in both lists must appear in the message.
#[test]
fn five_denied_and_six_busy_names_every_file_in_both_lists() {
    let root = util::test_dir("l6b5-mixed-11");
    let mut denied_guards = Vec::new();
    #[cfg(windows)]
    let mut open_handles = Vec::new();
    let mut all = Vec::new();
    for i in 0..5 {
        let dname = format!("d{i:02}.txt");
        let dpath = root.join(&dname);
        fs::write(&dpath, "d").unwrap();
        denied_guards.push(util::NoRight::new(&dpath));
        all.push(dname);
    }
    for i in 0..6 {
        let bname = format!("b{i:02}.txt");
        let bpath = root.join(&bname);
        fs::write(&bpath, "b").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            open_handles.push(fs::OpenOptions::new().read(true).share_mode(0).open(&bpath).unwrap());
        }
        all.push(bname);
    }
    let rec = held_up(&root, all, Some(32));
    #[cfg(windows)]
    drop(open_handles);
    drop(denied_guards);
    let msg = text_of(&rec);
    for i in 0..5 {
        assert!(msg.contains(&format!("d{i:02}.txt")), "missing denied d{i:02}.txt: {msg}");
    }
    for i in 0..6 {
        assert!(msg.contains(&format!("b{i:02}.txt")), "missing busy b{i:02}.txt: {msg}");
    }
    assert!(!msg.contains("个文件"), "must not truncate either list: {msg}");
    assert_eq!(rec["denied"].as_array().map(Vec::len), Some(5), "{rec}");
    assert_eq!(rec["busy"].as_array().map(Vec::len), Some(6), "{rec}");
}

// L6b #3 / L6B5 (Unix): denied long list (> 8) names every file without truncation (verified on CI).
#[cfg(unix)]
#[test]
fn unix_denied_long_list_names_every_file() {
    let root = util::test_dir("l6b-unix-denied");
    let mut guards = Vec::new();
    let mut all = Vec::new();
    for i in 0..10 {
        let name = format!("d{i:02}.txt");
        let path = root.join(&name);
        fs::write(&path, "d").unwrap();
        guards.push(util::NoRight::new(&path));
        all.push(name);
    }
    let rec = held_up(&root, all, None);
    drop(guards);
    let msg = text_of(&rec);
    for i in 0..10 {
        assert!(msg.contains(&format!("d{i:02}.txt")), "missing d{i:02}.txt: {msg}");
    }
    assert!(!msg.contains("等 10 个文件"), "must not truncate denied list: {msg}");
    assert_eq!(rec["denied"].as_array().map(Vec::len), Some(10), "{rec}");
}

// L6b #4 (LT1): while waiting for user decision, never promise "下次派工、刷新文件夹"; keep it when given up.
#[test]
fn waiting_for_decision_does_not_promise_next_dispatch_or_refresh() {
    let left = Held { files: vec!["a.txt".into()], ..Held::default() };
    for waiting_rec in [
        unfinished_stuck("wb-1", &left),
        unfinished_half("wb-1", &left),
        unfinished_away("wb-1", &["a.txt".into()], false),
        super::super::over::unsure_write("wb-1", true, &Theirs::default(), false),
    ] {
        let msg = text_of(&waiting_rec);
        assert!(!msg.contains("下次派工") && !msg.contains("刷新文件夹"), "waiting must not promise dispatch/refresh: {msg}");
        assert!(msg.contains("恢复区"), "waiting must point to recovery panel: {msg}");
    }
    for given_up_rec in [
        settle::after(json!({"id": "wb-1", "state": "writing"}), Some(&Fate::Stuck(left.clone())), true),
        settle::after(json!({"id": "wb-1", "state": "writing"}), Some(&Fate::Broken(left.clone())), true),
        unfinished_away("wb-1", &["a.txt".into()], true),
        super::super::over::unsure_write("wb-1", true, &Theirs::default(), true),
    ] {
        let msg = text_of(&given_up_rec);
        assert!(msg.contains("下次派工、刷新文件夹"), "given_up should keep dispatch/refresh wording: {msg}");
    }
}

// L6b #6: weird characters (newlines, tabs, bidi overrides) in filenames are escaped in user-facing sentences.
#[test]
fn weird_characters_in_filenames_are_escaped_in_messages() {
    let weird = "bad\nline\r\t\u{202e}end.txt".to_string();
    let expected = "bad\\nline\\r\\t\\u{202e}end.txt";
    let root = util::test_dir("l6b-weird");
    let rec_busy = held_up(&root, vec![weird.clone()], Some(32));
    let rec_stuck = unfinished_stuck("wb-1", &Held { files: vec![weird.clone()], ..Held::default() });
    let theirs = Theirs { kept: vec![weird.clone()], ..Theirs::default() };
    let msg_theirs = theirs.words("写回");
    let rec_refusal = refusals(&[Refusal { path: weird.clone(), reason: RefusalReason::UnsafePath }]);
    let msg_aside = super::super::over::aside_words(std::slice::from_ref(&weird));
    let msg_disk =
        disk_error(&root, std::slice::from_ref(&weird), Some(&weird), io::Error::from_raw_os_error(if cfg!(windows) { 1117 } else { 5 }));

    for (label, msg) in [
        ("held_up", text_of(&rec_busy)),
        ("unfinished", text_of(&rec_stuck)),
        ("theirs", msg_theirs.as_str()),
        ("aside", msg_aside.as_str()),
        ("disk_error", msg_disk.as_str()),
    ] {
        assert!(msg.contains(expected), "{label} missing escaped name: {msg:?}");
        assert!(
            !msg.contains('\n') && !msg.contains('\r') && !msg.contains('\t') && !msg.contains('\u{202e}'),
            "{label} raw ctrl: {msg:?}"
        );
    }
    let msg_ref = text_of(&rec_refusal);
    assert!(msg_ref.contains(expected), "refusals missing escaped name: {msg_ref:?}");
    assert!(!msg_ref.contains('\r') && !msg_ref.contains('\t') && !msg_ref.contains('\u{202e}'), "refusals raw ctrl: {msg_ref:?}");
}

// L9C0: conflicts() states total and shown count when > 20, and stays byte-identical when <= 20.
#[test]
fn conflicts_message_reports_total_when_truncated_and_matches_exact_at_or_below_limit() {
    let root = util::test_dir("l9c0-conflicts");
    let make = |n: usize| -> Vec<Conflict> {
        (1..=n)
            .map(|i| {
                let path = format!("c{i:02}.txt");
                fs::write(root.join(&path), "mine").unwrap();
                Conflict { path, reason: ConflictReason::Changed }
            })
            .collect()
    };
    let next = format!(
        "可以在恢复区点“{BTN_OVERWRITE}”，逐份选“{OPT_USE_MEMBER}”还是“{OPT_KEEP_MINE}”（被换下的你的版本会先存一份，写回后也能在交付回执里撤销），或者核对后点“{BTN_PUBLISH}”再试，也可以点“{BTN_END}”。"
    );

    let one = conflicts(&root, "wb-1", &make(1));
    assert_eq!(text_of(&one), format!("{AS_BEFORE}成员要改的这些文件，现在不能直接写：\n- c01.txt：你也改了它\n{next}"));

    let twenty = conflicts(&root, "wb-20", &make(20));
    let expected_20_lines = (1..=20).map(|i| format!("- c{i:02}.txt：你也改了它")).collect::<Vec<_>>().join("\n");
    assert_eq!(text_of(&twenty), format!("{AS_BEFORE}成员要改的这些文件，现在不能直接写：\n{expected_20_lines}\n{next}"));

    let twenty_one = conflicts(&root, "wb-21", &make(21));
    let msg = text_of(&twenty_one);
    assert!(msg.contains("一共 21 个文件") && msg.contains("只列了前 20 个"), "missing truncation note: {msg}");
    assert!(!msg.contains("c21.txt"), "21st filename must not appear in message: {msg}");
    let rows = twenty_one["conflicts"].as_array().unwrap();
    assert_eq!(rows.len(), 21);
    assert!(rows.iter().any(|r| text(r, "path") == "c21.txt"), "21st filename must remain in conflicts array: {twenty_one}");
}

// L9C0: refusals() states total and shown count when > 20, and stays byte-identical when <= 20.
#[test]
fn refusals_message_reports_total_when_truncated_and_matches_exact_at_or_below_limit() {
    let make = |n: usize| -> Vec<Refusal> {
        (1..=n).map(|i| Refusal { path: format!("r{i:02}.txt"), reason: RefusalReason::UnsafePath }).collect()
    };
    let tail = "可以结束这一轮，换个说法重新派工。";

    let one = refusals(&make(1));
    assert_eq!(text_of(&one), format!("{AS_BEFORE}这次的成果里有不能写回的内容：\n- r01.txt：这个文件名在这台电脑上不能用\n{tail}"));

    let twenty = refusals(&make(20));
    let expected_20_lines = (1..=20).map(|i| format!("- r{i:02}.txt：这个文件名在这台电脑上不能用")).collect::<Vec<_>>().join("\n");
    assert_eq!(text_of(&twenty), format!("{AS_BEFORE}这次的成果里有不能写回的内容：\n{expected_20_lines}\n{tail}"));

    let twenty_one = refusals(&make(21));
    let msg = text_of(&twenty_one);
    assert!(msg.contains("一共 21 个") && msg.contains("只列了前 20 个"), "missing truncation note: {msg}");
    assert!(!msg.contains("r21.txt"), "21st filename must not appear in message: {msg}");
}

// L9CK2R (M7): written() must strip stale conflicts, canOverwrite, busy, and denied keys.
#[test]
fn written_clears_stale_conflicts_and_can_overwrite() {
    let record = json!({
        "state": "conflict",
        "id": "wb-1",
        "done": "已写回。",
        "conflicts": [{"path": "A.txt", "text": "你也改了它", "canUseMember": true}],
        "canOverwrite": true,
        "busy": ["B.txt"],
        "denied": ["C.txt"],
    });
    let out = written(record, false);
    assert_eq!(out["state"], "written");
    assert!(out.get("conflicts").is_none(), "stale conflicts must be removed: {out}");
    assert!(out.get("canOverwrite").is_none(), "stale canOverwrite must be removed: {out}");
    assert!(out.get("busy").is_none(), "stale busy must be removed: {out}");
    assert!(out.get("denied").is_none(), "stale denied must be removed: {out}");
}

// L9CK2R4 #2 (secondary guard): across all non-test kernel sources, `-look` may only appear where
// `look_id` is constructed in `local/publish_look.rs`, and `look_id` may only appear in request
// construction, `look_only`, `finish_look`, or `logging::`.
#[test]
fn look_id_never_escapes_to_records() {
    let mut saw_look_id = false;
    let mut saw_dash_look = false;
    for (rel, text) in sources() {
        let mut in_cfg_test = false;
        for (idx, raw_line) in text.lines().enumerate() {
            let trimmed = raw_line.trim();
            if trimmed == "#[cfg(test)]" {
                in_cfg_test = true;
            }
            if in_cfg_test {
                continue;
            }
            let line = raw_line.split("//").next().unwrap_or("");
            if line.contains("-look") {
                saw_dash_look = true;
                assert!(
                    rel == "local/publish_look.rs" && line.contains("let look_id = format!(\"{id}-look\");"),
                    "{rel}:{}: unexpected `-look` in production code: {raw_line}",
                    idx + 1
                );
            }
            if (rel == "local/publish.rs" || rel == "local/publish_look.rs") && line.contains("look_id") {
                saw_look_id = true;
                let allowed = line.contains("let look_id =")
                    || line.contains("request(&look_id,")
                    || line.contains("look_only(")
                    || line.contains("finish_look(")
                    || line.contains("look_id: &str")
                    || line.contains("logging::");
                assert!(allowed, "{rel}:{}: look_id may only appear in request/look_only/finish_look/logging: {raw_line}", idx + 1);
            }
        }
    }
    assert!(saw_look_id, "expected to find look_id in publish.rs or publish_look.rs");
    assert!(saw_dash_look, "expected to find `-look` construction in local/publish_look.rs");
}

// L9CK2R4 #1: pin real write-back `disk_error` wording verbatim so changes for `look_only` never alter it.
#[test]
fn real_writeback_disk_error_wording_is_unchanged() {
    let root = util::test_dir("l9ck2r4-disk-err-pin");
    let files = vec!["A.txt".to_string()];

    let msg_none = disk_error(&root, &files, None, io::Error::new(io::ErrorKind::InvalidData, "corrupt"));
    assert_eq!(
        msg_none,
        "程序数据所在的磁盘报错：文件的内容前后对不上，多半是正有程序在改它（系统没有给出错误码）。请先看看那个磁盘满没满、有没有别的问题。"
    );

    let msg_root = disk_error(&root, &files, Some("/"), io::Error::new(io::ErrorKind::InvalidData, "corrupt"));
    assert_eq!(msg_root, "在你的文件夹里试着新建临时文件时，磁盘报错：文件的内容前后对不上，多半是正有程序在改它（系统没有给出错误码）。");

    let msg_sub = disk_error(&root, &files, Some("sub/"), io::Error::new(io::ErrorKind::InvalidData, "corrupt"));
    assert_eq!(
        msg_sub,
        "在子文件夹“sub”里试着新建临时文件时，磁盘报错：文件的内容前后对不上，多半是正有程序在改它（系统没有给出错误码）。"
    );

    let msg_file = disk_error(&root, &files, Some("A.txt"), io::Error::new(io::ErrorKind::InvalidData, "corrupt"));
    assert_eq!(msg_file, "处理“A.txt”和它旁边的临时文件时，磁盘报错：文件的内容前后对不上，多半是正有程序在改它（系统没有给出错误码）。");
}

// L9CK2R4 #2 (primary output guard): exercise every reachable exit of `publish_look::full_conflicts`
// and verify `-look` never appears in `Stopped`, run `writeBack` record, user message, or receipt.
// Unreachable exits (by construction):
// - Exit #3 `Outcome::Applied(_)`: `Writer::run` returns early with `Outcome::Conflicts` whenever `only_look` is true.
// - Exit #8 `Outcome::Busy { not_restored }` non-empty: `only_look` never modifies user files and always emits `not_restored: Vec::new()`.
#[test]
fn look_id_never_escapes_any_reachable_output() {
    use super::super::writeback::{TestHooks, Tuning};
    use std::sync::Arc;

    let assert_clean_stopped = |label: &str, stopped: &Stopped| {
        let mut theirs_val = json!({});
        stopped.theirs.list(&mut theirs_val);
        let receipt = shown(&stopped.record);
        let msg = text_of(&stopped.record);
        let whole = format!("record={} receipt={} msg={} theirs={} again={}", stopped.record, receipt, msg, theirs_val, stopped.again);
        assert!(!whole.contains("-look"), "exit {label} leaked `-look`: {whole}");
    };
    let assert_clean_conflicts = |label: &str, root: &Path, id: &str, cs: &[Conflict]| {
        let rec = conflicts(root, id, cs);
        let receipt = shown(&rec);
        let msg = text_of(&rec);
        let whole = format!("record={} receipt={} msg={} raw={cs:?}", rec, receipt, msg);
        assert!(!whole.contains("-look"), "exit {label} leaked `-look`: {whole}");
    };

    let blob = |s: &[u8]| journal::blob_id_bytes(s);
    let make_fixture = |tag: &str, user_a: &[u8], user_b: &[u8], with_mine: bool| {
        let root = util::test_dir(&format!("l9ck2r4-out-{tag}-root"));
        let base = util::test_dir(&format!("l9ck2r4-out-{tag}-base"));
        let src = util::test_dir(&format!("l9ck2r4-out-{tag}-src"));
        fs::write(root.join("A.txt"), user_a).unwrap();
        fs::write(root.join("B.txt"), user_b).unwrap();
        let new_a = src.join("new_a");
        let new_b = src.join("new_b");
        fs::write(&new_a, b"member-A\n").unwrap();
        fs::write(&new_b, b"member-B\n").unwrap();

        let mut place = place_of(root.to_path_buf());
        place.base = base.to_path_buf();

        let rec_a =
            Recorded { rel: "A.txt".into(), before: Some((MODE_FILE, blob(b"base-A\n"))), after: Some((MODE_FILE, blob(b"member-A\n"))) };
        let rec_b =
            Recorded { rel: "B.txt".into(), before: Some((MODE_FILE, blob(b"base-B\n"))), after: Some((MODE_FILE, blob(b"member-B\n"))) };
        let mut contents = BTreeMap::new();
        contents.insert(blob(b"member-A\n"), new_a);
        contents.insert(blob(b"member-B\n"), new_b);
        let mut mine = Mine::new();
        if with_mine {
            mine.insert("A.txt".into(), Some(blob(user_a)));
        }
        let plan = Plan {
            changes: vec![rec_a.clone(), rec_b.clone()],
            all_changes: vec![rec_a, rec_b],
            contents,
            folders_before: BTreeSet::new(),
            folders_after: BTreeSet::new(),
            mine,
            keep_mine: Vec::new(),
        };
        let found = vec![Conflict { path: "B.txt".into(), reason: ConflictReason::Changed }];
        (root, base, src, place, plan, found)
    };
    let fast = Tuning { busy_delay: std::time::Duration::from_millis(1), busy_retries: 1, ignore_case: None };

    // Exit #1: empty mine & keep_mine -> Ok(found)
    {
        let (root, _base, _src, place, plan, found) = make_fixture("e1", b"user-A\n", b"user-B\n", false);
        let cs = publish_look::full_conflicts("wb-e1", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
            .unwrap_or_else(|s| panic!("unexpected Stopped: {}", s.record));
        assert_clean_conflicts("#1-no-mine", &root, "wb-e1", &cs);
    }

    // Exit #2: non-empty rescanned conflicts -> Ok(rescanned)
    {
        let (root, _base, _src, place, plan, found) = make_fixture("e2", b"user-A\n", b"user-B\n", true);
        let cs = publish_look::full_conflicts("wb-e2", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
            .unwrap_or_else(|s| panic!("unexpected Stopped: {}", s.record));
        assert_eq!(cs.len(), 2);
        assert_clean_conflicts("#2-rescanned", &root, "wb-e2", &cs);
    }

    // Exit #3 (reachable branch): rescanned Conflicts([]) -> Ok(found)
    {
        let (root, _base, _src, place, plan, found) = make_fixture("e3", b"base-A\n", b"base-B\n", true);
        let cs = publish_look::full_conflicts("wb-e3", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
            .unwrap_or_else(|s| panic!("unexpected Stopped: {}", s.record));
        assert_eq!(cs, found);
        assert_clean_conflicts("#3-empty-rescan", &root, "wb-e3", &cs);
    }

    // Exit #4: Refused(Elsewhere)
    {
        let (_root, _base, _src, place, plan, found) = make_fixture("e4", b"user-A\n", b"user-B\n", true);
        let other = util::test_dir("l9ck2r4-out-e4-other");
        let w = Writer::with_test_tuning(fast, TestHooks::default()).only_at(&other);
        let stopped = publish_look::full_conflicts("wb-e4", &place, &plan, &found, &w).unwrap_err();
        assert_eq!(stopped.record["state"], "failed");
        assert_clean_stopped("#4-elsewhere", &stopped);
    }

    // Exit #5: Refused(JournalIdExists) collision
    {
        let (_root, _base, _src, place, plan, found) = make_fixture("e5", b"user-A\n", b"user-B\n", true);
        fs::create_dir_all(place.journal().join("wb-e5-look")).unwrap();
        let stopped = publish_look::full_conflicts("wb-e5", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
            .unwrap_err();
        assert_eq!(stopped.record["state"], "failed");
        assert_clean_stopped("#5-collision", &stopped);
    }

    // Exit #6: Refused(real refusal, e.g. NotRegularFile)
    {
        let (root, _base, _src, place, plan, found) = make_fixture("e6", b"user-A\n", b"user-B\n", true);
        fs::remove_file(root.join("A.txt")).unwrap();
        fs::create_dir_all(root.join("A.txt")).unwrap();
        let stopped = publish_look::full_conflicts("wb-e6", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
            .unwrap_err();
        assert_eq!(stopped.record["state"], "refused");
        assert_clean_stopped("#6-real-refusal", &stopped);
    }

    // Exit #7: Busy { not_restored: [] }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let (root, _base, _src, place, plan, found) = make_fixture("e7", b"user-A\n", b"user-B\n", true);
        let _lock = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(root.join("A.txt")).unwrap();
        let stopped = publish_look::full_conflicts("wb-e7", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
            .unwrap_err();
        assert_eq!(stopped.record["state"], "busy");
        assert_clean_stopped("#7-busy", &stopped);
    }

    // Exit #9: Unfinished with non-empty conflicts -> Ok(rescanned)
    {
        let (root, _base, _src, place, plan, found) = make_fixture("e9", b"user-A\n", b"user-B\n", true);
        let hooks = TestHooks {
            fail_cleanup_stage: Some(Arc::new(|_| Some(io::Error::new(io::ErrorKind::PermissionDenied, "locked")))),
            ..Default::default()
        };
        let cs = publish_look::full_conflicts("wb-e9", &place, &plan, &found, &Writer::with_test_tuning(fast, hooks))
            .unwrap_or_else(|s| panic!("unexpected Stopped: {}", s.record));
        assert_eq!(cs.len(), 2);
        assert_clean_conflicts("#9-unfinished-conflicts", &root, "wb-e9", &cs);
    }

    // Exit #10: Unfinished { conflicts: [], error: Some(_) } -> Err(Stopped)
    {
        let (_root, _base, _src, place, plan, found) = make_fixture("e10", b"base-A\n", b"base-B\n", true);
        let hooks = TestHooks {
            fail_cleanup_stage: Some(Arc::new(|_| Some(io::Error::new(io::ErrorKind::PermissionDenied, "locked")))),
            ..Default::default()
        };
        let stopped = publish_look::full_conflicts("wb-e10", &place, &plan, &found, &Writer::with_test_tuning(fast, hooks)).unwrap_err();
        assert_eq!(stopped.record["state"], "failed");
        assert_clean_stopped("#10-unfinished-error", &stopped);
    }

    // Exit #11 (at: None): Io error creating `<id>-look` dir (journal root is a regular file)
    {
        let (_root, _base, _src, place, plan, found) = make_fixture("e11-none", b"user-A\n", b"user-B\n", true);
        fs::write(place.journal(), b"not-a-dir").unwrap();
        let stopped = publish_look::full_conflicts("wb-e11n", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
            .unwrap_err();
        assert_eq!(stopped.record["state"], "failed");
        assert_clean_stopped("#11-io-none", &stopped);
    }

    // Exit #11 (at: Some): Io error on user file
    {
        let (root, _base, _src, place, _plan, _found) = make_fixture("e11-some", b"user-A\n", b"user-B\n", true);
        let rec = publish_look::look_failure_record_for_test(
            &root,
            &place.base,
            "wb-e11s",
            WritebackError::Io {
                context: "capture pre-image".into(),
                at: Some("A.txt".into()),
                error: io::Error::new(io::ErrorKind::InvalidData, "grew"),
            },
        );
        let whole = format!("record={} receipt={} msg={}", rec, shown(&rec), text_of(&rec));
        assert!(!whole.contains("-look"), "exit #11-io-some leaked `-look`: {whole}");
    }

    // Exit #12: Other Err (WritebackError::Journal via crash_after_pre)
    {
        let (_root, _base, _src, place, plan, found) = make_fixture("e12", b"user-A\n", b"user-B\n", true);
        let hooks = TestHooks { crash_after_pre: true, ..Default::default() };
        let stopped = publish_look::full_conflicts("wb-e12", &place, &plan, &found, &Writer::with_test_tuning(fast, hooks)).unwrap_err();
        assert_eq!(stopped.record["state"], "failed");
        assert_clean_stopped("#12-other-err", &stopped);
    }
}

// L9CK2R3 #1 + #4: `settle_journals` cleans a marked `<id>-look` dir without producing any `Fate`;
// if a leftover `<id>-look` dir could not be removed and still collides on the next `full_conflicts`,
// it returns a retryable `failed` record (never `refused` / `BadRequest`) with no `-look`.
#[test]
fn leftover_look_dir_collision_is_retryable_failure_not_bad_request_refusal() {
    let root = util::test_dir("l9ck2r3-collision-root");
    let base = util::test_dir("l9ck2r3-collision-base");
    let src_dir = util::test_dir("l9ck2r3-collision-src");
    fs::write(root.join("A.txt"), "user-A\n").unwrap();
    fs::write(root.join("B.txt"), "user-B\n").unwrap();
    let new_a = src_dir.join("new_a");
    let new_b = src_dir.join("new_b");
    fs::write(&new_a, "member-A\n").unwrap();
    fs::write(&new_b, "member-B\n").unwrap();

    let mut place = place_of(root.clone());
    place.base = base.clone();

    // Part A: `settle_journals` cleans up a marked `<id>-look/pre/0` dir with no `Fate`.
    let look_dir = place.journal().join("wb-fixed-look");
    fs::create_dir_all(look_dir.join("pre")).unwrap();
    fs::write(look_dir.join("pre/0"), b"old").unwrap();
    fs::write(look_dir.join("journal.discarded"), b"").unwrap();
    let fates = settle_journals(&place, &HashSet::new()).unwrap();
    assert!(fates.is_empty(), "marked look dir must produce no Fate: {fates:?}");
    assert!(!look_dir.exists(), "settle_journals must delete marked look dir");

    // Part B: leftover `<id>-look` dir still on disk collides during `full_conflicts` ->
    // must be retryable `failed`, NOT `refused` (`BadRequest`), and must not mention `-look`.
    fs::create_dir_all(look_dir.join("pre")).unwrap();
    fs::write(look_dir.join("pre/0"), b"old").unwrap();
    fs::write(look_dir.join("journal.discarded"), b"").unwrap();

    let blob = |s: &[u8]| journal::blob_id_bytes(s);
    let rec_a =
        Recorded { rel: "A.txt".into(), before: Some((MODE_FILE, blob(b"base-A\n"))), after: Some((MODE_FILE, blob(b"member-A\n"))) };
    let rec_b =
        Recorded { rel: "B.txt".into(), before: Some((MODE_FILE, blob(b"base-B\n"))), after: Some((MODE_FILE, blob(b"member-B\n"))) };
    let mut contents = BTreeMap::new();
    contents.insert(blob(b"member-A\n"), new_a);
    contents.insert(blob(b"member-B\n"), new_b);
    let mut mine = Mine::new();
    mine.insert("A.txt".into(), Some(blob(b"user-A\n")));
    let plan = Plan {
        changes: vec![rec_a.clone(), rec_b.clone()],
        all_changes: vec![rec_a, rec_b],
        contents,
        folders_before: BTreeSet::new(),
        folders_after: BTreeSet::new(),
        mine,
        keep_mine: Vec::new(),
    };
    let found = vec![Conflict { path: "B.txt".into(), reason: ConflictReason::Changed }];

    let stopped = match full_conflicts("wb-fixed", &place, &plan, &found) {
        Ok(list) => panic!("expected Err(Stopped) on look dir collision, got Ok({list:?})"),
        Err(stopped) => stopped,
    };
    assert_eq!(stopped.record["state"], "failed", "collision must be failed, not refused: {}", stopped.record);
    let msg = text_of(&stopped.record);
    assert!(msg.contains("没有写回") && msg.contains("再试"), "unexpected message: {msg}");
    assert!(!msg.contains("不能写回的内容") && !msg.contains("写回前的核对没有通过"), "must not look like BadRequest refusal: {msg}");
    assert!(!stopped.record.to_string().contains("-look"), "record must not contain look_id: {}", stopped.record);
}

// L9CK2R5: exit #7 (`look_held_up` via `publish_look::full_conflicts`) must never report
// rename/delete or folder-creation denial, and `look_only` must never hold (`contain::volume::hold`)
// readable files when another file is unreadable/busy.
#[cfg(windows)]
#[test]
fn look_busy_exit_never_reports_replace_or_add_denial_and_never_holds_readable_files() {
    use super::super::writeback::{TestHooks, Tuning};
    use std::os::windows::fs::OpenOptionsExt;

    let blob = |s: &[u8]| journal::blob_id_bytes(s);
    let make_two_dir_fixture = |tag: &str| {
        let root = util::test_dir(&format!("l9ck2r5-exit-{tag}-root"));
        let base = util::test_dir(&format!("l9ck2r5-exit-{tag}-base"));
        let src = util::test_dir(&format!("l9ck2r5-exit-{tag}-src"));
        fs::create_dir_all(root.join("dir_a")).unwrap();
        fs::create_dir_all(root.join("dir_b")).unwrap();
        fs::write(root.join("dir_a/A.txt"), b"user-A\n").unwrap();
        fs::write(root.join("dir_b/B.txt"), b"user-B\n").unwrap();
        let new_a = src.join("new_a");
        let new_b = src.join("new_b");
        fs::write(&new_a, b"member-A\n").unwrap();
        fs::write(&new_b, b"member-B\n").unwrap();

        let mut place = place_of(root.to_path_buf());
        place.base = base.to_path_buf();

        let rec_a = Recorded {
            rel: "dir_a/A.txt".into(),
            before: Some((MODE_FILE, blob(b"base-A\n"))),
            after: Some((MODE_FILE, blob(b"member-A\n"))),
        };
        let rec_b = Recorded {
            rel: "dir_b/B.txt".into(),
            before: Some((MODE_FILE, blob(b"base-B\n"))),
            after: Some((MODE_FILE, blob(b"member-B\n"))),
        };
        let mut contents = BTreeMap::new();
        contents.insert(blob(b"member-A\n"), new_a);
        contents.insert(blob(b"member-B\n"), new_b);
        let mut mine = Mine::new();
        mine.insert("dir_a/A.txt".into(), Some(blob(b"user-A\n")));
        let plan = Plan {
            changes: vec![rec_a.clone(), rec_b.clone()],
            all_changes: vec![rec_a, rec_b],
            contents,
            folders_before: BTreeSet::new(),
            folders_after: BTreeSet::new(),
            mine,
            keep_mine: Vec::new(),
        };
        let found = vec![Conflict { path: "dir_b/B.txt".into(), reason: ConflictReason::Changed }];
        (root, base, src, place, plan, found)
    };
    let fast = Tuning { busy_delay: std::time::Duration::from_millis(1), busy_retries: 1, ignore_case: None };
    let assert_no_write_words = |label: &str, rec: &Value| {
        let msg = text_of(rec);
        for bad in ["改名或删除", "新建", "临时文件", "-look"] {
            assert!(!msg.contains(bad), "{label}: forbidden `{bad}` in message: {msg}");
        }
        assert!(!rec.to_string().contains("-look"), "{label}: leaked `-look`: {rec}");
    };

    // Subcase 1: `dir_a/A.txt` has replace/delete denied AND is open with share_mode(0);
    // `dir_b/B.txt` is readable with replace/delete denied.
    {
        let (root, _base, _src, place, plan, found) = make_two_dir_fixture("replace");
        let _no_replace_a = util::NoRight::to_replace(&root.join("dir_a/A.txt"));
        let _no_replace_b = util::NoRight::to_replace(&root.join("dir_b/B.txt"));
        let _open_a = fs::OpenOptions::new().read(true).share_mode(0).open(root.join("dir_a/A.txt")).unwrap();

        let stopped =
            publish_look::full_conflicts("wb-r5-rep", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
                .unwrap_err();
        let rec = &stopped.record;
        assert_eq!(rec["state"], "busy", "replace subcase must stay busy: {rec}");
        assert_eq!(rec["busy"], json!(["dir_a/A.txt"]), "readable dir_b/B.txt must not be held/reported busy: {rec}");
        assert!(rec.get("denied").is_none(), "replace denial must not populate denied: {rec}");
        assert!(text_of(rec).contains("正被其他程序打开"), "{rec}");
        assert_no_write_words("replace-subcase", rec);
    }

    // Subcase 2: `dir_a/A.txt` is inside a non-writable folder (`NoRight::to_add`) AND is open with share_mode(0);
    // `dir_b/B.txt` is readable inside a non-writable folder.
    {
        let (root, _base, _src, place, plan, found) = make_two_dir_fixture("add");
        let _no_add_a = util::NoRight::to_add(&root.join("dir_a"));
        let _no_add_b = util::NoRight::to_add(&root.join("dir_b"));
        let _open_a = fs::OpenOptions::new().read(true).share_mode(0).open(root.join("dir_a/A.txt")).unwrap();

        let stopped =
            publish_look::full_conflicts("wb-r5-add", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
                .unwrap_err();
        let rec = &stopped.record;
        assert_eq!(rec["state"], "busy", "add subcase must stay busy: {rec}");
        assert_eq!(rec["busy"], json!(["dir_a/A.txt"]), "{rec}");
        assert!(rec.get("denied").is_none(), "folder-add denial must not populate denied: {rec}");
        assert!(text_of(rec).contains("正被其他程序打开"), "{rec}");
        assert_no_write_words("add-subcase", rec);
    }

    // Subcase 3: `dir_a/A.txt` is unreadable (`NoRight::new`), while `dir_b/B.txt` is readable with replace/delete denied.
    {
        let (root, _base, _src, place, plan, found) = make_two_dir_fixture("unreadable");
        let _no_read_a = util::NoRight::new(&root.join("dir_a/A.txt"));
        let _no_replace_b = util::NoRight::to_replace(&root.join("dir_b/B.txt"));

        let stopped =
            publish_look::full_conflicts("wb-r5-rd", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
                .unwrap_err();
        let rec = &stopped.record;
        assert_eq!(rec["state"], "failed", "unreadable subcase must be failed: {rec}");
        assert_eq!(rec["denied"], json!(["dir_a/A.txt"]), "{rec}");
        assert!(rec.get("busy").is_none(), "readable dir_b/B.txt must not be reported busy: {rec}");
        assert!(text_of(rec).contains("系统不让程序读取“dir_a/A.txt”"), "{rec}");
        assert_no_write_words("unreadable-subcase", rec);
    }
}

// L9CK2R5 (Unix): `look_held_up` on a file in a non-writable folder (0o555) must not report folder-creation
// denial, and `full_conflicts` with an unreadable file (0o000) reports only read denial.
#[cfg(unix)]
#[test]
fn unix_look_busy_exit_never_reports_folder_add_denial() {
    use super::super::writeback::{TestHooks, Tuning};

    let root = util::test_dir("l9ck2r5-unix-exit-root");
    let base = util::test_dir("l9ck2r5-unix-exit-base");
    let src = util::test_dir("l9ck2r5-unix-exit-src");
    fs::create_dir_all(root.join("dir_a")).unwrap();
    fs::create_dir_all(root.join("dir_b")).unwrap();
    fs::write(root.join("dir_a/A.txt"), b"user-A\n").unwrap();
    fs::write(root.join("dir_b/B.txt"), b"user-B\n").unwrap();
    let new_a = src.join("new_a");
    let new_b = src.join("new_b");
    fs::write(&new_a, b"member-A\n").unwrap();
    fs::write(&new_b, b"member-B\n").unwrap();

    // Direct `look_held_up` on a readable file in a 0o555 folder (Unix has no mandatory file-open lock).
    {
        let _no_add_b = util::NoRight::to_add(&root.join("dir_b"));
        let rec = publish_look::look_held_up(&root, vec!["dir_b/B.txt".into()], None);
        assert_eq!(rec["state"], "busy", "{rec}");
        assert_eq!(rec["busy"], json!(["dir_b/B.txt"]), "{rec}");
        assert!(rec.get("denied").is_none(), "{rec}");
        let msg = text_of(&rec);
        for bad in ["改名或删除", "新建", "临时文件"] {
            assert!(!msg.contains(bad), "unix look_held_up forbidden `{bad}`: {msg}");
        }
    }

    // End-to-end `full_conflicts`: `dir_a/A.txt` is 0o000 (unreadable), `dir_b/B.txt` is in a 0o555 folder.
    {
        let _no_read_a = util::NoRight::new(&root.join("dir_a/A.txt"));
        let _no_add_b = util::NoRight::to_add(&root.join("dir_b"));
        let blob = |s: &[u8]| journal::blob_id_bytes(s);
        let mut place = place_of(root.to_path_buf());
        place.base = base.to_path_buf();
        let rec_a = Recorded {
            rel: "dir_a/A.txt".into(),
            before: Some((MODE_FILE, blob(b"base-A\n"))),
            after: Some((MODE_FILE, blob(b"member-A\n"))),
        };
        let rec_b = Recorded {
            rel: "dir_b/B.txt".into(),
            before: Some((MODE_FILE, blob(b"base-B\n"))),
            after: Some((MODE_FILE, blob(b"member-B\n"))),
        };
        let mut contents = BTreeMap::new();
        contents.insert(blob(b"member-A\n"), new_a);
        contents.insert(blob(b"member-B\n"), new_b);
        let mut mine = Mine::new();
        mine.insert("dir_a/A.txt".into(), Some(blob(b"user-A\n")));
        let plan = Plan {
            changes: vec![rec_a.clone(), rec_b.clone()],
            all_changes: vec![rec_a, rec_b],
            contents,
            folders_before: BTreeSet::new(),
            folders_after: BTreeSet::new(),
            mine,
            keep_mine: Vec::new(),
        };
        let found = vec![Conflict { path: "dir_b/B.txt".into(), reason: ConflictReason::Changed }];
        let fast = Tuning { busy_delay: std::time::Duration::from_millis(1), busy_retries: 1, ignore_case: None };
        let stopped =
            publish_look::full_conflicts("wb-r5-unix", &place, &plan, &found, &Writer::with_test_tuning(fast, TestHooks::default()))
                .unwrap_err();
        let rec = &stopped.record;
        assert_eq!(rec["state"], "failed", "{rec}");
        assert_eq!(rec["denied"], json!(["dir_a/A.txt"]), "{rec}");
        assert!(rec.get("busy").is_none(), "{rec}");
        let msg = text_of(rec);
        assert!(msg.contains("系统不让程序读取“dir_a/A.txt”"), "{msg}");
        for bad in ["改名或删除", "新建", "临时文件", "-look"] {
            assert!(!msg.contains(bad), "unix full_conflicts forbidden `{bad}`: {msg}");
        }
        assert!(!rec.to_string().contains("-look"), "{rec}");
    }
}

// L9CK3 / L9CK3R: keep kernel conflict-guidance button names in lockstep with `RecoveryPanel.tsx`.
// If any of these labels changes in the UI, this test turns red so kernel guidance is updated too.
#[test]
fn conflict_guidance_button_names_match_recovery_panel_ui() {
    let ui_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/ui/src/components/RecoveryPanel.tsx");
    let ui_src = fs::read_to_string(&ui_path).unwrap_or_else(|e| panic!("cannot read {}: {e}", ui_path.display()));

    let extract_label = |key: &str| -> String {
        let re = regex::Regex::new(&format!(r#"\b{key}\s*:\s*'([^']+)'"#)).unwrap();
        let labels_block = ui_src
            .split("const actionLabels = {")
            .nth(1)
            .and_then(|s| s.split("};").next())
            .expect("RecoveryPanel.tsx must define `const actionLabels = { ... };`");
        re.captures(labels_block)
            .unwrap_or_else(|| panic!("RecoveryPanel.tsx actionLabels missing `{key}`"))
            .get(1)
            .unwrap()
            .as_str()
            .to_string()
    };

    assert_eq!(BTN_OVERWRITE, extract_label("overwrite"), "BTN_OVERWRITE drifted from RecoveryPanel.tsx actionLabels.overwrite");
    assert_eq!(BTN_END, extract_label("end"), "BTN_END drifted from RecoveryPanel.tsx actionLabels.end");

    let publish_re = regex::Regex::new(
        r#"if\s*\(\s*action\s*===\s*'publish'\s*&&\s*preview\.targetKind\s*===\s*'localFolder'\s*\)\s*return\s+confirming\s*\?\s*'[^']+'\s*:\s*'([^']+)'"#,
    )
    .unwrap();
    let ui_publish = publish_re
        .captures(&ui_src)
        .expect("RecoveryPanel.tsx actionText localFolder publish label pattern changed")
        .get(1)
        .unwrap()
        .as_str();
    assert_eq!(BTN_PUBLISH, ui_publish, "BTN_PUBLISH drifted from RecoveryPanel.tsx actionText localFolder publish");
}

// L9CK4: keep kernel conflict-guidance option names in lockstep with `ConflictDecide.tsx`.
// If either option label changes in the UI or `CHOICE_BADGE` changes shape, this test turns red.
#[test]
fn conflict_guidance_option_names_match_conflict_decide_ui() {
    let ui_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/ui/src/components/ConflictDecide.tsx");
    let ui_src = fs::read_to_string(&ui_path).unwrap_or_else(|e| panic!("cannot read {}: {e}", ui_path.display()));

    let badge_start = regex::Regex::new(r"\bconst\s+CHOICE_BADGE\b")
        .unwrap()
        .find(&ui_src)
        .expect("界面文件的写法变了：ConflictDecide.tsx 缺少 `const CHOICE_BADGE ... };`")
        .end();
    let badge_block =
        ui_src[badge_start..].split("};").next().expect("界面文件的写法变了：ConflictDecide.tsx 的 `const CHOICE_BADGE` 缺少结束 `};`");

    let extract_choice_label = |key: &str| -> String {
        let re = regex::Regex::new(&format!(r#"\b{key}\s*:\s*\{{[^}}]*\blabel\s*:\s*'([^']+)'"#)).unwrap();
        re.captures(badge_block)
            .unwrap_or_else(|| panic!("界面文件的写法变了：ConflictDecide.tsx 的 CHOICE_BADGE 缺少 `{key}.label`"))
            .get(1)
            .unwrap()
            .as_str()
            .to_string()
    };

    assert_eq!(
        OPT_USE_MEMBER,
        extract_choice_label("useMember"),
        "OPT_USE_MEMBER drifted from ConflictDecide.tsx CHOICE_BADGE.useMember.label"
    );
    assert_eq!(
        OPT_KEEP_MINE,
        extract_choice_label("keepMine"),
        "OPT_KEEP_MINE drifted from ConflictDecide.tsx CHOICE_BADGE.keepMine.label"
    );
}

// L9CK3 / L9CK3R: conflict receipt guidance names every action recovery actually offers (using
// exact UI button & per-file option names from the single source of truth), names no unoffered
// action, distinguishes `all_can` true vs false (clearly stating non-overwritable files can only
// choose "留我的" and that replaced user versions are backed up & undoable), and checks that the
// guidance sentence (`next`, not the filenames above it) avoids internal words.
#[test]
fn conflict_receipt_guidance_names_every_offered_recovery_action_and_no_other() {
    let root = util::test_dir("l9ck3-conflict-guidance");
    fs::write(root.join("publish.txt"), "user-publish").unwrap();
    fs::write(root.join("action.ts"), "user-action").unwrap();

    // All recovery UI button names from `RecoveryPanel.tsx` (`actionLabels` + `actionText`).
    let offered: [(&str, &str); 3] = [("publish", BTN_PUBLISH), ("overwrite", BTN_OVERWRITE), ("end", BTN_END)];
    let unoffered: [&str; 9] = [
        "准备依赖并仅重验",
        "继续剩余任务",
        "合入候选提交",
        "改派成员",
        "不采纳建议",
        "续做",
        "收起，不续做",
        "仅重新验收",
        "用成员的版本",
    ];
    let internal_words: [&str; 8] =
        ["overwrite", "decisions", "publish", "canUseMember", "canOverwrite", "keepMine", "useMember", "action"];

    // Use filenames containing ordinary English words (`publish.txt`, `action.ts`) to verify that
    // checking internal words on the guidance sentence (`next`) does not false-positive on filenames.
    let rec_all = conflicts(&root, "wb-all", &[Conflict { path: "publish.txt".into(), reason: ConflictReason::Changed }]);
    assert_eq!(rec_all["canOverwrite"], json!(true));

    let rec_partial = conflicts(
        &root,
        "wb-partial",
        &[
            Conflict { path: "publish.txt".into(), reason: ConflictReason::Changed },
            Conflict { path: "action.ts".into(), reason: ConflictReason::ReadOnly },
        ],
    );
    assert_eq!(rec_partial["canOverwrite"], json!(false));

    let rec_none = conflicts(&root, "wb-none", &[Conflict { path: "action.ts".into(), reason: ConflictReason::ReadOnly }]);
    assert_eq!(rec_none["canOverwrite"], json!(false));

    for (label, rec) in [("all_can=true", &rec_all), ("all_can=false(mixed)", &rec_partial), ("all_can=false(none)", &rec_none)] {
        let msg = text_of(rec);
        let next = msg.lines().last().expect("conflict message must end with guidance sentence");
        for (act, btn) in &offered {
            assert!(next.contains(btn), "{label}: missing button `{btn}` for offered action `{act}` in guidance: {next}");
        }
        for bad_btn in &unoffered {
            assert!(!next.contains(bad_btn), "{label}: mentioned unoffered button `{bad_btn}` in guidance: {next}");
        }
        for word in &internal_words {
            assert!(!next.contains(word), "{label}: leaked internal word `{word}` in guidance: {next}");
        }
        assert!(next.contains("也能在交付回执里撤销"), "{label}: guidance should mention undoable backup: {next}");
    }

    // Distinguish `all_can == true` vs `all_can == false` so swapping the two branches fails.
    let next_all = text_of(&rec_all).lines().last().unwrap();
    assert!(
        next_all.contains(&format!("逐份选“{OPT_USE_MEMBER}”还是“{OPT_KEEP_MINE}”")),
        "all_can=true should state exact per-file choices: {next_all}"
    );
    assert!(
        !next_all.contains(&format!("不能改用成员版本的文件只能选“{OPT_KEEP_MINE}”")),
        "all_can=true must not claim some files cannot use member: {next_all}"
    );

    for (label, rec) in [("mixed", &rec_partial), ("none", &rec_none)] {
        let next = text_of(rec).lines().last().unwrap();
        assert!(
            next.contains(&format!("不能改用成员版本的文件只能选“{OPT_KEEP_MINE}”")),
            "all_can=false ({label}) must state non-overwritable files can only choose `{OPT_KEEP_MINE}`: {next}"
        );
        assert!(
            !next.contains(&format!("逐份选“{OPT_USE_MEMBER}”还是“{OPT_KEEP_MINE}”")),
            "all_can=false ({label}) must not claim every file can choose `{OPT_USE_MEMBER}`: {next}"
        );
    }
}
