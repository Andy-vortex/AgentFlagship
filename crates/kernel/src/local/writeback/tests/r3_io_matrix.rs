//! L5-R3 IO-error / busy / unsupported / recover-failure matrices (sampled by default; full matrices ignored).
use super::*;
use crate::local::journal::{self, JournalState, blob_id_bytes, blob_id_file};
use crate::util::test_dir;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const IO_MATRIX_SAMPLE_SEED: u64 = 0x4C35_5233_10F4_0002;

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn hash_of(p: &Path) -> Option<String> {
    blob_id_file(p).ok().flatten()
}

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

fn snap_opt(p: &Path) -> BTreeMap<String, Vec<u8>> {
    if p.exists() { snapshot(p) } else { BTreeMap::new() }
}

#[derive(Clone, Copy, Debug)]
enum Scen {
    None,
    MoveAsideWrite(usize),
    PlaceCreate(usize),
    VerifyAppend(usize),
    /// The user saves over the target while it is being written (no hard links only).
    DuringPlace(usize),
}

fn scen_kind_tag(s: Scen) -> &'static str {
    match s {
        Scen::None => "None",
        Scen::MoveAsideWrite(_) => "MoveAsideWrite",
        Scen::PlaceCreate(_) => "PlaceCreate",
        Scen::VerifyAppend(_) => "VerifyAppend",
        Scen::DuringPlace(_) => "DuringPlace",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fail {
    Once,
    Persist,
    PersistBusy,
    PersistUnsupported,
}

fn fail_kind_tag(f: Fail) -> &'static str {
    match f {
        Fail::Once => "Once",
        Fail::Persist => "Persist",
        Fail::PersistBusy => "PersistBusy",
        Fail::PersistUnsupported => "PersistUnsupported",
    }
}

#[derive(Clone, Copy, Debug)]
struct FailSpec {
    op: usize,
    from: u32,
    mode: Fail,
}

fn fail_hook(spec: FailSpec, fired: Arc<AtomicBool>) -> FailAttemptHook {
    let n = Arc::new(AtomicU32::new(0));
    Arc::new(move |k, _attempt| {
        if k != spec.op {
            return None;
        }
        let i = n.fetch_add(1, Ordering::SeqCst);
        let hit = if spec.mode == Fail::Once { i == spec.from } else { i >= spec.from };
        if !hit {
            return None;
        }
        fired.store(true, Ordering::SeqCst);
        Some(match spec.mode {
            Fail::Once => io::Error::other("injected once"),
            Fail::Persist => io::Error::other("injected persistent"),
            Fail::PersistBusy => busy_error(),
            Fail::PersistUnsupported => io::Error::new(io::ErrorKind::Unsupported, "injected unsupported"),
        })
    })
}

struct Fixture {
    root: crate::util::TestDir,
    data: crate::util::TestDir,
    _src: crate::util::TestDir,
    req: Request,
    kinds: Vec<OpKind>,
    paths: Vec<String>,
    old: Vec<Option<String>>,
    new: Vec<Option<String>>,
    old_m: Vec<u8>,
}

fn fixture(tag: &str) -> Fixture {
    let root = test_dir(&format!("x2-r-{tag}"));
    let data = test_dir(&format!("x2-d-{tag}"));
    let src = test_dir(&format!("x2-s-{tag}"));
    write_file(&root, "u.txt", b"untouched");
    let ha = write_file(&root, "a.txt", format!("old-a-{tag}").as_bytes());
    let hc = write_file(&root, "c.txt", format!("old-c-{tag}").as_bytes());
    let old_m = format!("old-m-{tag}").into_bytes();
    let hm = write_file(&root, "m.sh", &old_m);
    let he = write_file(&root, "e.txt", format!("old-e-{tag}").as_bytes());
    let (sa, na) = write_src(&src, "sa", format!("new-a-{tag}").as_bytes());
    let (sd, nd) = write_src(&src, "sd", format!("new-d-{tag}").as_bytes());
    let (se, ne) = write_src(&src, "se", format!("new-e-{tag}").as_bytes());
    let (sf, nf) = write_src(&src, "sf", format!("new-f-{tag}").as_bytes());
    let changes = vec![
        mk_modify("a.txt", ha.clone(), sa, na.clone()),
        mk_delete("c.txt", hc.clone()),
        mk_add("nd/d.txt", sd, nd.clone()),
        mk_chmod("m.sh", hm.clone(), MODE_FILE, MODE_EXEC),
        mk_modify("e.txt", he.clone(), se, ne.clone()),
        mk_add("f.txt", sf, nf.clone()),
    ];
    let mut req = mk_req(&format!("x{tag}"), &root, changes);
    req.new_dirs = ["nd".to_string()].into_iter().collect();
    Fixture {
        root,
        data,
        _src: src,
        req,
        kinds: vec![OpKind::Modify, OpKind::Delete, OpKind::Add, OpKind::Chmod, OpKind::Modify, OpKind::Add],
        paths: ["a.txt", "c.txt", "nd/d.txt", "m.sh", "e.txt", "f.txt"].iter().map(|s| s.to_string()).collect(),
        old: vec![Some(ha), Some(hc), None, Some(hm.clone()), Some(he), None],
        new: vec![Some(na), None, Some(nd), Some(hm), Some(ne), Some(nf)],
        old_m,
    }
}

