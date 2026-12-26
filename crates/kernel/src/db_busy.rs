//! Writes that wait out another process's long write.
//!
//! `Db::call` fails once SQLite's own wait is over. For a question or a click that is right: it can be
//! asked again. What has already happened, a paid answer, a merge, a verdict, cannot; it is stored with
//! [`Db::write_late`].

use std::time::Duration;

use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::Db;
use crate::error::{ApiError, ApiResult};

/// Pauses between attempts when another connection still holds the write lock after this
/// connection's busy timeout; the number of attempts is this length + 1.
pub const BUSY_BACKOFF: [Duration; 4] =
    [Duration::from_millis(100), Duration::from_millis(250), Duration::from_millis(500), Duration::from_millis(1000)];

/// Per-attempt SQLite busy timeout, so 5 attempts hold the database thread for at most ~5 s total
/// (matching the connection's default timeout).
pub const ATTEMPT_BUSY_TIMEOUT: Duration = Duration::from_secs(1);

/// What one of many tries waits for the lock: the database thread is wanted by others meanwhile.
const SOON: Duration = Duration::from_millis(250);

/// Fallback timeout restored if reading the connection's prior `PRAGMA busy_timeout` fails.
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub fn read_busy_timeout_ms(conn: &Connection) -> rusqlite::Result<u64> {
    let ms: i64 = conn.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
    Ok(ms.max(0) as u64)
}

/// Temporarily caps `conn`'s SQLite busy timeout for one attempt and restores it on drop.
pub struct BusyTimeoutGuard<'a> {
    pub conn: &'a mut Connection,
    previous: Duration,
}

impl<'a> BusyTimeoutGuard<'a> {
    pub fn enter(conn: &'a mut Connection, limit: Duration) -> rusqlite::Result<Self> {
        let previous = read_busy_timeout_ms(conn).map(Duration::from_millis).unwrap_or(DEFAULT_BUSY_TIMEOUT);
        conn.busy_timeout(limit.min(previous))?;
        Ok(Self { conn, previous })
    }
}

impl Drop for BusyTimeoutGuard<'_> {
    fn drop(&mut self) {
        let _ = self.conn.busy_timeout(self.previous);
    }
}

