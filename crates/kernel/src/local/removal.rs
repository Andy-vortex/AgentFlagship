//! Deletes one copy after the user agreed to what was found in it (`check`), the same way for a project they remove and
//! for a copy no project uses any more. The caller has the locks: nobody works on the copy, and nobody reads it.
//!
//! The copy gets another name first (`<id>.deleting`), in one step, so that there is never half a copy under the
//! name of a project. There it is looked through once more, where nobody who knows its first name gets at it: found
//! to be another one than the user agreed to, it gets its name back and stays. Then it is written down that it is being
//! deleted, and only then the first file goes. What a stop in the middle leaves stays, until the user was asked about
//! that as about a whole copy: the yes was for that one time. No start and no other work goes on with it.
//!
//! Until then the user can stop it as well (`watch`). A copy that does not get its name back is still all there: it is
//! shown under the name it has, and can be deleted under it.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use super::check::{self, Check, Place};
use super::cleanup::{self, Name};
use super::files;
use super::notes::{self, Cleared};
use super::publish::blocking;
use super::registry::LocalProject;
use super::strays;
use super::watch::Watch;
use crate::db::Db;
use crate::logging;

/// How often the user is told how much is left, at most.
const COUNT_EVERY: Duration = Duration::from_secs(1);

/// The problem of a project whose deletion was begun and has not come to its end.
pub(super) const FAILED: &str = "LOCAL_PROJECT_DELETE_FAILED";

/// For the user, and for whoever helps them: what the system or git said, long paths.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Why {
    pub said: String,
    pub detail: String,
}

impl Why {
    pub fn new(said: impl Into<String>, detail: impl ToString) -> Why {
        Why { said: said.into(), detail: detail.to_string() }
    }
}

pub(super) enum Outcome {
    Gone,
    /// Not the copy the user agreed to: this one. It is where it was, and nothing is missing.
    Differs(Box<Check>),
    /// Nothing was deleted, for this reason.
    Held(Why),
    /// The user stopped it before the first file went. It is where it was.
    Cancelled,
    /// Some of it is still there, until the user agrees once more.
    Half(String),
}

pub(super) struct Job<'a> {
    pub data_dir: &'a Path,
    pub db: &'a Db,
    pub name: &'a Name,
    pub project: Option<&'a LocalProject>,
    pub now: i64,
    pub watch: &'a Arc<Watch>,
    pub remove: fn(&Path) -> io::Result<()>,
}

/// The deletion of `id` that was stopped in the middle, when some of the copy is still there.
pub(super) fn begun(data_dir: &Path, id: &str) -> Result<Option<Cleared>, Why> {
    let begun = notes::read(data_dir).map_err(|e| Why::new("读不到以前的删除记录", e))?.begun(id).cloned();
    let (Some(name), Some(begun)) = (Name::of(id), begun) else { return Ok(None) };
    let there = files::stands(&name.as_going().path(data_dir)).map_err(|e| Why::new("它的位置不对", e))?;
    Ok(there.then_some(begun))
}

#[cfg(test)]
macro_rules! moment {
    ($job:expr, $at:ident) => {
        cleanup::moment::reached($job.data_dir, cleanup::moment::Stage::$at).await
    };
}
#[cfg(not(test))]
macro_rules! moment {
    ($job:expr, $at:ident) => {};
}

