//! `LEDGER_APPENDED` for entries written inside another job's transaction (salaries are written by
//! `runs::save_run`, in whatever transaction its caller holds). The writer only notes the entry on
//! the database thread; after each job, once no transaction is open, the database thread hands the
//! notes to the forwarder, which reads the rows back in a later job and broadcasts only what was
//! committed. rusqlite is built without its `hooks` feature, so there is no commit hook to use.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::error::ApiResult;
use crate::logging;
use crate::server::Shared;

/// One ledger row written by a job: its id and its unique key. An id rolled back and reused by a
/// later entry with another key does not match; one reused by a retry of the same entry (same key)
/// does, and `Announced` makes sure such a row is still announced only once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Appended {
    pub id: i64,
    pub entry_key: String,
}

thread_local! {
    static PENDING: RefCell<Vec<Appended>> = const { RefCell::new(Vec::new()) };
}

static SINK: Mutex<Option<mpsc::UnboundedSender<Vec<Appended>>>> = Mutex::new(None);

/// Notes a ledger row just inserted on this thread's connection.
pub fn note_appended(id: i64, entry_key: &str) {
    PENDING.with(|pending| pending.borrow_mut().push(Appended { id, entry_key: entry_key.to_string() }));
}

/// Takes the notes made on this thread so far (tests read what a writer noted).
#[cfg(test)]
pub fn take_pending() -> Vec<Appended> {
    PENDING.with(|pending| std::mem::take(&mut *pending.borrow_mut()))
}

/// Called by the database thread after every job. While a transaction is still open on `conn`
/// the notes wait for the job that ends it. Without a forwarder (the `--mcp-stdio` process,
/// tests) the notes are dropped.
pub fn hand_off(conn: &Connection) {
    if !conn.is_autocommit() {
        return;
    }
    let batch = PENDING.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
    if batch.is_empty() {
        return;
    }
    if let Some(sink) = SINK.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        let _ = sink.send(batch);
    }
}

/// Makes `hand_off` deliver to a new channel (replacing any earlier one).
fn install() -> mpsc::UnboundedReceiver<Vec<Appended>> {
    let (sender, receiver) = mpsc::unbounded_channel();
    *SINK.lock().unwrap_or_else(|p| p.into_inner()) = Some(sender);
    receiver
}

/// The forwarder's memory of the ledger ids it has announced. A note left by a transaction that
/// was rolled back can match the row a successful retry wrote afterwards (AUTOINCREMENT hands the
/// rolled-back id out again and the key is the same), so the stale note and the retry's own note
/// both point at it; whichever is read first announces it, the other is skipped. Committed ids are
/// never reused, so remembering ids is enough.
#[derive(Debug, Default)]
pub struct Announced(HashSet<i64>);

impl Announced {
    /// The `LEDGER_APPENDED` for `batch` without the entries announced before, or `None`.
    pub fn event(&mut self, conn: &Connection, batch: &[Appended]) -> ApiResult<Option<Value>> {
        let fresh: Vec<Appended> = batch.iter().filter(|a| !self.0.contains(&a.id)).cloned().collect();
        let event = super::ledger::appended_event(conn, &fresh)?;
        if let Some(event) = &event {
            for entry in event["entries"].as_array().into_iter().flatten() {
                if let Some(id) = entry["id"].as_i64() {
                    self.0.insert(id);
                }
            }
        }
        Ok(event)
    }
}

/// Starts the forwarder: every handed-over batch is read back on the database thread and, when
/// anything of it was committed, broadcast to every connection as one event.
pub fn start(state: &Shared) {
    let mut batches = install();
    let state = state.clone();
    let announced = Arc::new(Mutex::new(Announced::default()));
    tokio::spawn(async move {
        while let Some(batch) = batches.recv().await {
            let announced = announced.clone();
            let read = move |conn: &mut Connection| announced.lock().unwrap_or_else(|p| p.into_inner()).event(conn, &batch);
            match state.db.call(read).await {
                Ok(Some(event)) => state.hub.broadcast(&event),
                Ok(None) => {}
                Err(error) => logging::warn("WORLD", "读取新记账失败，未广播", json!({ "error": error.message })),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The only test that installs the process-wide sink.
    #[tokio::test]
    async fn notes_are_handed_over_after_the_job_that_commits_them() {
        let mut batches = install();
        let db = crate::db::Db::start(Connection::open_in_memory().unwrap());
        let appended = |id: i64| Appended { id, entry_key: format!("salary:r:{id}") };

        db.call(|_| {
            note_appended(1, "salary:r:1");
            note_appended(2, "salary:r:2");
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(batches.recv().await, Some(vec![appended(1), appended(2)]));

        // A transaction left open by one job keeps its notes until the job that ends it.
        db.call(|conn| {
            conn.execute_batch("BEGIN")?;
            note_appended(3, "salary:r:3");
            Ok(())
        })
        .await
        .unwrap();
        db.call(|_| Ok(())).await.unwrap();
        db.call(|conn| {
            note_appended(4, "salary:r:4");
            conn.execute_batch("COMMIT")?;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(batches.recv().await, Some(vec![appended(3), appended(4)]), "nothing was sent while the transaction was open");

        // Notes made off the database thread stay on their own thread.
        note_appended(9, "salary:r:9");
        db.call(|_| {
            note_appended(5, "salary:r:5");
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(batches.recv().await, Some(vec![appended(5)]));
        assert!(batches.try_recv().is_err());
        db.close();
    }

    /// A purchase whose transaction rolled back left its note; the client retried, the retry got
    /// the same id and key. Announced once, from whichever note is read first.
    #[test]
    fn a_stale_note_and_the_retry_announce_the_row_once() {
        use crate::world::ledger::{self, Detail, NewEntry};
        let mut conn = crate::util::test_conn("world-events-stale");
        let entry = |key: &str| NewEntry {
            entry_key: key.into(),
            agent_id: Some("codex"),
            gross: 100,
            member_delta: 90,
            treasury_delta: 10,
            detail: Detail::Salary {
                run_id: "r",
                task_id: "t",
                session_id: "s",
                task_title: "t",
                base_tier: 1,
                rework_count: 0,
                final_tier: 1,
                treasury_pct: 10,
            },
            created_at: 1,
        };
        let tx = conn.transaction().unwrap();
        let stale = ledger::append(&tx, &entry("salary:r:t")).unwrap().unwrap();
        tx.rollback().unwrap();
        let fresh = ledger::append(&conn, &entry("salary:r:t")).unwrap().unwrap();
        assert_eq!(stale, fresh, "the retry got the rolled-back id and the same key");
        let mut announced = Announced::default();
        let first = announced.event(&conn, std::slice::from_ref(&stale)).unwrap().expect("the committed row is announced");
        assert_eq!(first["entries"].as_array().unwrap().len(), 1);
        assert_eq!(announced.event(&conn, std::slice::from_ref(&fresh)).unwrap(), None, "not a second time");
        // A later entry is announced as usual.
        let next = ledger::append(&conn, &entry("salary:r:u")).unwrap().unwrap();
        let later = announced.event(&conn, &[fresh.clone(), next.clone()]).unwrap().unwrap();
        assert_eq!(later["entries"].as_array().unwrap().iter().map(|e| e["id"].as_i64().unwrap()).collect::<Vec<_>>(), vec![next.id]);
    }
}
