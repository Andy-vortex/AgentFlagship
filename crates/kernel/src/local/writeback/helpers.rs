use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::local::journal::{
    Back, Direction, JOURNAL_FILE, Journal, JournalOp, JournalState, OpKind, OpStatus, Phase, Traits, blob_id_file, is_absent, sync_dir,
    sync_file,
};
use crate::local::names;
use crate::orchestrator::git_run;
use crate::{fsutil, util, workspace_files};

#[cfg(unix)]
use super::MODE_EXEC;
use super::{RefusalReason, TMP_PREFIX, TargetClass, WritebackError};

/// Detect whether the volume containing `root` is case-insensitive.
/// Nothing under the name in the other case means it is not; any other error defaults to `true`
/// (the safer direction).
pub(crate) fn volume_ignores_case(root: &Path) -> bool {
    let real = git_run::realpath(root).unwrap_or_else(|_| root.to_path_buf());
    let comps: Vec<Component<'_>> = real.components().collect();
    let Some(idx) = comps.iter().rposition(|c| match c {
        Component::Normal(os) => os.to_string_lossy().chars().any(|ch| ch.is_ascii_alphabetic()),
        _ => false,
    }) else {
        return true;
    };

    let mut orig = PathBuf::new();
    let mut flipped = PathBuf::new();
    for (i, comp) in comps.iter().enumerate() {
        if i < idx {
            orig.push(comp.as_os_str());
            flipped.push(comp.as_os_str());
        } else if i == idx {
            let s = comp.as_os_str().to_string_lossy();
            let swapped: String = s
                .chars()
                .map(|ch| {
                    if ch.is_ascii_lowercase() {
                        ch.to_ascii_uppercase()
                    } else if ch.is_ascii_uppercase() {
                        ch.to_ascii_lowercase()
                    } else {
                        ch
                    }
                })
                .collect();
            orig.push(comp.as_os_str());
            flipped.push(swapped);
            break;
        }
    }
    match same_file::is_same_file(&orig, &flipped) {
        Ok(same) => same,
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

pub(super) fn io_err(context: &str, error: io::Error) -> WritebackError {
    WritebackError::Io { context: context.to_string(), error, at: None }
}

/// Copied from `crates/kernel/src/workspace_files.rs:146-148` (`has_prefix`).
fn has_prefix(rel: &str) -> bool {
    matches!(Path::new(rel).components().next(), Some(Component::Prefix(_)))
}

/// Copied from `crates/kernel/src/secret.rs:32-49` (`links_unsupported`).
pub(super) fn links_unsupported(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    let Some(code) = error.raw_os_error() else { return false };
    #[cfg(windows)]
    let codes = [1, 50];
    #[cfg(unix)]
    let codes = {
        use nix::errno::Errno;
        [Errno::EPERM as i32, Errno::ENOTSUP as i32, Errno::EOPNOTSUPP as i32, Errno::ENOSYS as i32]
    };
    #[cfg(not(any(windows, unix)))]
    let codes: [i32; 0] = [];
    codes.contains(&code)
}

pub(super) fn is_busy_error(error: &io::Error) -> bool {
    let Some(code) = error.raw_os_error() else { return false };
    #[cfg(windows)]
    {
        matches!(code, 32 | 33 | 5)
    }
    #[cfg(unix)]
    {
        use nix::errno::Errno;
        code == Errno::EBUSY as i32 || code == Errno::ETXTBSY as i32
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = code;
        false
    }
}

/// Another program has the file open, or the user has no right to it.
pub(crate) fn is_in_the_way(error: &io::Error) -> bool {
    is_busy_error(error) || error.kind() == io::ErrorKind::PermissionDenied
}

/// The number of `error`, if that is what it is.
pub(super) fn in_the_way(error: &io::Error) -> Option<i32> {
    error.raw_os_error().filter(|_| is_in_the_way(error))
}

/// `error`, if it is one of the disk: nobody can make way for that.
pub(super) fn of_the_disk(error: io::Error) -> Option<io::Error> {
    if is_in_the_way(&error) { None } else { Some(error) }
}

/// Another program keeps a part of a file, which can be opened, from being read. Unix has no such locks.
pub(super) fn is_locked(error: &io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(33)
}

pub(super) fn is_hard_linked(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() > 1
    }
    #[cfg(not(unix))]
    {
        // Windows std does not expose `number_of_links` on stable Rust (unstable `windows_by_handle`).
        // Accepted per L5 plan ruling P4: skip hard-link check on Windows.
        let _ = meta;
        false
    }
}

/// What new content in place of this file keeps of it: its permission bits, or on Windows whether it is hidden,
/// a system file, or read-only. Not the bits set-uid, set-gid and sticky: the system takes the first two off a
/// file that is written in, too, and what a member wrote is not to run with somebody else's rights.
pub(super) fn marks(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & (READ_ONLY | HIDDEN | SYSTEM)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = meta;
        0
    }
}

