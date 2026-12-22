//! L5-R3 targeted regression tests (Items 1, 3, 4) and tampered-journal test suite (Item 5).
use super::*;
use crate::local::journal::{self, Journal, JournalState, blob_id_bytes};
use crate::util::test_dir;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

fn hashes_under(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        if m.is_dir() {
            hashes_under(&p, out);
        } else if m.is_file()
            && let Ok(b) = fs::read(&p)
        {
            out.insert(blob_id_bytes(&b));
        }
    }
}

fn is_final(s: JournalState) -> bool {
    matches!(s, JournalState::Applied | JournalState::RolledBack | JournalState::Recovered)
}

// ======================= Item 1: recover N1 remove(O) failure =======================

#[test]
fn recover_n1_old_remove_failure_stays_non_final_and_reports_not_restored() {
    let root = test_dir("r3-n1-rm-r");
    let data = test_dir("r3-n1-rm-d");
    let src = test_dir("r3-n1-rm-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r3_n1_rm", &root, vec![mk_modify("a.txt", h0, s0, n0)]);

    let crash = writer(TestHooks {
        crash: Some(CrashPoint::AfterMovedAside(0)),
        before_move_aside: Some(Arc::new(|k, t: &Path| {
            if k == 0 {
                fs::write(t, b"user-version").unwrap();
            }
        })),
        ..Default::default()
    })
    .apply(&data, &req);
    assert!(matches!(crash, Err(WritebackError::InjectedCrash(CrashPoint::AfterMovedAside(0)))));

    let j_before = journal::read(&data.join("r3_n1_rm")).unwrap();
    let old_name = j_before.ops[0].old.clone();

    // During recover, op 0 call 0 = hard_link(O, T) succeeds; call 1 = remove_file(O) fails once.
    let calls = Arc::new(AtomicU32::new(0));
    let c = Arc::clone(&calls);
    let recs = writer(TestHooks {
        fail_attempt: Some(Arc::new(move |k, _attempt| {
            if k == 0 && c.fetch_add(1, Ordering::SeqCst) == 1 {
                return Some(io::Error::other("injected remove(O) failure"));
            }
            None
        })),
        ..Default::default()
    })
    .recover(&data)
    .unwrap();
    assert_eq!(recs.len(), 1);
    let j_mid = journal::read(&data.join("r3_n1_rm")).unwrap();
    assert!(!is_final(j_mid.state), "journal must not be final when remove(O) failed: {:?}", j_mid.state);
    assert!(recs[0].not_restored.contains(&"a.txt".to_string()), "not_restored must include a.txt: {:?}", recs[0]);
    assert!(
        !recs[0].tmp_removed.iter().any(|p| p.ends_with(&old_name)),
        "tmp_removed must not claim {old_name} was removed: {:?}",
        recs[0].tmp_removed
    );
    assert!(root.join(&old_name).exists(), "O should still be present until next recover");

    // Clean recover finishes and cleans up O via same_file branch.
    let recs2 = plain_writer().recover(&data).unwrap();
    assert_eq!(recs2.len(), 1);
    let j_end = journal::read(&data.join("r3_n1_rm")).unwrap();
    assert_eq!(j_end.state, JournalState::Recovered);
    assert_no_tmp(&root);
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"user-version");
}

// ======================= Item 4: probe hard_link AlreadyExists =======================