fn crash_points(vol: Vol, n: usize) -> Vec<CrashPoint> {
    let mut v = vec![CrashPoint::AfterProbeLinked(0), CrashPoint::AfterJournal, CrashPoint::BeforeFinish];
    for k in 0..n {
        v.extend([
            CrashPoint::AfterStaged(k),
            CrashPoint::AfterMovedAside(k),
            CrashPoint::AfterPlaced(k),
            CrashPoint::InRevert(k),
            CrashPoint::AfterOp(k),
            CrashPoint::InRollbackAfter(k),
        ]);
        v.extend(vol.own_crash_points(k));
    }
    v
}

fn crash_kind_tag(cp: CrashPoint) -> &'static str {
    match cp {
        CrashPoint::AfterProbeLinked(_) => "AfterProbeLinked",
        CrashPoint::AfterJournal => "AfterJournal",
        CrashPoint::AfterStaged(_) => "AfterStaged",
        CrashPoint::AfterMovedAside(_) => "AfterMovedAside",
        CrashPoint::AfterPlaced(_) => "AfterPlaced",
        CrashPoint::InRevert(_) => "InRevert",
        CrashPoint::AfterOp(_) => "AfterOp",
        CrashPoint::BeforeFinish => "BeforeFinish",
        CrashPoint::InRollbackAfter(_) => "InRollbackAfter",
        CrashPoint::AfterClaimed(_) => "AfterClaimed",
        CrashPoint::AfterHalfWritten(_) => "AfterHalfWritten",
        CrashPoint::AfterWritten(_) => "AfterWritten",
        CrashPoint::InUnclaim(_) => "InUnclaim",
    }
}

type WriteLog = Arc<Mutex<Vec<(usize, Vec<u8>)>>>;

fn scen_hooks(hooks: &mut TestHooks, scen: Scen, tag: &str, writes: &WriteLog) {
    match scen {
        Scen::None => {}
        Scen::MoveAsideWrite(j) => {
            let w = Arc::clone(writes);
            let fired = Arc::new(AtomicBool::new(false));
            let bytes = format!("user-ma-{tag}").into_bytes();
            hooks.before_move_aside = Some(Arc::new(move |k, t: &Path| {
                if k == j && !fired.swap(true, Ordering::SeqCst) {
                    fs::write(t, &bytes).unwrap();
                    w.lock().unwrap().push((j, bytes.clone()));
                }
            }));
        }
        Scen::PlaceCreate(j) => {
            let w = Arc::clone(writes);
            let fired = Arc::new(AtomicBool::new(false));
            let bytes = format!("user-pl-{tag}").into_bytes();
            hooks.before_place = Some(Arc::new(move |k, t: &Path| {
                if k == j && !t.exists() && !fired.swap(true, Ordering::SeqCst) {
                    fs::write(t, &bytes).unwrap();
                    w.lock().unwrap().push((j, bytes.clone()));
                }
            }));
        }
        Scen::DuringPlace(j) => hooks.during_place = Some(during_place_hook(j, format!("user-dp-{tag}").into_bytes(), writes)),
        Scen::VerifyAppend(j) => {
            let w = Arc::clone(writes);
            let fired = Arc::new(AtomicBool::new(false));
            hooks.before_verify = Some(Arc::new(move |k, o: &Path| {
                if k == j && !fired.swap(true, Ordering::SeqCst) {
                    let mut b = fs::read(o).unwrap();
                    b.extend_from_slice(b"-late");
                    fs::write(o, &b).unwrap();
                    w.lock().unwrap().push((j, b));
                }
            }));
        }
    }
}

