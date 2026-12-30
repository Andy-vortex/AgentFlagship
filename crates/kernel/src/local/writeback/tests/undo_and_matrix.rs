use super::*;
use crate::local::evidence_tests::{evidence, forget};
use crate::local::journal::{self, JournalState, OpKind, blob_id_bytes, blob_id_file};
use crate::util::test_dir;
use std::collections::BTreeSet;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// ---------- Rule 8: Undo and replaced versions ----------

// L5 rule 8: undo_request reverses Add/Modify/Delete and prunes newly created empty dirs.
#[test]
fn undo_reverses_a_write_back() {
    let root = test_dir("w36-root");
    let data = test_dir("w36-data");
    let src_dir = test_dir("w36-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let hd = write_file(&root, "d.txt", b"oldd");
    let before = snapshot(&root);

    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let mut req = mk_req("wb_w36", &root, vec![mk_add("n/new.txt", sa, nha), mk_modify("m.txt", hm, sm, nhm), mk_delete("d.txt", hd)]);
    req.new_dirs.insert("n".into());

    let out = plain_writer().apply(&data, &req).unwrap();
    assert!(matches!(out, Outcome::Applied(_)));
    assert!(root.join("n/new.txt").exists());
    assert!(!root.join("d.txt").exists());

    let undo = undo_request(&data.join("wb_w36"), "u1").unwrap();
    let out_undo = plain_writer().apply(&data, &undo).unwrap();
    assert!(matches!(out_undo, Outcome::Applied(_)));
    assert_eq!(snapshot(&root), before);
    assert!(!root.join("n").exists());
    assert_no_tmp(&root);
}

// L5 rule 8: undo refuses as a whole when the user modified a file since; dropping that op succeeds.
#[test]
fn undo_refuses_whole_when_the_user_changed_a_file_since() {
    let root = test_dir("w37-root");
    let data = test_dir("w37-data");
    let src_dir = test_dir("w37-src");

    let hm = write_file(&root, "m.txt", b"oldm");
    let hd = write_file(&root, "d.txt", b"oldd");
    let (sa, nha) = write_src(&src_dir, "sa", b"newa");
    let (sm, nhm) = write_src(&src_dir, "sm", b"newm");
    let mut req = mk_req("wb_w37", &root, vec![mk_add("n/new.txt", sa, nha), mk_modify("m.txt", hm, sm, nhm), mk_delete("d.txt", hd)]);
    req.new_dirs.insert("n".into());
    assert!(matches!(plain_writer().apply(&data, &req).unwrap(), Outcome::Applied(_)));

    // User edits m.txt after apply.
    fs::write(root.join("m.txt"), b"user-after").unwrap();
    let after_edit = snapshot(&root);

    let mut undo = undo_request(&data.join("wb_w37"), "u_whole").unwrap();
    let out = plain_writer().apply(&data, &undo).unwrap();
    assert_eq!(out, Outcome::Conflicts(vec![Conflict { path: "m.txt".into(), reason: ConflictReason::Changed }]));
    assert_eq!(snapshot(&root), after_edit);

    // Drop the conflicting entry and re-apply.
    undo.id = "u_partial".into();
    undo.changes.retain(|c| c.path != "m.txt");
    assert!(matches!(plain_writer().apply(&data, &undo).unwrap(), Outcome::Applied(_)));
    assert_eq!(fs::read(root.join("m.txt")).unwrap(), b"user-after");
    assert_eq!(fs::read(root.join("d.txt")).unwrap(), b"oldd");
    assert!(!root.join("n/new.txt").exists());
}

// L5 rule 8: keep_replaced saves the user's current version under replaced_dir before touching root.
#[test]
fn overwrite_saves_the_users_version_first() {
    let root = test_dir("w38-root");
    let data = test_dir("w38-data");
    let src_dir = test_dir("w38-src");

    let h_mine = write_file(&root, "sub/doc.txt", b"mine");
    let (s, nh) = write_src(&src_dir, "s", b"agent-version");
    let mut ch = mk_modify("sub/doc.txt", h_mine, s, nh);
    ch.keep_replaced = true;
    let mut req = mk_req("wb_w38", &root, vec![ch]);
    let replaced_dir = data.join("replaced");
    req.replaced_dir = Some(replaced_dir.clone());

    let expected_replaced = replaced_dir.join("wb_w38/sub/doc.txt");
    let check_path = expected_replaced.clone();
    let checked = Arc::new(Mutex::new(false));
    let checked_c = Arc::clone(&checked);
    let hooks = TestHooks {
        before_move_aside: Some(Arc::new(move |_k, _t| {
            assert_eq!(fs::read(&check_path).unwrap(), b"mine");
            *checked_c.lock().unwrap() = true;
        })),
        ..Default::default()
    };

    assert!(matches!(writer(hooks).apply(&data, &req).unwrap(), Outcome::Applied(_)));
    assert!(*checked.lock().unwrap());
    assert_eq!(fs::read(root.join("sub/doc.txt")).unwrap(), b"agent-version");
    assert_eq!(fs::read(&expected_replaced).unwrap(), b"mine");
}

// ---------- Rule 10: Case sensitivity & Unicode ----------

// L5 rule 10: case-colliding paths (including parent directories) are refused on case-insensitive volumes.
#[test]
fn case_collisions_are_refused_on_case_insensitive_volumes() {
    let root = test_dir("w39-root");
    let data = test_dir("w39-data");
    let src_dir = test_dir("w39-src");

    let (s0, nh0) = write_src(&src_dir, "s0", b"readme");
    let (s1, nh1) = write_src(&src_dir, "s1", b"a");
    let (s2, nh2) = write_src(&src_dir, "s2", b"b");
    let dummy = blob_id_bytes(b"old");

    let w_ic = Writer::with_test_tuning(fast_tuning(Some(true)), TestHooks::default());
    let w_cs = Writer::with_test_tuning(fast_tuning(Some(false)), TestHooks::default());

    // Pair 1: Readme.md vs README.md
    let req1 = mk_req("wb_w39_1", &root, vec![mk_add("Readme.md", s0.clone(), nh0.clone()), mk_delete("README.md", dummy.clone())]);
    let out1 = w_ic.apply(&data, &req1).unwrap();
    assert!(matches!(out1, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));

    let out1_cs = w_cs.apply(&data, &mk_req("wb_w39_1_cs", &root, req1.changes.clone())).unwrap();
    assert!(!matches!(out1_cs, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));

    // Pair 2: Dir/a vs dir/b (parent directory case collision)
    let mut req2 = mk_req("wb_w39_2", &root, vec![mk_add("Dir/a", s1, nh1), mk_add("dir/b", s2, nh2)]);
    req2.new_dirs.insert("Dir".into());
    req2.new_dirs.insert("dir".into());
    let out2 = w_ic.apply(&data, &req2).unwrap();
    assert!(matches!(out2, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));

    let mut req2_cs = req2.clone();
    req2_cs.id = "wb_w39_2_cs".into();
    let out2_cs = w_cs.apply(&data, &req2_cs).unwrap();
    assert!(!matches!(out2_cs, Outcome::Refused(ref rs) if rs.iter().any(|r| matches!(r.reason, RefusalReason::CaseCollision(_)))));
}

// L5 rule 10: volume case-sensitivity detection matches the host OS default.
#[test]
fn volume_case_detection_matches_the_platform() {
    let dir = test_dir("w40-case");
    #[cfg(target_os = "windows")]
    assert!(volume_ignores_case(&dir));
    #[cfg(target_os = "macos")]
    assert!(volume_ignores_case(&dir));
    #[cfg(target_os = "linux")]
    assert!(!volume_ignores_case(&dir));
}

// L5 rule 10: filenames are written verbatim without Unicode normalization or case folding.
#[test]
fn names_are_written_exactly_as_given() {
    let root = test_dir("w41-root");
    let data = test_dir("w41-data");
    let src_dir = test_dir("w41-src");

    let nfd = "e\u{0301}.txt";
    let nfc = "caf\u{00e9}.txt";
    let (s0, nh0) = write_src(&src_dir, "s0", b"nfd-bytes");
    let (s1, nh1) = write_src(&src_dir, "s1", b"nfc-bytes");

    let req = mk_req("wb_w41", &root, vec![mk_add(nfd, s0, nh0), mk_add(nfc, s1, nh1)]);
    assert!(matches!(plain_writer().apply(&data, &req).unwrap(), Outcome::Applied(_)));

    let names: BTreeSet<String> = fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    let expected: BTreeSet<String> = [nfd.to_string(), nfc.to_string()].into_iter().collect();
    assert_eq!(names, expected);
    assert_eq!(fs::read(root.join(nfd)).unwrap(), b"nfd-bytes");
    assert_eq!(fs::read(root.join(nfc)).unwrap(), b"nfc-bytes");
}

// ---------- Rule 11: Deterministic crash-injection matrix ----------

// L5 rule 11: exhaustive crash-point matrix across n=1..=3 ops and user edits preserves invariants.
// Five tests, so that they can run side by side: as one it took a quarter of an hour on macOS, where every
// sync reaches the disk. Each case is in one of them, with the number and the bytes it had in the one.
const CRASH_CASES: usize = 1541;
const CRASH_CASES_OF_PART: [usize; 5] = [272, 426, 155, 307, 381];

matrix_in_parts!(crash_matrix, CRASH_CASES, CRASH_CASES_OF_PART;
    0 every_crash_point_of_one_or_two_changes_leaves_each_file_old_or_new_and_keeps_user_edits,
    1 every_crash_point_of_three_changes_from_an_added_file_leaves_each_file_old_or_new_and_keeps_user_edits,
    2 every_crash_point_of_a_changed_then_an_added_file_and_one_more_leaves_each_file_old_or_new_and_keeps_user_edits,
    3 every_crash_point_of_a_changed_then_another_old_file_and_one_more_leaves_each_file_old_or_new_and_keeps_user_edits,
    4 every_crash_point_of_three_changes_from_a_deleted_file_leaves_each_file_old_or_new_and_keeps_user_edits,
);

/// Part 0 has the cases of one and two changes, the others those of three, by the kind of the first; those that
/// begin with a changed file, the most, are two parts, by the kind of the second.
fn crash_matrix(part: usize) {
    let started = Instant::now();
    let mut cases = CasesOfPart::default();
    let mut lcg: u64 = 0x5eed_cafe_1234_5678;
    let mut next_bytes = |len: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            out.push((lcg >> 33) as u8);
        }
        out
    };

    #[derive(Clone, Copy, Debug)]
    enum UserAction {
        None,
        PostCrashWrite(usize),
        BeforePlaceCreate(usize),
    }

    let kinds_all = [OpKind::Add, OpKind::Modify, OpKind::Delete];
    let mut combo_id: usize = 0;

    for n in 1..=3usize {
        let total_kind_combos = 3usize.pow(n as u32);
        for kc in 0..total_kind_combos {
            let mut kinds = Vec::with_capacity(n);
            let mut tmp_kc = kc;
            for _ in 0..n {
                kinds.push(kinds_all[tmp_kc % 3]);
                tmp_kc /= 3;
            }

            let mut crash_points: Vec<Option<CrashPoint>> = vec![None, Some(CrashPoint::AfterJournal), Some(CrashPoint::BeforeFinish)];
            for (k, kind) in kinds.iter().enumerate() {
                if matches!(kind, OpKind::Add | OpKind::Modify) {
                    crash_points.push(Some(CrashPoint::AfterStaged(k)));
                    crash_points.push(Some(CrashPoint::AfterPlaced(k)));
                }
                if matches!(kind, OpKind::Modify | OpKind::Delete) {
                    crash_points.push(Some(CrashPoint::AfterMovedAside(k)));
                }
                crash_points.push(Some(CrashPoint::AfterOp(k)));
            }

            for cp in crash_points {
                let mut actions = vec![UserAction::None];
                if cp.is_some() {
                    for j in 0..n {
                        actions.push(UserAction::PostCrashWrite(j));
                    }
                } else {
                    for (j, &kind_j) in kinds.iter().enumerate() {
                        if matches!(kind_j, OpKind::Add | OpKind::Modify) {
                            actions.push(UserAction::BeforePlaceCreate(j));
                        }
                    }
                }

                for action in actions {
                    combo_id += 1;
                    let part_of_case = match (n, kinds[0]) {
                        (1 | 2, _) => 0,
                        (_, OpKind::Add) => 1,
                        (_, OpKind::Modify) if kinds[1] == OpKind::Add => 2,
                        (_, OpKind::Modify) => 3,
                        _ => 4,
                    };
                    if !cases.is_own(&format!("{kinds:?} {cp:?} {action:?}"), part == part_of_case) {
                        // The case of another part: only its bytes are drawn.
                        for (k, kind) in kinds.iter().enumerate() {
                            match kind {
                                OpKind::Add => drop(next_bytes(17 + k)),
                                OpKind::Modify => drop((next_bytes(19 + k), next_bytes(23 + k))),
                                OpKind::Delete => drop(next_bytes(29 + k)),
                                OpKind::Chmod => unreachable!(),
                            }
                        }
                        continue;
                    }
                    let root = test_dir(&format!("w42-r-{combo_id}"));
                    let data = test_dir(&format!("w42-d-{combo_id}"));
                    let src_dir = test_dir(&format!("w42-s-{combo_id}"));

                    // Unrelated file that must never change.
                    write_file(&root, "untouched.txt", b"stay-put");

                    let mut changes = Vec::with_capacity(n);
                    let mut new_dirs = BTreeSet::new();
                    let mut old_hashes: Vec<Option<String>> = Vec::with_capacity(n);
                    let mut new_hashes: Vec<Option<String>> = Vec::with_capacity(n);
                    let mut paths: Vec<String> = Vec::with_capacity(n);

                    for (k, &kind) in kinds.iter().enumerate() {
                        let in_new_dir = kind == OpKind::Add && (k + kc) % 2 == 0;
                        let rel = if in_new_dir {
                            let d = format!("nd{k}");
                            new_dirs.insert(d.clone());
                            format!("{d}/f{k}.bin")
                        } else {
                            format!("f{k}.bin")
                        };
                        paths.push(rel.clone());

                        match kind {
                            OpKind::Add => {
                                let nb = next_bytes(17 + k);
                                let (sp, nh) = write_src(&src_dir, &format!("src_{k}"), &nb);
                                old_hashes.push(None);
                                new_hashes.push(Some(nh.clone()));
                                changes.push(mk_add(&rel, sp, nh));
                            }
                            OpKind::Modify => {
                                let ob = next_bytes(19 + k);
                                let oh = write_file(&root, &rel, &ob);
                                let nb = next_bytes(23 + k);
                                let (sp, nh) = write_src(&src_dir, &format!("src_{k}"), &nb);
                                old_hashes.push(Some(oh.clone()));
                                new_hashes.push(Some(nh.clone()));
                                changes.push(mk_modify(&rel, oh, sp, nh));
                            }
                            OpKind::Delete => {
                                let ob = next_bytes(29 + k);
                                let oh = write_file(&root, &rel, &ob);
                                old_hashes.push(Some(oh.clone()));
                                new_hashes.push(None);
                                changes.push(mk_delete(&rel, oh));
                            }
                            OpKind::Chmod => unreachable!(),
                        }
                    }

                    let mut req = mk_req(&format!("wb_{combo_id}"), &root, changes);
                    req.new_dirs = new_dirs.clone();

                    let mut hooks = TestHooks { crash: cp, ..Default::default() };
                    let mut user_edited: Option<(usize, Vec<u8>)> = None;

                    if let UserAction::BeforePlaceCreate(j) = action {
                        let payload = format!("user-{j}").into_bytes();
                        let payload_c = payload.clone();
                        user_edited = Some((j, payload));
                        hooks.before_place = Some(Arc::new(move |k, t| {
                            if k == j {
                                if let Some(parent) = t.parent() {
                                    let _ = fs::create_dir_all(parent);
                                }
                                fs::write(t, &payload_c).unwrap();
                            }
                        }));
                    }

                    let apply_res = writer(hooks).apply(&data, &req);
                    if cp.is_some() {
                        assert!(matches!(apply_res, Err(WritebackError::InjectedCrash(_))), "combo {combo_id}: expected crash");
                    } else {
                        assert!(apply_res.is_ok(), "combo {combo_id}: unexpected err {apply_res:?}");
                    }

                    let mut moved_aside_user_edit = false;
                    if let UserAction::PostCrashWrite(j) = action {
                        let payload = format!("user-{j}").into_bytes();
                        let target = root.join(&paths[j]);
                        if let Some(parent) = target.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        if cp == Some(CrashPoint::AfterMovedAside(j)) {
                            moved_aside_user_edit = true;
                        }
                        fs::write(&target, &payload).unwrap();
                        user_edited = Some((j, payload));
                    }

                    forget();
                    let came = plain_writer().recover(&data);
                    // Only what is printed when the case goes wrong; whether it does is decided as ever.
                    let seen = || evidence(started.elapsed(), &data, &[&data, &root]).text;
                    let case = format!("combo {combo_id}: {kinds:?} {cp:?} {action:?}");
                    let recs = came.unwrap_or_else(|error| panic!("{case}: the recovery failed: {error:?}\n{}", seen()));
                    if recs.iter().any(|rec| !rec.not_restored.is_empty()) {
                        eprintln!("{case}: not ended: {recs:?}\n{}", seen());
                    }

                    // Check invariants.
                    assert_no_tmp(&root);
                    assert_eq!(fs::read(root.join("untouched.txt")).unwrap(), b"stay-put", "combo {combo_id}: unrelated file changed");

                    let j = journal::read(&data.join(format!("wb_{combo_id}"))).unwrap();
                    assert!(
                        matches!(j.state, JournalState::Applied | JournalState::RolledBack | JournalState::Recovered),
                        "combo {combo_id}: journal not in final state: {:?}",
                        j.state
                    );

                    let mut saw_new = false;
                    let mut saw_old = false;

                    for k in 0..n {
                        let target = root.join(&paths[k]);
                        if let Some((uj, ref ubytes)) = user_edited
                            && k == uj
                        {
                            if moved_aside_user_edit {
                                let in_target = fs::read(&target).ok().as_deref() == Some(ubytes.as_slice());
                                let in_rescued = recs.iter().flat_map(|r| r.rescued.iter()).any(|rel| {
                                    fs::read(data.join(format!("wb_{combo_id}")).join(rel)).ok().as_deref() == Some(ubytes.as_slice())
                                });
                                assert!(in_target || in_rescued, "combo {combo_id}: user edit lost on moved-aside op {uj}");
                            } else {
                                assert_eq!(
                                    fs::read(&target).ok().as_deref(),
                                    Some(ubytes.as_slice()),
                                    "combo {combo_id}: user edit on op {uj} not preserved"
                                );
                            }
                            continue;
                        }

                        let cur = blob_id_file(&target).unwrap();
                        let is_old = cur == old_hashes[k];
                        let is_new = cur == new_hashes[k];
                        assert!(is_old || is_new, "combo {combo_id} op {k}: neither old nor new: cur={cur:?}");
                        if is_new && !is_old {
                            saw_new = true;
                        }
                        if is_old && !is_new {
                            saw_old = true;
                        }
                    }

                    assert!(!(saw_new && saw_old), "combo {combo_id}: mixed old and new states across ops");
                }
            }
        }
    }

    cases.assert_count(CRASH_CASES, CRASH_CASES_OF_PART[part]);
    eprintln!("W42 crash-injection matrix, part {part}: {} combinations passed in {:.2?}", cases.own, started.elapsed());
}

// L5 rule 11: Writer::new() carries no test hooks; non-test builds exclude crash injection entirely.
#[test]
fn crash_injection_is_test_only() {
    let w = Writer::new();
    assert!(w.hooks.crash.is_none());
    assert!(w.hooks.before_move_aside.is_none());
    assert!(w.hooks.before_verify.is_none());
    assert!(w.hooks.before_place.is_none());
    assert!(w.hooks.fail_attempt.is_none());
    assert!(!w.hooks.no_hard_links);
    assert!(w.hooks.rename == TestRename::Real && w.hooks.no_hard_links_for.is_none());
}
