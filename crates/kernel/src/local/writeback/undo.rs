use std::collections::BTreeSet;
use std::path::Path;

use crate::local::journal::{self, Back, JournalState, OpKind, Traits};
use crate::workspace_files;

use super::helpers::{parent_rels, validate_journal_names};
use super::{Change, Request, WritebackError};

/// Build the reverse `Request` for a finished write-back (`Applied`, or `Recovered` with outcome `"forward"`).
pub(crate) fn undo_request(record_dir: &Path, new_id: &str) -> Result<Request, WritebackError> {
    let journal = journal::read(record_dir).map_err(|e| WritebackError::Journal(format!("read journal: {e}")))?;
    if !validate_journal_names(&journal) {
        return Err(WritebackError::Journal("invalid registered names in journal".into()));
    }
    let can_undo = journal.state == JournalState::Applied
        || (journal.state == JournalState::Recovered && journal.outcome.as_deref() == Some("forward"));
    if !can_undo {
        return Err(WritebackError::Journal(format!("journal state {:?} cannot be undone", journal.state)));
    }

    let mut changes = Vec::with_capacity(journal.ops.len());
    let mut new_dirs = BTreeSet::new();
    let mut allow_sensitive = BTreeSet::new();

    for op in &journal.ops {
        if workspace_files::is_sensitive(&op.path) {
            allow_sensitive.insert(op.path.clone());
        }
        let back = |from: Option<u32>| op.traits.before.map(|to| Back { to, from });
        let change = match op.kind {
            OpKind::Add => Change {
                path: op.path.clone(),
                kind: OpKind::Delete,
                old_hash: op.new_hash.clone(),
                new_hash: None,
                old_mode: op.new_mode,
                new_mode: None,
                new_source: None,
                keep_replaced: false,
                traits: Traits::default(),
            },
            OpKind::Delete => {
                for pr in parent_rels(op.place()) {
                    new_dirs.insert(pr);
                }
                let pre = op.pre.as_ref().ok_or_else(|| WritebackError::Journal("missing pre image for Delete".into()))?;
                Change {
                    path: op.path.clone(),
                    kind: OpKind::Add,
                    old_hash: None,
                    new_hash: op.old_hash.clone(),
                    old_mode: None,
                    new_mode: op.old_mode,
                    new_source: Some(record_dir.join(pre)),
                    keep_replaced: false,
                    traits: Traits { spelled: op.traits.spelled.clone(), back: back(None), ..Traits::default() },
                }
            }
            OpKind::Modify => {
                let pre = op.pre.as_ref().ok_or_else(|| WritebackError::Journal("missing pre image for Modify".into()))?;
                Change {
                    path: op.path.clone(),
                    kind: OpKind::Modify,
                    old_hash: op.new_hash.clone(),
                    new_hash: op.old_hash.clone(),
                    old_mode: op.new_mode,
                    new_mode: op.old_mode,
                    new_source: Some(record_dir.join(pre)),
                    keep_replaced: false,
                    traits: Traits { back: back(op.traits.after), ..Traits::default() },
                }
            }
            OpKind::Chmod => Change {
                path: op.path.clone(),
                kind: OpKind::Chmod,
                old_hash: op.new_hash.clone(),
                new_hash: op.old_hash.clone(),
                old_mode: op.new_mode,
                new_mode: op.old_mode,
                new_source: None,
                keep_replaced: false,
                traits: Traits { back: back(op.traits.after), ..Traits::default() },
            },
        };
        changes.push(change);
    }

    let prune_dirs: Vec<String> = journal.created_dirs.iter().rev().cloned().collect();
    Ok(Request { id: new_id.to_string(), root: journal.root, changes, new_dirs, allow_sensitive, replaced_dir: None, prune_dirs })
}
