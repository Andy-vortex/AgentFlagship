//! The last look: what a recovery or a rollback tells, and whether it may close the journal, comes from
//! what is on the disk after everything was done, never from what was done.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;

use crate::local::journal::{self, Away, Direction, End, Journal, JournalOp, JournalState, Mark, Now, OpKind, OpStatus, Phase};
use crate::orchestrator::git_run;

use super::guard::{content, exists, is_apart};
use super::helpers::{
    check_parents_live, in_the_way, io_err, is_ahead, is_begun, is_in_the_way, join_rel, of_the_disk, probe_rel, prune_empty_dirs,
    rel_beside,
};
use super::{JournalCtx, Recovered, WritebackError, Writer, half_written};

/// What was done on the way.
#[derive(Default)]
pub(super) struct Run {
    pub completed: Vec<String>,
    pub restored: Vec<String>,
    pub tmp_removed: Vec<String>,
    /// Files with which something did not work.
    pub stuck: BTreeSet<String>,
    /// The first error that was not that something is in the way.
    pub broke: Option<WritebackError>,
    /// The same of what was left as it was, for the last look to find: [`Recovered::error`].
    pub kept_from: Option<io::Error>,
    /// The number of the first one that was: [`Recovered::refused`].
    pub refused: Option<i32>,
    /// How a recovery found the journal.
    pub found: Option<JournalState>,
}

impl Run {
    pub fn broken(&mut self, why: WritebackError) {
        let WritebackError::Io { error, .. } = &why else { return };
        self.refused = self.refused.or_else(|| in_the_way(error));
        if !is_in_the_way(error) {
            self.broke.get_or_insert(why);
        }
    }

    pub fn kept_from(&mut self, error: io::Error) {
        self.refused = self.refused.or_else(|| in_the_way(&error));
        // One without a number is of what is in the folder, and that is told by the last look.
        if error.raw_os_error().is_some() || journal::is_own(&error) {
            self.kept_from = self.kept_from.take().or_else(|| of_the_disk(error));
        }
    }
}

/// Whether the write-back got as far as the op number `k`. `live`: this is the very process that wrote the
/// journal, so it is exact; after a crash see [`is_begun`].
pub(super) fn begun(ops: &[JournalOp], k: usize, live: bool) -> bool {
    if live { !is_ahead(&ops[k]) } else { is_begun(ops, k) }
}

/// What the op number `k` can have under our names beside its file when the program stops at any moment: one
/// step may be done that the journal does not have yet. `found` is the state the journal was found in.
pub(super) fn cut_off(ops: &[JournalOp], k: usize, found: JournalState) -> Away {
    use Direction::{Forward, Restore};
    let op = &ops[k];
    let (tmp, old, rtmp) = (&op.tmp, &op.old, &op.rtmp);
    // The way back goes from the last one to the first.
    let next_back = found == JournalState::RollingBack && !ops[k + 1..].iter().any(|op| op.status == OpStatus::Done && op.dir == Forward);
    let (users, ours): (bool, Vec<&String>) = match (op.kind, op.dir, op.phase) {
        _ if matches!(op.status, OpStatus::RolledBack | OpStatus::Kept) => (false, vec![]),
        _ if is_ahead(op) && ops[..k].iter().any(|op| op.status == OpStatus::Pending) => (false, vec![]),
        (OpKind::Modify, Forward, Phase::M0) => (false, vec![tmp]),
        (OpKind::Modify, Forward, Phase::M1 | Phase::M5) => (true, vec![tmp]),
        (OpKind::Modify, Forward, Phase::M2 | Phase::M3) => (true, vec![tmp, rtmp]),
        (OpKind::Modify, Restore, Phase::M1 | Phase::M2 | Phase::M3 | Phase::M5) => (false, vec![rtmp, old, tmp]),
        (OpKind::Delete, Forward, Phase::D0 | Phase::D1) => (true, vec![]),
        (OpKind::Delete, Restore, Phase::A1 | Phase::A2) => (false, vec![rtmp]),
        (OpKind::Add, Forward, Phase::A0 | Phase::A1 | Phase::A2) => (false, vec![tmp]),
        (OpKind::Add, Restore, Phase::D1) => (false, vec![old]),
        // Done, and taken back next.
        (OpKind::Modify | OpKind::Delete, Forward, Phase::M4 | Phase::D2) if next_back => (false, vec![rtmp]),
        (OpKind::Add, Forward, Phase::A3) if next_back => (false, vec![old]),
        _ => (false, vec![]),
    };
    let mut temps: Vec<String> = ours.into_iter().cloned().collect();
    // Being made anew from the backup.
    if op.mark.is_some() && !temps.contains(rtmp) {
        temps.push(rtmp.clone());
    }
    Away { old: users.then(|| old.clone()), temps, ..Away::default() }
}

