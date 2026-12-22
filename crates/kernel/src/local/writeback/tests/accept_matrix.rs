//! Exhaustive crash recovery matrix from L5 acceptance review (plain and move-aside-write).
use super::*;
use crate::local::journal::{self, JournalState, blob_id_bytes, blob_id_file};
use crate::util::test_dir;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

#[derive(Clone, Copy, Debug)]
enum Scen {
    None,
    MoveAsideWrite(usize),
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
    let root = test_dir(&format!("accm-r-{tag}"));
    let data = test_dir(&format!("accm-d-{tag}"));
    let src = test_dir(&format!("accm-s-{tag}"));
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
    let mut req = mk_req(&format!("m{tag}"), &root, changes);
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
    let mut v = vec![CrashPoint::AfterJournal, CrashPoint::BeforeFinish];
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

type WriteLog = Arc<Mutex<Vec<(usize, Vec<u8>)>>>;

/// One combination. `post` = after the crash the user writes "post-…" to the target of op j.
/// `crash2` = the first recover itself crashes at that point; a final clean recover follows.
fn run_combo(vol: Vol, tag: &str, scen: Scen, crash: Option<CrashPoint>, post: Option<usize>, crash2: Option<CrashPoint>) -> bool {
    let fx = fixture(tag);
    let root: &Path = &fx.root;
    let data: &Path = &fx.data;
    let writes: WriteLog = Arc::new(Mutex::new(Vec::new()));
    let mut hooks = TestHooks { crash, ..vol.hooks() };
    match scen {
        Scen::None => {}
        Scen::MoveAsideWrite(j) => {
            let w = Arc::clone(&writes);
            let fired = Arc::new(AtomicBool::new(false));
            let bytes = format!("user-ma-{tag}").into_bytes();
            hooks.before_move_aside = Some(Arc::new(move |k, t: &Path| {
                if k == j && !fired.swap(true, Ordering::SeqCst) {
                    fs::write(t, &bytes).unwrap();
                    w.lock().unwrap().push((j, bytes.clone()));
                }
            }));
        }
    }
    let res = writer(hooks).apply(data, &fx.req);
    let crashed = matches!(res, Err(WritebackError::InjectedCrash(_)));
    if !crashed && (post.is_some() || crash2.is_some()) {
        return false;
    }
    assert!(res.is_ok() || crashed, "[{tag}] unexpected apply result {res:?}");

    if let Some(j) = post {
        let t = join_rel(root, &fx.paths[j]);
        if let Some(p) = t.parent() {
            fs::create_dir_all(p).unwrap();
        }
        let bytes = format!("post-{tag}").into_bytes();
        if fs::symlink_metadata(&t).map(|m| m.is_file()).unwrap_or(true) {
            if let Ok(cur) = fs::read(&t) {
                writes.lock().unwrap().retain(|(k, b)| !(*k == j && *b == cur));
            }
            let _ = fs::remove_file(&t);
            fs::write(&t, &bytes).unwrap();
            writes.lock().unwrap().push((j, bytes));
        }
    }
    if let Some(c2) = crash2 {
        let r2 = Writer::with_test_tuning(fast_tuning(None), TestHooks { crash: Some(c2), ..Default::default() }).recover(data);
        assert!(r2.is_ok() || matches!(r2, Err(WritebackError::InjectedCrash(_))), "[{tag}] first recover: {r2:?}");
    }
    let recs = plain_writer().recover(data);
    assert!(recs.is_ok(), "[{tag}] final recover failed: {recs:?}");
    let again = plain_writer().recover(data).unwrap();
    assert!(again.is_empty(), "[{tag}] recover not idempotent: {again:?}");

    let jdir = data.join(&fx.req.id);
    if jdir.exists() {
        let j = journal::read(&jdir).unwrap();
        assert!(is_final(j.state), "[{tag}] journal not final: {:?}", j.state);
    }
    assert_no_tmp(root);
    assert_eq!(fs::read(root.join("u.txt")).unwrap(), b"untouched", "[{tag}] unrelated file changed");

    let writes = writes.lock().unwrap().clone();
    let mut everywhere = BTreeSet::new();
    hashes_under(root, &mut everywhere);
    hashes_under(&jdir.join("rescued"), &mut everywhere);
    for (j, b) in &writes {
        assert!(everywhere.contains(&blob_id_bytes(b)), "[{tag}] user content of op {j} ({:?}) lost", String::from_utf8_lossy(b));
    }
    let mut last: Vec<Option<Vec<u8>>> = vec![None; fx.paths.len()];
    for (j, b) in &writes {
        last[*j] = Some(b.clone());
    }
    for (j, lb) in last.iter().enumerate() {
        if let Some(lb) = lb {
            let got = fs::read(join_rel(root, &fx.paths[j])).ok();
            assert_eq!(got.as_deref(), Some(lb.as_slice()), "[{tag}] last user write to op {j} not at its target");
        }
    }
    let mut classes = Vec::new();
    for (k, kind) in fx.kinds.iter().enumerate() {
        if last[k].is_some() {
            continue;
        }
        let t = join_rel(root, &fx.paths[k]);
        let h = hash_of(&t);
        let c = match kind {
            OpKind::Chmod => {
                assert_eq!(fs::read(&t).unwrap(), fx.old_m, "[{tag}] chmod changed content");
                continue;
            }
            _ if h == fx.new[k] => 'N',
            _ if h == fx.old[k] => 'O',
            _ => panic!("[{tag}] op {k} target is neither old nor new nor a user write: {h:?}"),
        };
        classes.push((k, c));
    }
    let first = classes.first().map(|x| x.1);
    assert!(classes.iter().all(|x| Some(x.1) == first), "[{tag}] mixed old/new among untouched ops: {classes:?}");
    if first == Some('O') && last[2].is_none() {
        assert!(!root.join("nd").exists(), "[{tag}] created dir left after restore");
    }
    true
}

fn run_matrix(vol: Vol, scens: &[Scen], name: &str) {
    let n = 6;
    for (si, &scen) in scens.iter().enumerate() {
        let mut cps: Vec<Option<CrashPoint>> = vec![None];
        cps.extend(crash_points(vol, n).into_iter().map(Some));
        for (ci, &cp) in cps.iter().enumerate() {
            let tag = format!("{name}{si}c{ci}");
            if !run_combo(vol, &tag, scen, cp, None, None) {
                continue;
            }
            if cp.is_none() {
                continue;
            }
            for j in 0..n {
                run_combo(vol, &format!("{tag}p{j}"), scen, cp, Some(j), None);
            }
            for (c2i, c2) in crash_points(vol, n).into_iter().enumerate() {
                run_combo(vol, &format!("{tag}x{c2i}"), scen, cp, None, Some(c2));
            }
        }
    }
}

const MATRIX_SAMPLE_SEED: u64 = 0x4C35_5233_A5C1_0001;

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

