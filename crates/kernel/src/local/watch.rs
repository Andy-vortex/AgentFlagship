//! What the user sees while a copy is looked through and deleted, and their "stop". A copy of a hundred thousand files
//! takes minutes for each, and nothing else of the program tells how far it is.
//!
//! Looking can be stopped at any moment, since nothing is gone by then; deleting cannot, because what is gone does not
//! come back. Which of the two it is changes in one step (`begins`), so a stop either comes in time or is not taken.
//! Memory only, by the data folder and the id: whoever has the lock of the copy is the only one with a watch on it.

use std::collections::HashMap;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Notify, RwLock};

use super::{publish, registry};
use crate::server::Shared;

const EVERY: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Looking,
    Deleting,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Now {
    step: Step,
    total: Option<u64>,
}

type Tell = Box<dyn Fn(Value) + Send + Sync>;

pub(super) struct Watch {
    id: String,
    now: Mutex<Now>,
    files: AtomicU64,
    stop: Notify,
    /// Held by everything that reads in the copy on a thread of its own: such a thread cannot be ended from outside.
    readers: Arc<RwLock<()>>,
    tell: Option<Tell>,
}

type Key = (PathBuf, String);
static TABLE: LazyLock<Mutex<HashMap<Key, Arc<Watch>>>> = LazyLock::new(Mutex::default);

fn table() -> MutexGuard<'static, HashMap<Key, Arc<Watch>>> {
    TABLE.lock().unwrap_or_else(|p| p.into_inner())
}

fn key(data_dir: &Path, id: &str) -> Key {
    (registry::normalize(data_dir), id.to_string())
}

/// A watch others can find, for as long as this is kept.
pub(super) struct Open {
    watch: Arc<Watch>,
    key: Key,
}

impl Deref for Open {
    type Target = Arc<Watch>;
    fn deref(&self) -> &Arc<Watch> {
        &self.watch
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        table().remove(&self.key);
    }
}

/// For the copy `id`, told to every client from here on (`LOCAL_COPY_PROGRESS`). `None`: somebody has one already.
pub(super) fn open(state: &Shared, id: &str) -> Option<Open> {
    let hub = state.hub.clone();
    let watch = Arc::new(Watch::new(id, Some(Box::new(move |event| hub.broadcast(&event)))));
    let key = key(&state.data_dir, id);
    {
        let mut table = table();
        if table.contains_key(&key) {
            return None;
        }
        table.insert(key.clone(), watch.clone());
    }
    watch.told();
    let weak = Arc::downgrade(&watch);
    tokio::spawn(async move {
        let mut last = 0;
        loop {
            tokio::time::sleep(EVERY).await;
            let Some(watch) = weak.upgrade() else { return };
            let files = watch.files.load(Ordering::Relaxed);
            if files != last {
                last = files;
                watch.told();
            }
        }
    });
    Some(Open { watch, key })
}

/// Whether the copy `id` is being looked through or deleted for the user right now.
pub(super) fn is_open(data_dir: &Path, id: &str) -> bool {
    table().contains_key(&key(data_dir, id))
}

/// Asks whoever looks through the copy `id` to stop. Nothing for a deletion that has begun, and for a copy nobody looks at.
pub(super) fn cancel(data_dir: &Path, id: &str) {
    let watch = table().get(&key(data_dir, id)).cloned();
    if let Some(watch) = watch {
        watch.cancel();
    }
}

impl Watch {
    fn new(id: &str, tell: Option<Tell>) -> Watch {
        Watch {
            id: id.into(),
            now: Mutex::new(Now { step: Step::Looking, total: None }),
            files: AtomicU64::new(0),
            stop: Notify::new(),
            readers: Arc::default(),
            tell,
        }
    }

    /// One that nobody sees and nobody stops.
    pub fn alone() -> Arc<Watch> {
        Arc::new(Watch::new("", None))
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn told(&self) {
        let Some(tell) = &self.tell else { return };
        let now = *self.now();
        let step = match now.step {
            Step::Looking => "looking",
            Step::Deleting => "deleting",
            Step::Cancelled => return,
        };
        let files = self.files.load(Ordering::Relaxed);
        tell(json!({ "type": "LOCAL_COPY_PROGRESS", "id": self.id, "step": step, "files": files, "total": now.total }));
    }

    pub fn cancel(&self) {
        let mut now = self.now();
        if now.step == Step::Looking {
            now.step = Step::Cancelled;
            self.stop.notify_waiters();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.now().step == Step::Cancelled
    }

    /// One file more was looked at. `false`: the user does not want to know any more.
    pub fn saw(&self) -> bool {
        self.files.fetch_add(1, Ordering::Relaxed);
        !self.is_cancelled()
    }

    /// It is looked through once more, and by now it is known how much there is.
    pub fn again(&self) {
        let seen = self.files.swap(0, Ordering::Relaxed);
        {
            let mut now = self.now();
            now.total = Some(seen).filter(|seen| *seen > 0 && now.step == Step::Looking);
            // After the rest of an older deletion.
            if now.step == Step::Deleting {
                now.step = Step::Looking;
            }
        }
        self.told();
    }

    /// From here on nothing can be stopped. `false`: it was stopped before.
    pub fn begins(&self, total: Option<u64>) -> bool {
        {
            let mut now = self.now();
            if now.step == Step::Cancelled {
                return false;
            }
            *now = Now { step: Step::Deleting, total };
        }
        self.files.store(0, Ordering::Relaxed);
        self.told();
        true
    }

    pub fn total(&self) -> Option<u64> {
        self.now().total
    }

    /// So many files are still there, of a deletion.
    pub fn left(&self, left: u64) {
        let total = *self.now().total.get_or_insert(left);
        self.files.store(total.saturating_sub(left), Ordering::Relaxed);
    }

    /// `work`, or `None` as soon as it was stopped and nothing of it reads in the copy any more.
    pub async fn until_stopped<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let stopped = self.stop.notified();
        tokio::pin!(stopped);
        stopped.as_mut().enable();
        if self.is_cancelled() {
            return None;
        }
        let done = tokio::select! {
            biased;
            () = stopped => None,
            done = work => Some(done),
        };
        // A stop that came with the answer counts as well.
        if done.is_none() || self.is_cancelled() {
            let _nobody_reads = self.readers.write().await;
            return None;
        }
        done
    }

    /// `publish::blocking` for what reads in the copy for long.
    pub async fn blocking<T: Send + 'static>(self: &Arc<Watch>, work: impl FnOnce(&Watch) -> T + Send + 'static) -> Result<T, String> {
        let (watch, reads) = (self.clone(), self.readers.clone().read_owned().await);
        publish::blocking(move || {
            let _reads = reads;
            work(&watch)
        })
        .await
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