impl Writer {
    /// Reads only.
    pub(super) fn look(&self, ctx: &JournalCtx<'_>, k: usize, live: bool) -> End {
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, op.place());
        let clear = Writer::way_is_clear(ctx, k);
        let now = if !clear || Writer::out_of_sight(ctx, k) {
            Now::Unseen
        } else {
            let mut found = Now::Unreadable;
            let _ = self.retry_io_raw(|| {
                let hash = content(&target)?;
                found = match hash {
                    None if exists(&target) => Now::Other,
                    None if op.old_hash.is_none() => Now::Old,
                    None => Now::Absent,
                    hash if hash == op.old_hash => Now::Old,
                    hash if hash == op.new_hash => Now::New,
                    Some(_) => Now::Other,
                };
                Ok(())
            });
            found
        };
        let names = [&op.old, &op.tmp, &op.rtmp].map(|name| rel_beside(&op.path, name));
        let has_it = |rel: &&String| content(&join_rel(&ctx.journal.root, rel)).is_ok_and(|hash| hash.is_some() && hash == op.old_hash);
        let aside = if clear && op.old_hash.is_some() { names.iter().chain(&op.left).find(has_it).cloned() } else { None };
        let (copy, locked, locked_code) = match self.find_original(ctx, k) {
            Ok(copy) => (copy, None, None),
            Err((rel, error)) => (None, Some(rel), error.raw_os_error()),
        };
        End {
            now,
            untouched: op.kind == OpKind::Chmod || !begun(&ctx.journal.ops, k, live),
            aside,
            copy,
            locked,
            locked_code,
            taken_along: None,
            strays: Vec::new(),
        }
    }

    /// What there is now of the files of a journal that is still open, or was closed without a last look.
    pub(crate) fn look_again(&self, jdir: &Path, journal: &mut Journal) -> Vec<End> {
        // Without the folder nothing in it is looked at.
        let real_root = git_run::realpath(&journal.root).ok().filter(|real| self.is_home(real)).unwrap_or_default();
        let ctx = JournalCtx { jdir, real_root: &real_root, journal };
        (0..ctx.journal.ops.len()).map(|k| self.look(&ctx, k, false)).collect()
    }

    /// The last step of every recovery and rollback. The journal is closed, as `state`, only if every file is
    /// as the direction wants it, or has content of the user's own, or is lost for good.
    pub(super) fn conclude(&self, ctx: &mut JournalCtx<'_>, run: &mut Run, live: bool, reason: &str) -> Result<Recovered, WritebackError> {
        if !Writer::still_there(ctx) {
            return Err(WritebackError::Elsewhere(half_written(ctx.journal)));
        }
        let forward = ctx.journal.state == JournalState::Prepared;
        self.sync_renamed(ctx.journal, run);
        let mut waiting = BTreeSet::new();
        let mut ends = Vec::with_capacity(ctx.journal.ops.len());
        for k in 0..ctx.journal.ops.len() {
            let mut end = self.look(ctx, k, live);
            let op = &ctx.journal.ops[k];
            // A deleted file is nowhere when all went well, too.
            let deleted = forward && op.kind == OpKind::Delete;
            let not_the_same = matches!(end.now, Now::Other | Now::Absent | Now::Unseen) && !(deleted && end.now == Now::Absent)
                || op.mark == Some(Mark::FromBackup);
            // The root itself is never another one: see `still_there`.
            let in_a_folder = op.path.contains('/');
            let sure = op.away.gone || op.away.sure && !deleted;
            if op.old_hash.is_some() && (not_the_same || in_a_folder && sure) {
                end.taken_along = op.away.old.clone();
            }
            if in_a_folder && (not_the_same || sure || !Writer::folder_there(ctx, k)) {
                end.strays = op.away.temps.iter().map(|name| rel_beside(&op.path, name)).collect();
            }
            if Writer::has_residue(ctx, k) {
                run.stuck.insert(op.path.clone());
            } else if !self.may_close(ctx, k, &end, forward, live) {
                // One that is as before is only waiting for its turn, if something else is in the way.
                let which = if forward && end.now == Now::Old { &mut waiting } else { &mut run.stuck };
                which.insert(op.path.clone());
                if end.now == Now::Unreadable
                    && let Err(error) = content(&join_rel(&ctx.journal.root, op.place()))
                {
                    run.kept_from(error);
                }
            }
            ends.push(end);
        }
        if run.stuck.is_empty() {
            run.stuck = waiting;
        }
        if !Writer::still_there(ctx) {
            // What it looked like where the folder used to be says nothing about its files.
            return Err(WritebackError::Elsewhere(half_written(ctx.journal)));
        }
        let close = run.stuck.is_empty();
        for (k, end) in ends.iter().enumerate() {
            let op = &ctx.journal.ops[k];
            if forward || run.stuck.contains(&op.path) || !close && end.untouched {
                continue;
            }
            let gone = op.old_hash.is_some() && matches!(end.now, Now::Absent | Now::Unseen);
            let mark = if gone && end.now == Now::Absent && end.copy.is_none() && end.locked.is_none() {
                Some(Mark::Lost)
            } else if op.mark == Some(Mark::Lost) && end.now != Now::New || op.mark == Some(Mark::FromBackup) && end.now != Now::Old {
                None
            } else {
                op.mark
            };
            let op = &mut ctx.journal.ops[k];
            op.mark = mark;
            op.status = if end.now == Now::Old { OpStatus::RolledBack } else { OpStatus::Kept };
        }
        if close {
            if !forward {
                prune_empty_dirs(&ctx.journal.root, &ctx.journal.created_dirs);
                // What is still there has something of somebody else in it.
                let (root, real_root) = (ctx.journal.root.clone(), ctx.real_root);
                let stays = |dir: &String| {
                    check_parents_live(&root, real_root, &probe_rel(dir, "x")).is_ok()
                        && fs::symlink_metadata(join_rel(&root, dir)).is_ok_and(|meta| meta.is_dir())
                };
                ctx.journal.created_dirs.retain(stays);
            }
            ctx.journal.state = if live { JournalState::RolledBack } else { JournalState::Recovered };
            ctx.journal.outcome = Some(reason.to_string());
            for (op, end) in ctx.journal.ops.iter_mut().zip(&ends) {
                op.end = Some(end.clone());
            }
        }
        let written = if live { self.write_journal_checked(ctx.jdir, ctx.journal) } else { journal::write(ctx.jdir, ctx.journal) };
        written.map_err(|e| io_err("write the end", e))?;

        let ops = || ctx.journal.ops.iter().zip(&ends).rev();
        let all =
            |which: &dyn Fn(&JournalOp, &End) -> bool| ops().filter(|(op, end)| which(op, end)).map(|(op, _)| op.path.clone()).collect();
        let is_lost = |op: &JournalOp| op.mark == Some(Mark::Lost);
        Ok(Recovered {
            id: ctx.journal.id.clone(),
            forward: forward && close,
            completed: std::mem::take(&mut run.completed),
            kept_user: all(&|op, end| {
                end.now == Now::Other || close && !forward && !is_lost(op) && matches!(end.now, Now::Absent | Now::Unseen | Now::New)
            }),
            from_backup: all(&|op, end| op.mark == Some(Mark::FromBackup) && end.now == Now::Old),
            lost: all(&|op, _| is_lost(op)),
            restored: std::mem::take(&mut run.restored),
            not_restored: std::mem::take(&mut run.stuck).into_iter().collect(),
            tmp_removed: std::mem::take(&mut run.tmp_removed),
            rescued: ctx.journal.ops.iter().flat_map(|op| op.rescued.iter().cloned()).collect(),
            left: ctx.journal.ops.iter().flat_map(|op| op.left.iter().cloned()).collect(),
            error: run.kept_from.take(),
            refused: run.refused.or(self.refused.get()),
        })
    }

    /// Whether the journal may be closed as far as this file goes.
    fn may_close(&self, ctx: &JournalCtx<'_>, k: usize, end: &End, forward: bool, live: bool) -> bool {
        let op = &ctx.journal.ops[k];
        if forward {
            return match op.kind {
                OpKind::Delete => matches!(end.now, Now::Absent | Now::Other),
                OpKind::Chmod => matches!(end.now, Now::Old | Now::Other | Now::Absent),
                OpKind::Add | OpKind::Modify => matches!(end.now, Now::New | Now::Other),
            };
        }
        let lost = op.mark == Some(Mark::Lost);
        // It was put back or left to the user before its folder went away.
        let settled = matches!(op.status, OpStatus::RolledBack | OpStatus::Kept) && !Writer::folder_there(ctx, k);
        match end.now {
            Now::Old | Now::Other => true,
            Now::New => end.untouched || lost,
            Now::Absent => end.untouched || lost || settled,
            Now::Unseen => end.untouched || settled,
            Now::Unreadable => end.untouched && live,
        }
    }

    /// Something of ours is still beside the file.
    pub(super) fn has_residue(ctx: &JournalCtx<'_>, k: usize) -> bool {
        let op = &ctx.journal.ops[k];
        let target = join_rel(&ctx.journal.root, op.place());
        let ours = |name: &&String| !is_apart(op, name) && exists(&target.with_file_name(name));
        Writer::way_is_clear(ctx, k) && [&op.old, &op.tmp, &op.rtmp].iter().any(ours)
    }
}