/// `Scen::DuringPlace`: at the second piece, when half of the file is there.
fn during_place_hook(j: usize, bytes: Vec<u8>, writes: &WriteLog) -> PathHook {
    let w = Arc::clone(writes);
    let calls = Arc::new(AtomicU32::new(0));
    Arc::new(move |k, t: &Path| {
        if k == j && calls.fetch_add(1, Ordering::SeqCst) == 1 {
            let saved = fs::write(t, &bytes);
            // Windows does not let anybody write to it before it is complete.
            assert_eq!(saved.is_ok(), cfg!(unix), "{saved:?}");
            if saved.is_ok() {
                w.lock().unwrap().push((j, bytes.clone()));
            }
        }
    })
}

fn last_writes(fx: &Fixture, writes: &[(usize, Vec<u8>)]) -> Vec<Option<Vec<u8>>> {
    let mut last: Vec<Option<Vec<u8>>> = vec![None; fx.paths.len()];
    for (j, b) in writes {
        last[*j] = Some(b.clone());
    }
    last
}

fn has_open_claim(fx: &Fixture, k: usize) -> bool {
    journal::read(&fx.data.join(&fx.req.id)).is_ok_and(|j| !is_final(j.state) && j.ops[k].claim.is_some())
}

/// Classify untouched ops: returns (k, 'O'|'N'|'-'|'P') ; '-' = target absent where old/new both exist,
/// 'P' = a copy cut short, which only an open claim in the journal excuses.
fn classes(fx: &Fixture, last: &[Option<Vec<u8>>], tag: &str) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    for (k, kind) in fx.kinds.iter().enumerate() {
        if last[k].is_some() {
            continue;
        }
        let t = join_rel(&fx.root, &fx.paths[k]);
        let h = hash_of(&t);
        let c = match kind {
            OpKind::Chmod => {
                let got = fs::read(&t).ok();
                assert!(got.is_none() || got.as_deref() == Some(fx.old_m.as_slice()), "[{tag}] chmod changed content");
                if got.is_none() {
                    out.push((k, '-'));
                }
                continue;
            }
            _ if h == fx.new[k] => 'N',
            _ if h == fx.old[k] => 'O',
            _ if h.is_none() => '-',
            _ if has_open_claim(fx, k) => 'P',
            _ => panic!("[{tag}] op {k} target is neither old nor new nor a user write: {h:?}"),
        };
        out.push((k, c));
    }
    out
}

/// Invariants right after `apply` returned (no crash), before any recover.
/// Enforces L5-R3 Item 2 / Ruling A: non-final journal MUST return `Err(WritebackError::Unfinished)`
/// listing every path not at old content; final journal MUST NOT return `Unfinished`.
fn check_after_apply(fx: &Fixture, res: &Result<Outcome, WritebackError>, writes: &WriteLog, tag: &str) {
    let jdir = fx.data.join(&fx.req.id);
    let writes = writes.lock().unwrap().clone();
    let last = last_writes(fx, &writes);
    let mut everywhere = BTreeSet::new();
    hashes_under(&fx.root, &mut everywhere);
    hashes_under(&jdir.join("rescued"), &mut everywhere);
    for (j, b) in &writes {
        assert!(everywhere.contains(&blob_id_bytes(b)), "[{tag}] after apply: user content of op {j} lost; res={res:?}");
    }
    let cls = classes(fx, &last, tag);
    let Ok(j) = journal::read(&jdir) else {
        assert!(matches!(res, Ok(Outcome::Refused(_)) | Ok(Outcome::Conflicts(_))), "[{tag}] no journal but res={res:?}");
        return;
    };
    match res {
        Ok(Outcome::Applied(_)) => {
            assert_eq!(j.state, JournalState::Applied, "[{tag}]");
            assert!(cls.iter().all(|c| c.1 == 'N'), "[{tag}] Applied but not all new: {cls:?}");
            assert_no_tmp(&fx.root);
        }
        _ if is_final(j.state) => {
            assert!(
                !matches!(res, Err(WritebackError::Unfinished { .. })),
                "[{tag}] final journal {:?} returned Unfinished: {res:?}",
                j.state
            );
            assert!(cls.iter().all(|c| c.1 == 'O'), "[{tag}] final {:?} but not all old: {cls:?}; res={res:?}", j.state);
            assert_no_tmp(&fx.root);
            if let Ok(Outcome::Busy { not_restored, .. }) = res {
                assert!(not_restored.is_empty(), "[{tag}] final journal but not_restored={not_restored:?}");
            }
        }
        _ => {
            let not_old: Vec<String> = cls.iter().filter(|c| c.1 != 'O').map(|c| fx.paths[c.0].clone()).collect();
            match res {
                Err(WritebackError::Unfinished { not_restored, .. }) => {
                    assert!(!not_restored.is_empty(), "[{tag}] journal {:?} unfinished but Unfinished.not_restored empty", j.state);
                    for p in &not_old {
                        assert!(not_restored.contains(p), "[{tag}] {p} not old and not listed in not_restored {not_restored:?}");
                    }
                }
                other => {
                    panic!("[{tag}] unfinished journal {:?} must return Err(Unfinished), got {other:?}; not-old={not_old:?}", j.state);
                }
            }
        }
    }
}