    fn pick_index(&mut self, len: usize) -> usize {
        (self.next_u64() as usize) % len
    }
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

fn scen_tag(s: Scen) -> &'static str {
    match s {
        Scen::None => "None",
        Scen::MoveAsideWrite(0) => "MoveAsideWrite(0)",
        Scen::MoveAsideWrite(1) => "MoveAsideWrite(1)",
        Scen::MoveAsideWrite(_) => "MoveAsideWrite(4)",
    }
}

#[derive(Default)]
struct SampledCoverage {
    cp: BTreeSet<&'static str>,
    scen: BTreeSet<&'static str>,
    fault: BTreeSet<&'static str>,
    crash_kinds: BTreeSet<&'static str>,
}

fn run_matrix_sampled(vol: Vol, scens: &[Scen], name: &str, rng: &mut SplitMix64, fx_kinds: &[OpKind], cov: &mut SampledCoverage) -> usize {
    let n = 6;
    let all_c2 = crash_points(vol, n);
    let mut ran = 0usize;
    for (si, &scen) in scens.iter().enumerate() {
        let mut cps: Vec<Option<CrashPoint>> = vec![None];
        cps.extend(crash_points(vol, n).into_iter().map(Some));
        for (ci, &cp) in cps.iter().enumerate() {
            let tag = format!("{name}s{si}c{ci}");
            if !run_combo(vol, &tag, scen, cp, None, None) {
                continue;
            }
            ran += 1;
            cov.scen.insert(scen_tag(scen));
            let Some(cp_val) = cp else {
                continue;
            };
            cov.cp.insert(crash_kind_tag(cp_val));
            if let Some(op_idx) = crash_op_index(cp_val) {
                cov.crash_kinds.insert(op_kind_tag(fx_kinds[op_idx]));
            }
            cov.fault.insert("crash");

            // Deterministically sample 1 post-crash user write and 1 double-crash recovery point.
            let j = rng.pick_index(n);
            if run_combo(vol, &format!("{tag}p{j}"), scen, cp, Some(j), None) {
                ran += 1;
                cov.fault.insert("post_write");
            }
            let c2i = rng.pick_index(all_c2.len());
            if run_combo(vol, &format!("{tag}x{c2i}"), scen, cp, None, Some(all_c2[c2i])) {
                ran += 1;
                cov.fault.insert("recover_crash");
                if let Some(op_idx) = crash_op_index(all_c2[c2i]) {
                    cov.crash_kinds.insert(op_kind_tag(fx_kinds[op_idx]));
                }
            }
        }
    }
    ran
}