#[cfg(windows)]
pub(super) const READ_ONLY: u32 = 0x1;
#[cfg(windows)]
pub(super) const HIDDEN: u32 = 0x2;
#[cfg(windows)]
pub(super) const SYSTEM: u32 = 0x4;

/// The marks of a file with those of `now`, once it can be run or not (`target_mode`, as Git has it; `None`: the member
/// left that alone, and it is as the user has it, whatever the copy knew of it). One that can be
/// run by somebody already keeps its bits as they are. One that becomes a program can be run by those who can read
/// it: `0o600` gets to `0o700` and `0o640` to `0o750`, as `chmod +x` under a mask that keeps out the same people, and
/// nobody gets a right to a file that they had none to. What the user's file had goes on: only who may run it is the
/// member's to say, and Git keeps no more than that.
fn with_exec_bit(now: u32, target_mode: Option<u32>) -> u32 {
    #[cfg(unix)]
    {
        // Whatever became of the user's file since it was looked at, this one is ours to read again: one that
        // cannot be read is never removed, and keeps the journal open for ever.
        let now = now | 0o400;
        match target_mode {
            Some(MODE_EXEC) if now & 0o111 == 0 => now | (now & 0o444) >> 2,
            Some(MODE_EXEC) | None => now,
            _ => now & !0o111,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = target_mode;
        now
    }
}

/// The marks for the file that an op puts in the place of one with the marks `now` (`None`: there is none), or that it
/// gives this file. On the way back, and by an undo, a file gets those from before, unless they were changed since the
/// write-back gave it its own: then the user's stay. `None`: those of any new file.
pub(super) fn marks_to_give(traits: &Traits, dir: Direction, now: Option<u32>, target_mode: Option<u32>) -> Option<u32> {
    let back = match dir {
        Direction::Forward => traits.back,
        Direction::Restore => traits.before.map(|to| Back { to, from: traits.after }),
    };
    match (back, now) {
        (Some(back), None) => Some(back.to),
        (Some(back), Some(_)) if back.from == now => Some(back.to),
        (_, now) => now.map(|now| with_exec_bit(now, target_mode)),
    }
}

/// The new file has `marks`, or without them those of any new file, from the start: a hidden one is never seen.
/// With `modes_optional` a volume that refuses to set permissions is no failure: those without hard
/// links often have none of their own.
pub(super) fn stage_file(
    src_img: &Path,
    dst: &Path,
    marks: Option<u32>,
    target_mode: u32,
    modes_optional: bool,
) -> Result<(), WritebackError> {
    let mut src = File::open(src_img).map_err(|e| io_err("open staged source image", e))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Without hard links there may only be the older call to remove a file, which refuses a read-only one.
        let removable = if modes_optional { !READ_ONLY } else { !0 };
        options.attributes(marks.unwrap_or(0) & removable);
    }
    let mut out = options.open(dst).map_err(|e| io_err("create staged file", e))?;
    let res = (|| -> io::Result<()> {
        io::copy(&mut src, &mut out)?;
        sync_file(&out)?;
        Ok(())
    })();
    if let Err(e) = res {
        drop(out);
        let _ = fs::remove_file(dst);
        return Err(io_err("write staged file", e));
    }
    drop(out);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = match marks {
            Some(marks) => marks | 0o400,
            None if target_mode == MODE_EXEC => 0o755,
            None => 0o644,
        };
        match fs::set_permissions(dst, fs::Permissions::from_mode(mode)) {
            Err(e) if !modes_optional => return Err(io_err("set staged perms", e)),
            _ => {}
        }
    }
    #[cfg(not(unix))]
    let _ = target_mode;
    Ok(())
}

pub(super) fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub(crate) fn is_unsafe_path(p: &str) -> bool {
    if p.is_empty()
        || p.starts_with('/')
        || p.contains('\\')
        || p.contains('\0')
        || Path::new(p).is_absolute()
        || has_prefix(p)
        || workspace_files::has_alias_syntax(p)
    {
        return true;
    }
    for seg in p.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.eq_ignore_ascii_case(".git")
            || seg.to_ascii_lowercase().starts_with(TMP_PREFIX)
            || names::is_device(seg)
        {
            return true;
        }
    }
    false
}