/// Full end invariants (after a clean recover).
fn check_final(fx: &Fixture, writes: &WriteLog, tag: &str) {
    let jdir = fx.data.join(&fx.req.id);
    if jdir.exists() {
        let j = journal::read(&jdir).unwrap();
        assert!(is_final(j.state), "[{tag}] journal not final: {:?}", j.state);
    }
    assert_no_tmp(&fx.root);
    assert_eq!(fs::read(fx.root.join("u.txt")).unwrap(), b"untouched", "[{tag}] unrelated file changed");
    let writes = writes.lock().unwrap().clone();
    let mut everywhere = BTreeSet::new();
    hashes_under(&fx.root, &mut everywhere);
    hashes_under(&jdir.join("rescued"), &mut everywhere);
    for (j, b) in &writes {
        assert!(everywhere.contains(&blob_id_bytes(b)), "[{tag}] user content of op {j} ({:?}) lost", String::from_utf8_lossy(b));
    }
    let last = last_writes(fx, &writes);
    for (j, lb) in last.iter().enumerate() {
        if let Some(lb) = lb {
            let got = fs::read(join_rel(&fx.root, &fx.paths[j])).ok();
            assert_eq!(got.as_deref(), Some(lb.as_slice()), "[{tag}] last user write to op {j} not at its target");
        }
    }
    let cls = classes(fx, &last, tag);
    assert!(cls.iter().all(|c| c.1 != '-' && c.1 != 'P'), "[{tag}] a target vanished or is half written: {cls:?}");
    let first = cls.first().map(|x| x.1);
    assert!(cls.iter().all(|x| Some(x.1) == first), "[{tag}] mixed old/new among untouched ops: {cls:?}");
    if first == Some('O') && last[2].is_none() {
        assert!(!fx.root.join("nd").exists(), "[{tag}] created dir left after restore");
    }
}

type SnapPair = (BTreeMap<String, Vec<u8>>, BTreeMap<String, Vec<u8>>);

fn state_of(fx: &Fixture) -> SnapPair {
    let jdir = fx.data.join(&fx.req.id);
    (snapshot(&fx.root), snap_opt(&jdir.join("rescued")))
}