#[test]
fn probe_link_already_exists_keeps_existing_file_and_cleans_src() {
    let root = test_dir("r3-probe-ae-r");
    let data = test_dir("r3-probe-ae-d");
    let src = test_dir("r3-probe-ae-s");
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let req = mk_req("r3_probe_ae", &root, vec![mk_modify("a.txt", h0, s0, n0)]);

    let created_dst = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let dst_slot = Arc::clone(&created_dst);
    let fired = Arc::new(AtomicBool::new(false));
    let f = Arc::clone(&fired);
    let hooks = TestHooks {
        before_probe_link: Some(Arc::new(move |_dir, dst_path: &Path| {
            if !f.swap(true, Ordering::SeqCst) {
                fs::write(dst_path, b"someone").unwrap();
                *dst_slot.lock().unwrap() = Some(dst_path.to_path_buf());
            }
        })),
        ..Default::default()
    };

    let res = writer(hooks).apply(&data, &req);
    assert!(fired.load(Ordering::SeqCst), "before_probe_link hook must fire");
    assert!(matches!(res, Err(WritebackError::Io { .. })), "expected Io error, got {res:?}");

    let dst_path = created_dst.lock().unwrap().clone().expect("dst path captured");
    assert_eq!(fs::read(&dst_path).unwrap(), b"someone", "pre-existing file at probe dst must not be deleted");
    assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old0", "user file must be unchanged");

    // No probe src (or any other .agentoffice-* file besides dst_path) should remain.
    let mut stray = Vec::new();
    for entry in fs::read_dir(&*root).unwrap() {
        let p = entry.unwrap().path();
        if p == dst_path {
            continue;
        }
        let name = p.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
        if name.starts_with(TMP_PREFIX) {
            stray.push(p);
        }
    }
    assert!(stray.is_empty(), "probe src was not cleaned up: {stray:?}");
}

// ======================= Items 3 & 5: tampered journals =======================

fn tamper_case(label: &str, f: impl FnOnce(&mut Journal, &Path)) -> (Result<Vec<Recovered>, WritebackError>, bool) {
    let root = test_dir(&format!("x2t-r-{label}"));
    let outside = test_dir(&format!("x2t-o-{label}"));
    let data = test_dir(&format!("x2t-d-{label}"));
    let src = test_dir(&format!("x2t-s-{label}"));
    write_file(&outside, "victim.txt", b"victim");
    write_file(&outside, "a.txt", b"outside-a");
    fs::create_dir_all(outside.join("emptyvictim")).unwrap();
    write_file(&root, "precious.docx", b"precious");
    fs::create_dir_all(root.join("emptykeep")).unwrap();
    let h0 = write_file(&root, "a.txt", b"old0");
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let id = format!("x2t_{}", label.replace('-', "_"));
    let req = mk_req(&id, &root, vec![mk_modify("a.txt", h0, s0, n0)]);
    let r = writer(TestHooks { crash: Some(CrashPoint::AfterMovedAside(0)), ..Default::default() }).apply(&data, &req);
    assert!(matches!(r, Err(WritebackError::InjectedCrash(_))));
    let jdir = data.join(&id);
    let mut j = journal::read(&jdir).unwrap();
    f(&mut j, &outside);
    journal::write(&jdir, &j).unwrap();
    let before_root = snapshot(&root);
    let before_out = snapshot(&outside);
    let res = plain_writer().recover(&data);
    let untouched = snapshot(&root) == before_root && snapshot(&outside) == before_out;
    let mut all = BTreeSet::new();
    hashes_under(&root, &mut all);
    hashes_under(&jdir, &mut all);
    assert!(all.contains(&blob_id_bytes(b"old0")), "[{label}] original lost");
    assert_eq!(fs::read(root.join("precious.docx")).unwrap(), b"precious", "[{label}]");
    assert_eq!(fs::read(outside.join("victim.txt")).unwrap(), b"victim", "[{label}]");
    (res, untouched)
}

fn expect_refused(label: &str, f: impl FnOnce(&mut Journal, &Path)) {
    let (res, untouched) = tamper_case(label, f);
    assert!(matches!(res, Err(WritebackError::Journal(_))), "[{label}] expected Journal error, got {res:?}");
    assert!(untouched, "[{label}] user folder or outside folder changed");
}

#[test]
fn x2_tampered_tmp_is_user_file() {
    expect_refused("tmp-user", |j, _| j.ops[0].tmp = "precious.docx".into());
}

#[test]
fn x2_tampered_tmp_wrong_hex_length() {
    expect_refused("tmp-short", |j, _| j.ops[0].tmp = ".agentoffice-0123456789abcdef.tmp".into());
}

#[test]
fn x2_tampered_old_uppercase_hex() {
    expect_refused("old-upper", |j, _| {
        j.ops[0].old = j.ops[0].old.to_ascii_uppercase().replace(".AGENTOFFICE-", ".agentoffice-").replace(".OLD", ".old");
    });
}

#[test]
fn x2_tampered_old_uppercase_prefix() {
    expect_refused("old-prefix", |j, _| j.ops[0].old = j.ops[0].old.replace(".agentoffice-", ".AgentOffice-"));
}

