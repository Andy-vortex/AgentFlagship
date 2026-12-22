//! A local folder project at work (design 4.2, 4.8): which folder a run's Git commands use, and the
//! one moment the mirror is brought up to date — when a plan is approved, or when a run that needs
//! no approval is dispatched. Everything here answers `None` for a Git project at the first line of
//! `find`, before it touches the database, so the callers' Git path stays what it was.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, Weak};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, OwnedMutexGuard};

use super::mirror::{self, Area, MirrorError};
use super::registry::{self, LocalProject, Status};
use super::scan::{Native, ScanOptions};
use super::{ProjectKind, classify};
use crate::orchestrator::managed::approval_workspace;
use crate::repo;
use crate::server::Shared;

/// `targetKind` of a run on a local folder project; a Git run has no such key.
pub const LOCAL_FOLDER: &str = "localFolder";

/// Closed until the write-back is wired (L6): the merge of today would only move the mirror and
/// still tell the user their folder has the change. L6 removes this gate.
pub const WRITE_BACK_READY: bool = cfg!(test);

/// The local folder project at `folder`, ready to work on. `None` for a Git project (decided by
/// looking for `.git` only) and for a folder nobody registered.
pub async fn find(state: &Shared, folder: &str) -> Result<Option<LocalProject>, String> {
    let path = PathBuf::from(folder);
    if registry::git_marker(&path).is_some() {
        return Ok(None);
    }
    let kind = state.db.call(move |conn| Ok(classify(conn, &path)?)).await.map_err(|e| e.message)?;
    let ProjectKind::LocalFolder(project) = kind else { return Ok(None) };
    if !WRITE_BACK_READY {
        return Err("这个版本还不能把改动写回本地文件夹，暂时不能在这个项目里派工。".into());
    }
    match project.status {
        Status::Ready => Ok(Some(*project)),
        Status::Scanning | Status::Copying | Status::Recording => Err("这个文件夹还没导入完，请等导入完成后再试。".into()),
        Status::TooLarge | Status::Failed => Err("这个文件夹没有导入成功，请先在项目里重新导入。".into()),
    }
}

/// The lock of one mirror: a sync, a refresh, a write-back or an undo each hold it to the end.
pub fn turn(mirror: &Path) -> Arc<Mutex<()>> {
    static TURNS: OnceLock<StdMutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut turns = TURNS.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    turns.entry(mirror.to_path_buf()).or_default().clone()
}

/// A local folder project held for one approval: nothing else syncs or writes it back meanwhile.
pub struct Hold {
    project: LocalProject,
    turn: Arc<OwnedMutexGuard<()>>,
}

/// Holds the project at `folder`; `None` when it is not a local folder project (see `find`).
pub async fn hold(state: &Shared, folder: &str) -> Result<Option<Hold>, String> {
    let Some(project) = find(state, folder).await? else { return Ok(None) };
    let turn = Arc::new(turn(&project.mirror_path).lock_owned().await);
    // The row may have changed while this waited.
    Ok(find(state, folder).await?.map(|project| Hold { project, turn }))
}

/// `hold` and `sync` in one step, for a plan that needs no card.
pub async fn approve_now(state: &Shared, folder: &str) -> Result<Option<(Hold, Map<String, Value>)>, String> {
    let Some(hold) = hold(state, folder).await? else { return Ok(None) };
    let facts = hold.sync(state).await?;
    Ok(Some((hold, facts)))
}

impl Hold {
    /// The mirror as text: what the callers use where a Git project uses its own folder.
    pub fn git_folder(&self) -> String {
        self.project.mirror_path.to_string_lossy().into_owned()
    }