/// Returns false if the combination is a duplicate (an injected failure or crash never fired).
fn run_combo(vol: Vol, tag: &str, scen: Scen, crash: Option<CrashPoint>, apply_fail: Option<FailSpec>, rec_fail: Option<FailSpec>) -> bool {
    let fx = fixture(tag);
    let writes: WriteLog = Arc::new(Mutex::new(Vec::new()));
    let mut hooks = TestHooks { crash, ..vol.hooks() };
    scen_hooks(&mut hooks, scen, tag, &writes);
    let a_fired = Arc::new(AtomicBool::new(false));
    if let Some(spec) = apply_fail {
        hooks.fail_attempt = Some(fail_hook(spec, Arc::clone(&a_fired)));
    }
    let res = writer(hooks).apply(&fx.data, &fx.req);
    if apply_fail.is_some() && !a_fired.load(Ordering::SeqCst) {
        return false;
    }
    let crashed = matches!(res, Err(WritebackError::InjectedCrash(_)));
    if crash.is_some() && !crashed {
        return false;
    }
    if !crashed {
        check_after_apply(&fx, &res, &writes, tag);
    }

    if let Some(spec) = rec_fail {
        let mut prev: Option<(String, SnapPair)> = None;
        for round in 0..3 {
            let fired = Arc::new(AtomicBool::new(false));
            let w = Writer::with_test_tuning(
                fast_tuning(None),
                TestHooks { fail_attempt: Some(fail_hook(spec, Arc::clone(&fired))), ..Default::default() },
            );
            let r = w.recover(&fx.data);
            if round == 0 && !fired.load(Ordering::SeqCst) {
                return false;
            }
            let shown = match &r {
                Ok(v) => format!("{:?}", v.iter().map(|x| (x.forward, x.not_restored.clone())).collect::<Vec<_>>()),
                Err(e) => format!("Err({})", format!("{e:?}").split('{').next().unwrap_or("")),
            };
            let jdir = fx.data.join(&fx.req.id);
            let mut everywhere = BTreeSet::new();
            hashes_under(&fx.root, &mut everywhere);
            hashes_under(&jdir.join("rescued"), &mut everywhere);
            for (j, b) in writes.lock().unwrap().iter() {
                assert!(everywhere.contains(&blob_id_bytes(b)), "[{tag}] failing recover round {round}: user content of op {j} lost");
            }
            if let Ok(j) = journal::read(&jdir) {
                let last = last_writes(&fx, &writes.lock().unwrap());
                let cls = classes(&fx, &last, tag);
                if is_final(j.state) {
                    assert_no_tmp(&fx.root);
                    let first = cls.first().map(|x| x.1);
                    assert!(
                        cls.iter().all(|x| Some(x.1) == first && x.1 != '-' && x.1 != 'P'),
                        "[{tag}] failing recover left final {:?} but {cls:?}",
                        j.state
                    );
                } else if let Ok(v) = &r {
                    let nr: Vec<String> = v.iter().flat_map(|x| x.not_restored.clone()).collect();
                    for c in cls.iter().filter(|c| c.1 == '-' || c.1 == 'P') {
                        assert!(nr.contains(&fx.paths[c.0]), "[{tag}] {} vanished but not listed: {nr:?}", fx.paths[c.0]);
                    }
                }
            }
            let st = state_of(&fx);
            if spec.mode != Fail::Once && spec.from == 0 && round >= 1 {
                if let Some((ps, pst)) = &prev
                    && round == 2
                {
                    assert_eq!(ps, &shown, "[{tag}] recover under the same failure not idempotent (result)");
                    assert_eq!(pst, &st, "[{tag}] recover under the same failure not idempotent (folder)");
                }
                prev = Some((shown, st));
            }
        }
    }

    let recs = plain_writer().recover(&fx.data);
    assert!(recs.is_ok(), "[{tag}] clean recover failed: {recs:?}");
    let s1 = state_of(&fx);
    for i in 0..2 {
        let again = plain_writer().recover(&fx.data).unwrap();
        assert!(again.is_empty(), "[{tag}] recover #{} not idempotent: {again:?}", i + 2);
        assert_eq!(state_of(&fx), s1, "[{tag}] folder changed on recover #{}", i + 2);
    }
    check_final(&fx, &writes, tag);
    true
}

const SCENS: [Scen; 7] = [
    Scen::None,
    Scen::MoveAsideWrite(0),
    Scen::MoveAsideWrite(1),
    Scen::PlaceCreate(0),
    Scen::PlaceCreate(2),
    Scen::VerifyAppend(0),
    Scen::VerifyAppend(1),
];

fn io_matrix(vol: Vol, mode: Fail, name: &str, scens: &[Scen]) {
    for (si, &scen) in scens.iter().enumerate() {
        for op in 0..6 {
            for from in 0..24u32 {
                let tag = format!("{name}{si}o{op}f{from}");
                if !run_combo(vol, &tag, scen, None, Some(FailSpec { op, from, mode }), None) {
                    break;
                }
            }
        }
    }
}

fn recover_fail_matrix(vol: Vol, mode: Fail, name: &str) {
    for (si, &scen) in [Scen::None, Scen::MoveAsideWrite(0), Scen::VerifyAppend(1)].iter().enumerate() {
        for (ci, cp) in crash_points(vol, 6).into_iter().enumerate() {
            for op in 0..6 {
                for from in 0..10u32 {
                    let tag = format!("{name}{si}c{ci}o{op}f{from}");
                    if !run_combo(vol, &tag, scen, Some(cp), None, Some(FailSpec { op, from, mode })) {
                        break;
                    }
                }
            }
        }
    }
}