impl Job<'_> {
    /// Looks through the copy that is called `now`, as the one the user was asked about.
    async fn look(&self, now: &Name) -> Option<Check> {
        check::look(self.db, Place { data_dir: self.data_dir, asked: self.name, now }, self.project, self.watch).await
    }

    /// Deletes the copy if it still is the one with the digest `seen`. `begins` is asked right before that is written
    /// down, with everything in place; its error leaves the copy as it was.
    pub async fn carry_out<F>(&self, seen: &str, begins: impl FnOnce() -> F) -> Outcome
    where
        F: Future<Output = Result<(), Why>>,
    {
        let going = self.name.as_going();
        match self.on_disk(is_there).await {
            Ok(true) => {}
            Ok(false) => return self.nothing(seen, begins).await,
            Err(why) => return Outcome::Held(why),
        }
        if let Err(why) = self.on_disk(mark).await {
            return Outcome::Held(why);
        }
        moment!(self, Marked);
        if let Err(why) = self.on_disk(set_aside).await {
            return Outcome::Held(why);
        }
        moment!(self, Renamed);
        self.watch.again();
        let Some(check) = self.look(&going).await else { return self.stopped().await };
        moment!(self, Looked);
        if let Some(why) = check.blocked() {
            return Outcome::Held(self.back().await.err().unwrap_or(why));
        }
        if check.digest() != seen {
            if let Err(why) = self.back().await {
                return Outcome::Held(why);
            }
            return self.look(self.name).await.map_or(Outcome::Cancelled, |check| Outcome::Differs(Box::new(check)));
        }
        if !self.watch.begins(Some(check.whole)) {
            return self.stopped().await;
        }
        let noted = match begins().await {
            Ok(()) => {
                moment!(self, Told);
                self.begin(&check).await
            }
            Err(why) => Err(why),
        };
        if let Err(why) = noted {
            return Outcome::Held(match self.back().await {
                Ok(()) => why,
                Err(more) => Why::new(more.said, format!("{}\n{}", why.said, more.detail)),
            });
        }
        moment!(self, Noted);
        self.finish().await
    }

    async fn stopped(&self) -> Outcome {
        self.back().await.map_or_else(Outcome::Held, |()| Outcome::Cancelled)
    }

    /// There is no copy: an import that never began, or one somebody took away.
    async fn nothing<F>(&self, seen: &str, begins: impl FnOnce() -> F) -> Outcome
    where
        F: Future<Output = Result<(), Why>>,
    {
        let Some(check) = self.look(self.name).await else { return Outcome::Cancelled };
        if check.digest() != seen {
            return Outcome::Differs(Box::new(check));
        }
        begins().await.map_or_else(Outcome::Held, |()| Outcome::Gone)
    }

    async fn on_disk<T: Send + 'static>(&self, work: fn(&Path, &Name) -> Result<T, Why>) -> Result<T, Why> {
        let (data, name) = (self.data_dir.to_path_buf(), self.name.clone());
        blocking(move || work(&data, &name)).await.unwrap_or_else(|error| Err(Why::new("程序内部出错", error)))
    }

    async fn back(&self) -> Result<(), Why> {
        if self.name.is_going() { Ok(()) } else { self.on_disk(put_back).await }
    }

    async fn begin(&self, check: &Check) -> Result<(), Why> {
        let told = match check.found.len() {
            0 => "当时没有查到只在这一份里才有的东西".to_string(),
            n => format!("删之前告诉过你里面还有 {n} 类别处可能没有的东西"),
        };
        let begun = Cleared {
            id: self.name.id.clone(),
            path: self.name.as_whole().path(self.data_dir).to_string_lossy().into_owned(),
            bytes: check.bytes,
            why: format!("{}；{told}", if self.project.is_some() { "你移除项目时删除的" } else { "你在设置里删除的" }),
            at: self.now,
            project: self.project.is_some(),
            done: false,
        };
        let data = self.data_dir.to_path_buf();
        let noted = blocking(move || notes::change(&data, |notes| notes.begin(begun))).await;
        noted.and_then(|noted| noted.map_err(|e| e.to_string())).map_err(|e| Why::new("没法记下要删它", e))
    }

    /// Deletes what the user agreed to a moment ago.
    async fn finish(&self) -> Outcome {
        let counting = tokio::spawn(count_down(self.watch.clone(), self.name.as_going().path(self.data_dir)));
        let done = self.to_the_end().await;
        counting.abort();
        done
    }

    async fn to_the_end(&self) -> Outcome {
        let (data, name, remove) = (self.data_dir.to_path_buf(), self.name.clone(), self.remove);
        let done = blocking(move || {
            let going = name.as_going().path(&data);
            if files::stands(&going).map_err(|e| e.to_string())? {
                cleanup::gone(&going, remove).map_err(|e| e.to_string())?;
            }
            let noted = notes::change(&data, |notes| {
                notes.copies.remove(&name.text());
                notes.copies.remove(&name.as_going().text());
                notes.finish(&name.id);
            });
            if let Err(error) = noted {
                // The next start finds it gone and writes it down then.
                logging::warn("LOCAL", "没法记下内部副本已经删掉", json!({ "copy": name.id, "error": error.to_string() }));
            }
            Ok(())
        });
        done.await.unwrap_or_else(Err).map_or_else(Outcome::Half, |()| Outcome::Gone)
    }
}