pub fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error,
        rusqlite::Error::SqliteFailure(err, _)
            if matches!(err.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

/// Why [`Db::write_late`] stored nothing.
#[derive(Debug)]
pub enum NotStored {
    /// The write lock could not be had, or the database is closed: it may work later.
    NotNow(ApiError),
    /// The job itself failed.
    Refused(ApiError),
}

impl From<NotStored> for ApiError {
    fn from(why: NotStored) -> ApiError {
        let (NotStored::NotNow(error) | NotStored::Refused(error)) = why;
        error
    }
}

impl Db {
    /// Runs `job` in one write transaction and commits it. While another process keeps the write lock it
    /// is tried again after a pause, off the database thread, for some seconds in all. Once `stopping`
    /// says the kernel ends there is one try only, which waits as long as an ordinary write does. Any
    /// other error is final at once. `job` runs only with the lock held, and at most once with success.
    pub async fn write_late<T, F>(&self, stopping: impl Fn() -> bool, job: F) -> Result<T, NotStored>
    where
        T: Send + 'static,
        F: Fn(&Transaction) -> ApiResult<T> + Clone + Send + 'static,
    {
        if !stopping() {
            match self.write_patiently(&stopping, job.clone()).await {
                Err(NotStored::NotNow(_)) if stopping() => {}
                done => return done,
            }
        }
        self.write_last(job).await
    }

    /// The part of [`Db::write_late`] before the kernel ends: no further try once `stopping` says so.
    pub async fn write_patiently<T, F>(&self, stopping: impl Fn() -> bool, job: F) -> Result<T, NotStored>
    where
        T: Send + 'static,
        F: Fn(&Transaction) -> ApiResult<T> + Clone + Send + 'static,
    {
        let mut pauses = BUSY_BACKOFF.iter();
        loop {
            let busy = match self.write_once(ATTEMPT_BUSY_TIMEOUT, job.clone()).await {
                Err(NotStored::NotNow(busy)) => busy,
                done => return done,
            };
            match pauses.next() {
                Some(pause) if !stopping() => tokio::time::sleep(*pause).await,
                _ => return Err(NotStored::NotNow(busy)),
            }
        }
    }

    /// One short try, for a caller that comes again.
    pub async fn write_soon<T, F>(&self, job: F) -> Result<T, NotStored>
    where
        T: Send + 'static,
        F: Fn(&Transaction) -> ApiResult<T> + Send + 'static,
    {
        self.write_once(SOON, job).await
    }

    /// The one try of a kernel that ends.
    pub async fn write_last<T, F>(&self, job: F) -> Result<T, NotStored>
    where
        T: Send + 'static,
        F: Fn(&Transaction) -> ApiResult<T> + Send + 'static,
    {
        self.write_once(DEFAULT_BUSY_TIMEOUT, job).await
    }

    async fn write_once<T, F>(&self, limit: Duration, job: F) -> Result<T, NotStored>
    where
        T: Send + 'static,
        F: Fn(&Transaction) -> ApiResult<T> + Send + 'static,
    {
        let tried = self.call(move |conn| {
            let guard = BusyTimeoutGuard::enter(conn, limit)?;
            // The lock is taken here, so nothing after this line can find it taken.
            let tx = match guard.conn.transaction_with_behavior(TransactionBehavior::Immediate) {
                Ok(tx) => tx,
                Err(error) if is_busy(&error) => return Ok(Err(NotStored::NotNow(error.into()))),
                Err(error) => return Ok(Err(NotStored::Refused(error.into()))),
            };
            let done = job(&tx).and_then(|out| {
                tx.commit()?;
                Ok(out)
            });
            Ok(done.map_err(NotStored::Refused))
        });
        tried.await.unwrap_or_else(|closed| Err(NotStored::NotNow(closed)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Taken {
        _dir: crate::util::TestDir,
        db: Db,
        other: Connection,
    }

    /// A database whose write lock another connection holds.
    fn taken(label: &str) -> Taken {
        let dir = crate::util::test_dir(label);
        let db = Db::start(crate::db::open_database(&dir).unwrap().conn);
        let other = crate::db::open_database(&dir).unwrap().conn;
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        Taken { _dir: dir, db, other }
    }

    async fn quick(db: &Db) {
        db.call(|conn| Ok(conn.busy_timeout(Duration::ZERO)?)).await.unwrap();
    }

    fn put(tx: &Transaction) -> ApiResult<()> {
        tx.execute("INSERT INTO app_settings (key, value_json, updated_at) VALUES ('late', '1', 1)", [])?;
        Ok(())
    }

    async fn stored(db: &Db) -> i64 {
        db.call(|conn| Ok(conn.query_row("SELECT count(*) FROM app_settings WHERE key = 'late'", [], |r| r.get(0))?)).await.unwrap()
    }

    /// The lock is given back while the write is between two attempts: it is stored, once.
    #[tokio::test]
    async fn a_late_write_outlasts_another_writer() {
        let t = taken("db-late-waits");
        quick(&t.db).await;
        assert!(t.db.call(|conn| put(&conn.transaction()?)).await.is_err(), "an ordinary write fails");
        let (asked, other) = (AtomicUsize::new(0), std::sync::Mutex::new(t.other));
        // Asked after every failed attempt.
        let stopping = || {
            if asked.fetch_add(1, Ordering::SeqCst) == 2 {
                other.lock().unwrap().execute_batch("COMMIT").unwrap();
            }
            false
        };
        t.db.write_late(stopping, put).await.unwrap();
        assert_eq!((asked.load(Ordering::SeqCst), stored(&t.db).await), (3, 1));
    }

    /// Bounded: it ends with an error while the lock stays taken, at once when the kernel ends.
    #[tokio::test]
    async fn a_late_write_gives_up() {
        let t = taken("db-late-gives-up");
        quick(&t.db).await;
        // Asked at the start, before every pause, and at the end.
        for (ends, times) in [(false, BUSY_BACKOFF.len() + 2), (true, 1)] {
            let asked = AtomicUsize::new(0);
            let stopping = || {
                asked.fetch_add(1, Ordering::SeqCst);
                ends
            };
            assert!(matches!(t.db.write_late(stopping, put).await, Err(NotStored::NotNow(_))));
            assert_eq!(asked.load(Ordering::SeqCst), times);
        }
        t.other.execute_batch("COMMIT").unwrap();
        assert_eq!(stored(&t.db).await, 0);
    }

    /// An error of the job itself is not a matter of waiting, and leaves nothing behind.
    #[tokio::test]
    async fn a_failing_job_runs_once_and_stores_nothing() {
        let t = taken("db-late-job-fails");
        t.other.execute_batch("COMMIT").unwrap();
        let runs = Arc::new(AtomicUsize::new(0));
        let count = runs.clone();
        let job = move |tx: &Transaction| -> ApiResult<()> {
            count.fetch_add(1, Ordering::SeqCst);
            put(tx)?;
            Err(ApiError::conflict("no", None))
        };
        assert!(matches!(t.db.write_late(|| false, job).await, Err(NotStored::Refused(e)) if e.message == "no"));
        assert_eq!((runs.load(Ordering::SeqCst), stored(&t.db).await), (1, 0));
    }

    /// Many short tries, but the only one of a kernel that ends waits as long as any other write.
    #[tokio::test]
    async fn the_last_try_waits_as_long_as_an_ordinary_write() {
        let t = taken("db-late-last");
        t.other.execute_batch("COMMIT").unwrap();
        for (ends, limit) in [(false, ATTEMPT_BUSY_TIMEOUT), (true, Duration::from_secs(5))] {
            let waits = t.db.write_late(|| ends, |tx: &Transaction| Ok(read_busy_timeout_ms(tx)?)).await.unwrap();
            assert_eq!(Duration::from_millis(waits), limit, "ending: {ends}");
        }
    }

    /// The kernel begins to end between two tries: there is one more, with the long wait.
    #[tokio::test]
    async fn a_kernel_that_ends_meanwhile_tries_once_more() {
        let t = taken("db-late-ends");
        quick(&t.db).await;
        let (asked, other) = (AtomicUsize::new(0), std::sync::Mutex::new(t.other));
        let stopping = || {
            let times = asked.fetch_add(1, Ordering::SeqCst);
            if times == 1 {
                other.lock().unwrap().execute_batch("COMMIT").unwrap();
            }
            times > 0
        };
        assert!(t.db.write_late(stopping, put).await.is_ok());
        assert_eq!((asked.load(Ordering::SeqCst), stored(&t.db).await), (3, 1));
    }
}