pub(super) fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in rel.split('/') {
        if !seg.is_empty() {
            out.push(seg);
        }
    }
    out
}

pub(super) fn parent_rels(rel: &str) -> Vec<String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    for part in parts.iter().take(parts.len().saturating_sub(1)) {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(part);
        out.push(cur.clone());
    }
    out
}

pub(super) fn dir_depth(rel: &str) -> usize {
    rel.matches('/').count()
}

pub(super) fn rel_beside(rel: &str, name: &str) -> String {
    match rel.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{name}"),
        None => name.to_string(),
    }
}

pub(super) fn check_parents_live(root: &Path, real_root: &Path, rel: &str) -> Result<(), RefusalReason> {
    for pr in parent_rels(rel) {
        let p = join_rel(root, &pr);
        match fs::symlink_metadata(&p) {
            Err(e) if is_absent(&e) => break,
            Err(_) => return Err(RefusalReason::OutsideRoot),
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(RefusalReason::Link);
                }
                if meta.is_dir() {
                    let Ok(real) = git_run::realpath(&p) else {
                        return Err(RefusalReason::OutsideRoot);
                    };
                    let Ok(rest) = real.strip_prefix(real_root) else {
                        return Err(RefusalReason::OutsideRoot);
                    };
                    for comp in rest.components() {
                        if let Component::Normal(os) = comp
                            && os.to_string_lossy().eq_ignore_ascii_case(".git")
                        {
                            return Err(RefusalReason::UnsafePath);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// What is at the target of `op` now. An error: it is there but cannot be read, so nobody knows whose
/// content it has. A folder or a link that took its place is the user's doing (`Other`).
pub(super) fn classify_target(op: &JournalOp, target: &Path) -> io::Result<TargetClass> {
    let hash = match blob_id_file(target) {
        Ok(h) => h,
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => return Ok(TargetClass::Other),
        Err(e) => return Err(e),
    };
    Ok(match op.kind {
        OpKind::Add => {
            if hash == op.new_hash {
                TargetClass::New
            } else if hash.is_none() {
                TargetClass::Old
            } else {
                TargetClass::Other
            }
        }
        OpKind::Delete => {
            if hash.is_none() {
                TargetClass::New
            } else if hash == op.old_hash {
                TargetClass::Old
            } else {
                TargetClass::Other
            }
        }
        OpKind::Modify => {
            if hash == op.new_hash {
                TargetClass::New
            } else if hash == op.old_hash {
                TargetClass::Old
            } else {
                TargetClass::Other
            }
        }
        OpKind::Chmod => {
            if hash != op.old_hash {
                return Ok(TargetClass::Other);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let meta = fs::symlink_metadata(target)?;
                let has_exec = meta.permissions().mode() & 0o111 != 0;
                let want_new = op.new_mode == Some(MODE_EXEC);
                let want_old = op.old_mode == Some(MODE_EXEC);
                if has_exec == want_new {
                    TargetClass::New
                } else if has_exec == want_old {
                    TargetClass::Old
                } else {
                    TargetClass::Other
                }
            }
            #[cfg(not(unix))]
            {
                if op.status == OpStatus::Done { TargetClass::New } else { TargetClass::Old }
            }
        }
    })
}

pub(super) fn fresh_temp_names() -> (String, String, String) {
    let tmp = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    let mut old = format!("{TMP_PREFIX}{}.old", util::hex(&util::random_bytes::<16>()));
    while old == tmp {
        old = format!("{TMP_PREFIX}{}.old", util::hex(&util::random_bytes::<16>()));
    }
    let mut rtmp = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    while rtmp == tmp || rtmp == old {
        rtmp = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    }
    (tmp, old, rtmp)
}

pub(super) fn fresh_probe_names() -> (String, String) {
    let src = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    let mut dst = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    while dst == src {
        dst = format!("{TMP_PREFIX}{}.tmp", util::hex(&util::random_bytes::<16>()));
    }
    (src, dst)
}

pub(super) fn is_valid_tmp_name(name: &str, ext: &str) -> bool {
    let Some(rest) = name.strip_prefix(TMP_PREFIX) else {
        return false;
    };
    let Some(hex) = rest.strip_suffix(ext) else {
        return false;
    };
    hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether every file in `journal` has all that its kind of change needs. Without that it can neither be carried on
/// nor taken back, and never will be: the journal is as good as damaged.
fn is_whole(journal: &Journal) -> bool {
    use JournalState::{Applied, Prepared, Recovered};
    let forward = journal.outcome.as_deref() == Some("forward");
    // One that never got as far as `Prepared` has nothing staged, on its way back either.
    let staged = matches!(journal.state, Prepared | Applied) || journal.state == Recovered && forward;
    (journal.state != Recovered || journal.outcome.is_some())
        && journal.ops.iter().all(|op| {
            let (had, has) = (op.kind != OpKind::Add, op.kind != OpKind::Delete);
            let is = |hash: &Option<String>, mode: Option<u32>, there: bool| hash.is_some() == there && mode.is_some() == there;
            is(&op.old_hash, op.old_mode, had)
                && is(&op.new_hash, op.new_mode, has)
                && (op.pre.is_some() || !matches!(op.kind, OpKind::Modify | OpKind::Delete))
                && (op.post.is_some() || !staged || !matches!(op.kind, OpKind::Modify | OpKind::Add))
        })
}

/// Whether `journal` is one of this program: its names, and [`is_whole`].
pub(super) fn validate_journal_names(journal: &Journal) -> bool {
    for probe in &journal.probes {
        if !probe.dir.is_empty() && is_unsafe_path(&probe.dir) {
            return false;
        }
        if !is_valid_tmp_name(&probe.src, ".tmp") || !is_valid_tmp_name(&probe.dst, ".tmp") {
            return false;
        }
    }
    let mut op_parents = BTreeSet::new();
    for (idx, op) in journal.ops.iter().enumerate() {
        if is_unsafe_path(&op.path) || is_unsafe_path(op.place()) || !names::is_spelling(&op.path, op.place()) {
            return false;
        }
        if !is_valid_tmp_name(&op.tmp, ".tmp") || !is_valid_tmp_name(&op.rtmp, ".tmp") || !is_valid_tmp_name(&op.old, ".old") {
            return false;
        }
        if let Some(ref pre) = op.pre
            && pre != &format!("pre/{idx}")
        {
            return false;
        }
        if let Some(ref post) = op.post
            && post != &format!("new/{idx}")
        {
            return false;
        }
        for pr in parent_rels(&op.path).into_iter().chain(parent_rels(op.place())) {
            op_parents.insert(pr);
        }
    }
    for dir in journal.planned_dirs.iter().chain(journal.created_dirs.iter()) {
        if is_unsafe_path(dir) || !op_parents.contains(dir) {
            return false;
        }
    }
    is_whole(journal)
}

pub(super) fn collect_residual_temp_ops(journal: &Journal, not_restored: &mut Vec<String>) {
    for op in &journal.ops {
        let target = join_rel(&journal.root, op.place());
        let parent = target.parent().unwrap_or(&journal.root);
        let ours = |name: &String| !super::guard::is_apart(op, name) && fs::symlink_metadata(parent.join(name)).is_ok();
        let has_residual = ours(&op.tmp) || ours(&op.rtmp) || ours(&op.old);
        if has_residual && !not_restored.contains(&op.path) {
            not_restored.push(op.path.clone());
        }
    }
}

pub(super) fn is_initial_phase(phase: Phase) -> bool {
    matches!(phase, Phase::M0 | Phase::D0 | Phase::A0 | Phase::C0)
}

/// The journal has it that the op has not begun.
pub(super) fn is_ahead(op: &JournalOp) -> bool {
    op.status == OpStatus::Pending && is_initial_phase(op.phase)
}

/// The write-back may have touched the op number `k`. One that the journal has as not begun can be a
/// deletion or a change of the mode that is done, if every op before it was begun.
pub(super) fn is_begun(ops: &[JournalOp], k: usize) -> bool {
    !is_ahead(&ops[k]) || (matches!(ops[k].kind, OpKind::Delete | OpKind::Chmod) && !ops[..k].iter().any(is_ahead))
}

/// Find the deepest existing ancestor directory for `rel` under `root` ("" for `root` itself).
pub(super) fn nearest_existing_parent_rel(root: &Path, rel: &str) -> String {
    for pr in parent_rels(rel).into_iter().rev() {
        let p = join_rel(root, &pr);
        if fs::symlink_metadata(&p).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false) {
            return pr;
        }
    }
    String::new()
}

pub(super) fn prune_empty_dirs(root: &Path, dirs: &[String]) {
    let mut sorted = dirs.to_vec();
    sorted.sort_by(|a, b| dir_depth(b).cmp(&dir_depth(a)).then_with(|| b.cmp(a)));
    let Ok(real_root) = git_run::realpath(root) else { return };
    for d in sorted {
        // Not behind a link, and not the link itself.
        if check_parents_live(root, &real_root, &probe_rel(&d, "x")).is_err() {
            continue;
        }
        let p = join_rel(root, &d);
        let _ = fs::remove_dir(&p);
    }
}

pub(super) fn probe_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

/// `journal.json` is renamed to this before a journal directory is thrown away.
pub(super) const DISCARDED_FILE: &str = "journal.discarded";

/// Marks a journal directory as discardable from the start (for a read-only `look_only` staging
/// directory that never writes `journal.json`), so `is_leftover_journal_dir` recognises it and
/// `recover_each` discards it if anything is left behind.
pub(super) fn mark_discarded(jdir: &Path) -> io::Result<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(jdir.join(DISCARDED_FILE))?;
    sync_file(&file)?;
    sync_dir(jdir)
}

/// Drops a write-back that never reached `Prepared`. The journal is renamed first, in one step: a
/// clean-up cut short (a crash, a file in use) must not leave a readable journal next to
/// half-deleted images, which `recover` would act on; `recover` finishes the clean-up instead.
pub(super) fn cleanup_stage_dirs(jdir: &Path, replaced_run_dir: Option<&Path>) -> io::Result<()> {
    match fs::rename(jdir.join(JOURNAL_FILE), jdir.join(DISCARDED_FILE)) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if let Some(rdir) = replaced_run_dir {
        let _ = fs::remove_dir_all(rdir);
    }
    discard_dir(jdir)
}

/// Makes `dir` (private, like the folder around it) and fails with `AlreadyExists` when the name is
/// taken: a caller that gets `Ok` is the only one who may delete it again.
pub(super) fn create_own_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        fsutil::ensure_private_dir(parent)?;
    }
    fs::create_dir(dir)?;
    fsutil::ensure_private_dir(dir)
}

/// Deletes a journal directory that is known to hold nothing of the user's, its mark last: wherever
/// this is cut short, `is_leftover_journal_dir` still recognises what is left and `recover`
/// finishes it. (`fs::remove_dir_all` goes in name order and takes the mark first.) A link in it is
/// removed, never followed.
pub(super) fn discard_dir(jdir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(jdir) {
        Ok(entries) => entries.collect::<io::Result<Vec<_>>>()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    sync_dir(jdir)?;
    for entry in entries.iter().filter(|e| e.file_name() != DISCARDED_FILE) {
        let (path, kind) = (entry.path(), entry.file_type()?);
        if kind.is_dir() {
            fs::remove_dir_all(&path)?;
        } else if let Err(e) = fs::remove_file(&path) {
            // A link to a folder is a folder entry on Windows.
            if !kind.is_symlink() || fs::remove_dir(&path).is_err() {
                return Err(e);
            }
        }
    }
    sync_dir(jdir)?;
    match fs::remove_file(jdir.join(DISCARDED_FILE)) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::remove_dir(jdir)
}

/// Whether a journal directory without a `journal.json` can be deleted: `cleanup_stage_dirs` was
/// cut short (its mark is there), or a crash came before or while the first journal was written
/// (nothing in it but journal temp files—`journal.json.<...>.tmp` or legacy `journal.json.tmp`—and
/// empty `pre/` and `new/`; once there is a `journal.json` it is only ever replaced or turned into
/// the mark). Anything else may hold the only copy of the user's old files.
pub(crate) fn is_leftover_journal_dir(jdir: &Path) -> bool {
    match fs::symlink_metadata(jdir.join(JOURNAL_FILE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return false,
    }
    if fs::symlink_metadata(jdir.join(DISCARDED_FILE)).is_ok_and(|m| m.is_file()) {
        return true;
    }
    let Ok(rd) = fs::read_dir(jdir) else {
        return false;
    };
    for entry in rd {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(ft) = entry.file_type() else {
            return false;
        };
        let name = entry.file_name();
        if ft.is_file() && name.to_str().is_some_and(super::super::journal::is_tmp_name) {
            continue;
        }
        if ft.is_symlink() || !ft.is_dir() {
            return false;
        }
        if name != "pre" && name != "new" {
            return false;
        }
        let Ok(mut sub_rd) = fs::read_dir(entry.path()) else {
            return false;
        };
        if sub_rd.next().is_some() {
            return false;
        }
    }
    true
}