#[test]
fn acc_matrix_sampled() {
    matrix_sampled(Vol::Links, "");
}

/// The same matrix, and its own crash points, on a volume without hard links.
#[test]
fn acc_matrix_sampled_without_hard_links() {
    matrix_sampled(Vol::NoLinks, "x");
}

fn matrix_sampled(vol: Vol, x: &str) {
    let mut rng = SplitMix64::new(MATRIX_SAMPLE_SEED);
    let mut cov = SampledCoverage::default();
    let fx_probe = fixture("cov");

    let plain_count = run_matrix_sampled(vol, &[Scen::None], &format!("{x}pl"), &mut rng, &fx_probe.kinds, &mut cov);
    let ma_count = run_matrix_sampled(
        vol,
        &[Scen::MoveAsideWrite(0), Scen::MoveAsideWrite(1), Scen::MoveAsideWrite(4)],
        &format!("{x}ma"),
        &mut rng,
        &fx_probe.kinds,
        &mut cov,
    );
    assert!(plain_count > 0 && ma_count > 0);

    // Coverage guard 1: every crash point variant in crash_points() hit at least once.
    for expected in
        ["AfterJournal", "BeforeFinish", "AfterStaged", "AfterMovedAside", "AfterPlaced", "InRevert", "AfterOp", "InRollbackAfter"]
    {
        assert!(cov.cp.contains(expected), "sampled matrix missed crash point {expected}; seen={:?}", cov.cp);
    }
    if vol == Vol::NoLinks {
        // `InUnclaim` needs a first interruption: see the second crash below and `exclusive.rs`.
        for expected in ["AfterClaimed", "AfterHalfWritten", "AfterWritten"] {
            assert!(cov.cp.contains(expected), "sampled matrix missed crash point {expected}; seen={:?}", cov.cp);
        }
    }
    // Coverage guard 2: every user-action scenario hit at least once.
    for expected in ["None", "MoveAsideWrite(0)", "MoveAsideWrite(1)", "MoveAsideWrite(4)"] {
        assert!(cov.scen.contains(expected), "sampled matrix missed scenario {expected}; seen={:?}", cov.scen);
    }
    // Coverage guard 3: every operation kind actually hit by a crash in the sampled run.
    for expected in ["Add", "Modify", "Delete", "Chmod"] {
        assert!(cov.crash_kinds.contains(expected), "sampled matrix missed crashed op kind {expected}; seen={:?}", cov.crash_kinds);
    }
    // Coverage guard 4: every fault class in this matrix covered.
    for expected in ["crash", "post_write", "recover_crash"] {
        assert!(cov.fault.contains(expected), "sampled matrix missed fault type {expected}; seen={:?}", cov.fault);
    }
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::accept_matrix:: -- --ignored"]
fn acc_matrix_plain() {
    run_matrix(Vol::Links, &[Scen::None], "pl");
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::accept_matrix:: -- --ignored"]
fn acc_matrix_move_aside_write() {
    run_matrix(Vol::Links, &[Scen::MoveAsideWrite(0), Scen::MoveAsideWrite(1), Scen::MoveAsideWrite(4)], "ma");
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::accept_matrix:: -- --ignored"]
fn acc_matrix_plain_without_hard_links() {
    run_matrix(Vol::NoLinks, &[Scen::None], "xpl");
}

#[test]
#[ignore = "full matrix; run by hand: cargo test --locked -p agentflagship-kernel --bins local::writeback::tests::accept_matrix:: -- --ignored"]
fn acc_matrix_move_aside_write_without_hard_links() {
    run_matrix(Vol::NoLinks, &[Scen::MoveAsideWrite(0), Scen::MoveAsideWrite(1), Scen::MoveAsideWrite(4)], "xma");
}