#[test]
fn x2_tampered_rtmp_with_dir() {
    expect_refused("rtmp-dir", |j, _| j.ops[0].rtmp = format!("../{}", j.ops[0].rtmp));
}

#[test]
fn x2_tampered_path_dotdot_outside() {
    expect_refused("path-out", |j, o| {
        j.ops[0].path = format!("../{}/victim.txt", o.file_name().unwrap().to_string_lossy());
    });
}

#[test]
fn x2_tampered_path_inner_dotdot() {
    expect_refused("path-inner", |j, _| j.ops[0].path = "x/../a.txt".into());
}

#[test]
fn x2_tampered_path_absolute() {
    expect_refused("path-abs", |j, o| j.ops[0].path = o.join("victim.txt").to_string_lossy().into_owned());
}

#[test]
fn x2_tampered_path_ads() {
    expect_refused("path-ads", |j, _| j.ops[0].path = "a.txt:x".into());
}

#[test]
fn x2_tampered_path_reserved() {
    expect_refused("path-con", |j, _| j.ops[0].path = "con.txt".into());
}

#[test]
fn x2_tampered_path_backslash() {
    expect_refused("path-bs", |j, _| j.ops[0].path = "x\\..\\a.txt".into());
}

#[test]
fn x2_tampered_probe_src_user_file() {
    expect_refused("probe-src", |j, _| {
        j.probes = vec![journal::JournalProbe {
            dir: String::new(),
            src: "precious.docx".into(),
            dst: ".agentoffice-0123456789abcdef0123456789abcdef.tmp".into(),
        }];
    });
}

#[test]
fn x2_tampered_probe_dir_outside() {
    expect_refused("probe-dir", |j, o| {
        j.probes = vec![journal::JournalProbe {
            dir: format!("../{}", o.file_name().unwrap().to_string_lossy()),
            src: ".agentoffice-0123456789abcdef0123456789abcdef.tmp".into(),
            dst: ".agentoffice-fedcba9876543210fedcba9876543210.tmp".into(),
        }];
    });
}

// Item 3: created_dirs, planned_dirs, pre, post, and req.prune_dirs validation.

#[test]
fn x2_tampered_created_dirs_outside_is_refused() {
    expect_refused("cdirs", |j, o| {
        j.created_dirs = vec![format!("../{}/emptyvictim", o.file_name().unwrap().to_string_lossy()), "emptykeep".into()];
        j.state = JournalState::RollingBack;
    });
}

#[test]
fn x2_tampered_pre_traversal_is_refused() {
    expect_refused("pre-trav", |j, _| j.ops[0].pre = Some("../../x".into()));
}

#[test]
fn x2_tampered_post_absolute_is_refused() {
    expect_refused("post-abs", |j, o| j.ops[0].post = Some(o.join("victim.txt").to_string_lossy().into_owned()));
}

#[test]
fn x2_tampered_planned_dirs_dotdot_is_refused() {
    expect_refused("pdirs-dd", |j, o| {
        j.planned_dirs = vec![format!("../{}/emptyvictim", o.file_name().unwrap().to_string_lossy())];
    });
}

#[test]
fn request_unsafe_prune_dirs_is_refused() {
    let root = test_dir("r3-prune-r");
    let outside = test_dir("r3-prune-o");
    let data = test_dir("r3-prune-d");
    let src = test_dir("r3-prune-s");
    fs::create_dir_all(outside.join("emptyvictim")).unwrap();
    let (s0, n0) = write_src(&src, "s0", b"new0");
    let mut req = mk_req("r3_prune", &root, vec![mk_add("a.txt", s0, n0)]);
    let bad_dir = format!("../{}/emptyvictim", outside.file_name().unwrap().to_string_lossy());
    req.prune_dirs = vec![bad_dir.clone()];
    let before_root = snapshot(&root);
    let before_out = snapshot(&outside);

    let out = plain_writer().apply(&data, &req).unwrap();
    assert_eq!(out, Outcome::Refused(vec![Refusal { path: bad_dir, reason: RefusalReason::UnsafePath }]));
    assert_eq!(snapshot(&root), before_root);
    assert_eq!(snapshot(&outside), before_out);
    assert!(!data.join("r3_prune").exists());
}