fn two_fail_hook(a: FailSpec, b: FailSpec, fa: Arc<AtomicBool>, fb: Arc<AtomicBool>) -> FailAttemptHook {
    let ha = fail_hook(a, fa);
    let hb = fail_hook(b, fb);
    Arc::new(move |k, att| ha(k, att).or_else(|| hb(k, att)))
}

fn run_two(vol: Vol, tag: &str, scen: Scen, a: FailSpec, b: FailSpec) -> bool {
    let fx = fixture(tag);
    let writes: WriteLog = Arc::new(Mutex::new(Vec::new()));
    let mut hooks = vol.hooks();
    scen_hooks(&mut hooks, scen, tag, &writes);
    let fa = Arc::new(AtomicBool::new(false));
    let fb = Arc::new(AtomicBool::new(false));
    hooks.fail_attempt = Some(two_fail_hook(a, b, Arc::clone(&fa), Arc::clone(&fb)));
    let res = writer(hooks).apply(&fx.data, &fx.req);
    if !fa.load(Ordering::SeqCst) || !fb.load(Ordering::SeqCst) {
        return false;
    }
    check_after_apply(&fx, &res, &writes, tag);
    let recs = plain_writer().recover(&fx.data);
    assert!(recs.is_ok(), "[{tag}] clean recover failed: {recs:?}");
    let s1 = state_of(&fx);
    for i in 0..2 {
        assert!(plain_writer().recover(&fx.data).unwrap().is_empty(), "[{tag}] recover #{} not idempotent", i + 2);
        assert_eq!(state_of(&fx), s1);
    }
    check_final(&fx, &writes, tag);
    true
}

// ======================= Default sampled IO & recover-fail matrices (Ruling B) =======================

/// Deterministically sampled IO-error / busy / unsupported / recover-fail suite.
/// Guarantees coverage of every crash point kind, every user-action hook kind, every op kind,
/// every fault mode, and catches N13 (removing first-pass rollback normalization) plus Items 1 & 2.
fn crash_op_index(cp: CrashPoint) -> Option<usize> {
    match cp {
        CrashPoint::AfterStaged(i)
        | CrashPoint::AfterMovedAside(i)
        | CrashPoint::AfterPlaced(i)
        | CrashPoint::InRevert(i)
        | CrashPoint::AfterOp(i)
        | CrashPoint::AfterClaimed(i)
        | CrashPoint::AfterHalfWritten(i)
        | CrashPoint::AfterWritten(i)
        | CrashPoint::InUnclaim(i)
        | CrashPoint::InRollbackAfter(i) => Some(i),
        CrashPoint::AfterProbeLinked(_) | CrashPoint::AfterJournal | CrashPoint::BeforeFinish => None,
    }
}

fn op_kind_tag(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Add => "Add",
        OpKind::Modify => "Modify",
        OpKind::Delete => "Delete",
        OpKind::Chmod => "Chmod",
    }
}

#[test]
fn x2_io_and_recover_matrices_sampled() {
    io_and_recover_matrices_sampled(Vol::Links, "");
}

/// The same faults, plus a user saving into a half-written file, without hard links.
#[test]
fn x2_io_and_recover_matrices_sampled_without_hard_links() {
    io_and_recover_matrices_sampled(Vol::NoLinks, "x");
}