fn is_there(data_dir: &Path, name: &Name) -> Result<bool, Why> {
    files::stands(&name.path(data_dir)).map_err(|e| Why::new("它的位置不对", e))
}

/// Tells how much of a deletion is left. It only looks: what deletes stays the one call that takes a whole folder.
async fn count_down(watch: Arc<Watch>, going: std::path::PathBuf) {
    loop {
        let begun = Instant::now();
        let at = going.clone();
        if let Ok(left) = blocking(move || strays::count(&at)).await {
            watch.left(left);
        }
        tokio::time::sleep(COUNT_EVERY.max(begun.elapsed() * 2)).await;
    }
}

/// Marks the copy as one that gets another name without one file of it being gone.
fn mark(data_dir: &Path, name: &Name) -> Result<(), Why> {
    #[cfg(test)]
    cleanup::moment::now(data_dir);
    if name.is_going() {
        return Ok(());
    }
    let going = name.as_going();
    match files::stands(&going.path(data_dir)) {
        Ok(false) => {}
        Ok(true) => {
            let said = format!("旁边还有一份叫 {} 的，请先到设置里「没有项目在用的副本」处理那一份", going.text());
            return Err(Why::new(said, ""));
        }
        Err(error) => return Err(Why::new(format!("旁边的 {} 位置不对", going.text()), error)),
    }
    let marked = notes::change(data_dir, |notes| notes.moved.insert(name.id.clone()));
    marked.map(|_| ()).map_err(|e| Why::new("没法记下要删它", e))
}

/// Gives the marked copy its other name.
fn set_aside(data_dir: &Path, name: &Name) -> Result<(), Why> {
    if name.is_going() {
        return Ok(());
    }
    let going = name.as_going();
    // All of it or nothing: Windows refuses while any program has a file in it open.
    cleanup::again(|| fs::rename(name.path(data_dir), going.path(data_dir))).map_err(|error| {
        let _ = notes::change(data_dir, |notes| notes.moved.remove(&name.id));
        Why::new("有程序正开着它里面的文件，或者没有权限", error)
    })
}

/// For the user: a copy that did not get its name back. It is all there.
pub(super) fn renamed(data_dir: &Path, name: &Name) -> String {
    let going = name.as_going();
    format!("没删成，文件夹现在叫 {}，在 {}", going.text(), going.path(data_dir).display())
}

/// Whether [`set_aside`] is all that happened to the copy, and it has not got its name back.
pub(super) fn is_renamed(data_dir: &Path, name: &Name) -> io::Result<bool> {
    let there = |name: Name| fs::symlink_metadata(name.path(data_dir)).is_ok();
    Ok(!there(name.as_whole()) && there(name.as_going()) && notes::read(data_dir)?.moved.contains(&name.id))
}

/// Takes [`set_aside`] back. When that fails, the mark stays, and the user can try again (`take_back`).
pub(super) fn put_back(data_dir: &Path, name: &Name) -> Result<(), Why> {
    let (whole, going) = (name.as_whole(), name.as_going());
    let stuck = |error: io::Error| Why::new(format!("{}。里面的文件都还在，可以再点一次移除", renamed(data_dir, name)), error);
    #[cfg(test)]
    if cleanup::moment::is_stuck(data_dir) {
        return Err(stuck(io::ErrorKind::PermissionDenied.into()));
    }
    if fs::symlink_metadata(whole.path(data_dir)).is_ok() {
        return Err(stuck(io::ErrorKind::AlreadyExists.into()));
    }
    cleanup::again(|| fs::rename(going.path(data_dir), whole.path(data_dir))).map_err(stuck)?;
    if let Err(error) = notes::change(data_dir, |notes| notes.moved.remove(&name.id)) {
        logging::warn("LOCAL", "没法记下内部副本没有删", json!({ "copy": name.id, "error": error.to_string() }));
    }
    Ok(())
}

/// A copy that was only renamed, by a kernel that was stopped then, gets its name back before the user is asked about it
/// or has it read again. By their click only: a start, a plan or a run leaves the name as it is.
pub(super) fn take_back(data_dir: &Path, name: &Name) -> Result<(), Why> {
    let renamed = is_renamed(data_dir, name).map_err(|e| Why::new("读不到以前的删除记录", e))?;
    if renamed { put_back(data_dir, name) } else { Ok(()) }
}