    /// Brings the mirror up to date with the user's folder and returns the facts an approval
    /// records: those of `approval_workspace` for the mirror, and what kind of target this is.
    /// Refused while a run of this project still works, because its merge needs `main` unmoved.
    pub async fn sync(&self, state: &Shared) -> Result<Map<String, Value>, String> {
        if working(state, &self.project).await? {
            return Err("这个文件夹还有一轮任务没结束，请等它结束或取消后再批准新的方案。".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        tokio::spawn(cancel_on_shutdown(state.clone(), Arc::downgrade(&cancel)));
        let (st, project, turn) = (state.clone(), self.project.clone(), self.turn.clone());
        let runtime = tokio::runtime::Handle::current();
        // Scanning and copying block, and must end in order even when the caller goes away: the
        // task keeps the lock (`turn`) until the mirror is at a commit again.
        let synced = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            runtime.block_on(bring_up_to_date(&st, &project, &cancel))
        });
        let head = synced.await.map_err(|e| format!("同步内部副本中断: {e}"))??;
        let mut facts = approval_workspace(&self.git_folder()).await;
        if facts.get("originalSha").and_then(Value::as_str) != Some(head.as_str()) {
            return Err("内部副本核对不上，请重试；你的文件夹没有改动。".into());
        }
        facts.insert("targetKind".into(), json!(LOCAL_FOLDER));
        Ok(facts)
    }
}

async fn cancel_on_shutdown(state: Shared, cancel: Weak<AtomicBool>) {
    while let Some(cancel) = cancel.upgrade() {
        if state.orchestrator.shutting_down() {
            cancel.store(true, Ordering::Relaxed);
            return;
        }
        drop(cancel);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Whether a run of any session on this folder has not reported its result yet.
async fn working(state: &Shared, project: &LocalProject) -> Result<bool, String> {
    let sessions: HashSet<String> = state
        .orchestrator
        .registry()
        .all()
        .into_iter()
        .filter(|(_, ctl)| !ctl.feedback.load(Ordering::SeqCst))
        .map(|(_, ctl)| ctl.session_id.clone())
        .collect();
    if sessions.is_empty() {
        return Ok(false);
    }
    let root = project.root_path.clone();
    state
        .db
        .call(move |conn| {
            for id in &sessions {
                let session = repo::get_session(conn, id)?.unwrap_or(Value::Null);
                if session["workspacePath"].as_str().is_some_and(|p| registry::normalize(Path::new(p)) == root) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await
        .map_err(|e| e.message)
}

async fn bring_up_to_date(state: &Shared, project: &LocalProject, cancel: &AtomicBool) -> Result<String, String> {
    // The settings of L4 (`limits`) change what is copied; syncing without them would add or drop files.
    if project.limits.as_object().is_none_or(|l| !l.is_empty()) {
        return Err("这个版本还不认识这个项目的导入设置，没有同步。".into());
    }
    let base = project.mirror_path.parent().ok_or("内部副本的位置不对")?;
    let area = Area::new(base, &project.root_path).map_err(|e| told(&e))?;
    let options = ScanOptions { user_rules: &project.ignore_user, ..ScanOptions::v1() };
    let outcome = mirror::sync(&area, &options, &Native, None, cancel, &mut |_, _, _| {}).await.map_err(|e| told(&e))?;
    let (id, head) = (project.id.clone(), outcome.head.clone());
    state
        .db
        .call(move |conn| {
            registry::record_sync(conn, &id, &head, crate::util::now_ms()).map_err(|e| crate::error::ApiError::internal(e.to_string()))
        })
        .await
        .map_err(|e| e.message)?;
    Ok(outcome.head)
}

fn told(error: &MirrorError) -> String {
    match error {
        MirrorError::NeedsApproval(r) => {
            format!("你的文件夹现在有 {} 个文件，超出了直接导入的大小，需要你先在项目里重新确认。", r.total_files)
        }
        MirrorError::Refused(_) => "你的文件夹现在太大，不能派工；请先把不需要的大文件夹加入忽略。".into(),
        e => format!("同步内部副本没有成功：{e}。你的文件夹没有改动，请重试。"),
    }
}