fn io_and_recover_matrices_sampled(vol: Vol, x: &str) {
    let mut rng = SplitMix64::new(IO_MATRIX_SAMPLE_SEED);
    let mut seen_cp = BTreeSet::new();
    let mut seen_scen = BTreeSet::new();
    let mut seen_fault = BTreeSet::new();
    let mut seen_io_kinds = BTreeSet::new();
    let mut seen_crash_kinds = BTreeSet::new();
    let fx_probe = fixture(&format!("{x}iocov"));

    // 1. Sampled apply-time IO matrices (io_once, io_persist, busy_persist, unsupported_persist).
    // Include deterministic coverage across all 7 scenarios and all 4 fault modes, plus op 0/1/2/4
    // from 0..4 so N13 (rollback first-pass normalization) and Item 2 (Unfinished) are always hit.
    // Note: Chmod (op 3) has no injectable IO because `exec_chmod` does not go through `retry_io`.
    let scens: Vec<Scen> = match vol {
        Vol::Links => SCENS.to_vec(),
        Vol::NoLinks => SCENS.into_iter().chain([Scen::DuringPlace(0), Scen::DuringPlace(2)]).collect(),
    };
    // One placement has more steps there: create, two or more pieces, sync, and undoing them.
    let last_from = if vol == Vol::NoLinks { 9u32 } else { 5 };
    let io_modes = [
        (Fail::Once, "sio1", &scens[..]),
        (Fail::Persist, "siop", &scens[..]),
        (Fail::PersistBusy, "sbsp", &scens[..]),
        (Fail::PersistUnsupported, "susp", &[Scen::None, Scen::MoveAsideWrite(0), Scen::VerifyAppend(0)][..]),
    ];
    for (mode, name, scens) in io_modes {
        for (si, &scen) in scens.iter().enumerate() {
            for op in [0usize, 1, 2, 4] {
                for from in 0..last_from {
                    // Always run critical fault points (from <= 2 on op 0/1/4), sample the rest.
                    let must_run = from <= 2 && matches!(op, 0 | 1 | 4) && si <= 2;
                    if !must_run && !rng.next_u64().is_multiple_of(3) {
                        continue;
                    }
                    let tag = format!("{x}{name}{si}o{op}f{from}");
                    if run_combo(vol, &tag, scen, None, Some(FailSpec { op, from, mode }), None) {
                        seen_scen.insert(scen_kind_tag(scen));
                        seen_fault.insert(fail_kind_tag(mode));
                        seen_io_kinds.insert(op_kind_tag(fx_probe.kinds[op]));
                    }
                }
            }
        }
    }

    // 2. Sampled recover-failure combinations across every CrashPoint kind, every OpKind, and Fail mode.
    // Ops in fixture: 0=Modify, 1=Delete, 2=Add, 3=Chmod, 4=Modify, 5=Add.
    let mut rep_cps = vec![
        CrashPoint::AfterProbeLinked(0),
        CrashPoint::AfterJournal,
        CrashPoint::AfterStaged(0),
        CrashPoint::AfterMovedAside(0),
        CrashPoint::AfterPlaced(0),
        CrashPoint::InRevert(0),
        CrashPoint::AfterOp(0),
        CrashPoint::AfterOp(1),
        CrashPoint::AfterOp(2),
        CrashPoint::AfterOp(3),
        CrashPoint::BeforeFinish,
        CrashPoint::InRollbackAfter(0),
    ];
    // Modify, Add, and (after the user's save) putting a file back.
    rep_cps.extend([0usize, 2].into_iter().flat_map(|k| vol.own_crash_points(k)));
    for (ci, &cp) in rep_cps.iter().enumerate() {
        let scen = match cp {
            CrashPoint::InRollbackAfter(_) => Scen::MoveAsideWrite(1),
            CrashPoint::InRevert(_) | CrashPoint::AfterMovedAside(_) => Scen::MoveAsideWrite(0),
            _ => Scen::None,
        };
        // First ensure the crash point itself triggers cleanly with a recover pass.
        if run_combo(vol, &format!("{x}srcp{ci}"), scen, Some(cp), None, None) {
            seen_cp.insert(crash_kind_tag(cp));
            seen_scen.insert(scen_kind_tag(scen));
            if let Some(op_idx) = crash_op_index(cp) {
                seen_crash_kinds.insert(op_kind_tag(fx_probe.kinds[op_idx]));
            }
        }
        // Inject recover failures at op 0 (from 0..=1) across Once / Persist / PersistBusy.
        for (mi, mode) in [Fail::Once, Fail::Persist, Fail::PersistBusy].iter().enumerate() {
            for from in 0..=1u32 {
                let tag = format!("{x}srf{ci}m{mi}f{from}");
                if run_combo(vol, &tag, scen, Some(cp), None, Some(FailSpec { op: 0, from, mode: *mode })) {
                    seen_cp.insert(crash_kind_tag(cp));
                    seen_fault.insert(fail_kind_tag(*mode));
                    if let Some(op_idx) = crash_op_index(cp) {
                        seen_crash_kinds.insert(op_kind_tag(fx_probe.kinds[op_idx]));
                    }
                }
            }
        }
    }

    // Coverage guard 1: every crash point kind hit at least once.
    for expected in [
        "AfterProbeLinked",
        "AfterJournal",
        "AfterStaged",
        "AfterMovedAside",
        "AfterPlaced",
        "InRevert",
        "AfterOp",
        "BeforeFinish",
        "InRollbackAfter",
    ] {
        assert!(seen_cp.contains(expected), "sampled IO/recover matrix missed crash point {expected}; seen={seen_cp:?}");
    }
    if vol == Vol::NoLinks {
        for expected in ["AfterClaimed", "AfterHalfWritten", "AfterWritten"] {
            assert!(seen_cp.contains(expected), "sampled IO/recover matrix missed crash point {expected}; seen={seen_cp:?}");
        }
        assert!(seen_scen.contains("DuringPlace"), "seen={seen_scen:?}");
    }
    // Coverage guard 2: every user-action hook kind hit at least once.
    for expected in ["None", "MoveAsideWrite", "PlaceCreate", "VerifyAppend"] {
        assert!(seen_scen.contains(expected), "sampled IO/recover matrix missed user hook {expected}; seen={seen_scen:?}");
    }
    // Coverage guard 3: every injectable operation kind hit by IO injection (Chmod has no injectable IO
    // because `exec_chmod` does not go through `retry_io`), and all four operation kinds hit by crashes.
    for expected in ["Add", "Modify", "Delete"] {
        assert!(seen_io_kinds.contains(expected), "sampled IO matrix missed injected IO op kind {expected}; seen={seen_io_kinds:?}");
    }
    for expected in ["Add", "Modify", "Delete", "Chmod"] {
        assert!(seen_crash_kinds.contains(expected), "sampled recover matrix missed crashed op kind {expected}; seen={seen_crash_kinds:?}");
    }
    // Coverage guard 4: every injected fault type hit at least once.
    for expected in ["Once", "Persist", "PersistBusy", "PersistUnsupported"] {
        assert!(seen_fault.contains(expected), "sampled IO/recover matrix missed fault type {expected}; seen={seen_fault:?}");
    }
}

// ======================= Full matrices (ignored by default; run by hand) =======================

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_io_once_matrix() {
    io_matrix(Vol::Links, Fail::Once, "io1", &SCENS);
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_io_persist_matrix() {
    io_matrix(Vol::Links, Fail::Persist, "iop", &SCENS);
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_busy_persist_matrix() {
    io_matrix(Vol::Links, Fail::PersistBusy, "bsp", &SCENS);
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_unsupported_persist_matrix() {
    io_matrix(Vol::Links, Fail::PersistUnsupported, "usp", &[Scen::None, Scen::MoveAsideWrite(0), Scen::VerifyAppend(0)]);
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_two_failures_matrix() {
    two_failures_matrix(Vol::Links, "tw");
}

fn two_failures_matrix(vol: Vol, name: &str) {
    for (si, &scen) in [Scen::None, Scen::MoveAsideWrite(0), Scen::VerifyAppend(4)].iter().enumerate() {
        for k in 0..6usize {
            for ca in 0..4u32 {
                for j in 0..6usize {
                    if j == k {
                        continue;
                    }
                    for mode in [Fail::Persist, Fail::PersistBusy] {
                        for cb in 0..8u32 {
                            let tag = format!("{name}{si}k{k}a{ca}j{j}m{}b{cb}", mode as u8);
                            let _ = run_two(
                                vol,
                                &tag,
                                scen,
                                FailSpec { op: k, from: ca, mode: Fail::Once },
                                FailSpec { op: j, from: cb, mode },
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_recover_io_persist_matrix() {
    recover_fail_matrix(Vol::Links, Fail::Persist, "rp");
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_recover_busy_persist_matrix() {
    recover_fail_matrix(Vol::Links, Fail::PersistBusy, "rb");
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_recover_io_once_matrix() {
    recover_fail_matrix(Vol::Links, Fail::Once, "ro");
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_io_matrices_without_hard_links() {
    let scens: Vec<Scen> = SCENS.into_iter().chain([Scen::DuringPlace(0), Scen::DuringPlace(2)]).collect();
    io_matrix(Vol::NoLinks, Fail::Once, "xio1", &scens);
    io_matrix(Vol::NoLinks, Fail::Persist, "xiop", &scens);
    io_matrix(Vol::NoLinks, Fail::PersistBusy, "xbsp", &scens);
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_two_failures_matrix_without_hard_links() {
    two_failures_matrix(Vol::NoLinks, "xtw");
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::r3_io_matrix:: -- --ignored"]
fn x2_recover_matrices_without_hard_links() {
    recover_fail_matrix(Vol::NoLinks, Fail::Persist, "xrp");
    recover_fail_matrix(Vol::NoLinks, Fail::PersistBusy, "xrb");
    recover_fail_matrix(Vol::NoLinks, Fail::Once, "xro");
}
