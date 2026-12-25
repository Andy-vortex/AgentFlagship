//! What the user says to a member at work (`intervene` with `action: input`): once, or not at all.
//!
//! - A line that waited longer than [`TYPE_WITHIN`] is not typed any more, and the sender is told so at
//!   that moment, whatever the database is doing. So nobody who gave up waiting gets it typed later.
//! - A line that carries a number (`inputId`) is typed once per thread, however often it is sent: the
//!   sender who does not know whether it arrived can send it again. The numbers are kept with the running
//!   worker, across its attempts, and go with it. An attempt is a process of its own: when the one that got the
//!   line is over, the answer says so (`earlier_run`), and only a new number reaches the next one.

use std::collections::VecDeque;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::time::Duration;

use serde_json::Value;
use tokio::time::{Instant, timeout_at};

use super::control::type_to_member;
use super::managed::get_thread;
use crate::error::{ApiError, ApiResult};
use crate::pty::Reader;
use crate::server::Shared;

/// Counted from the arrival of the request until the write begins. The page waits 15 s for an answer
/// (`ANSWER_LIMIT_MS`, packages/ui/src/components/injectionDrafts.ts); the 5 s left are for the write and
/// the way back: a Windows console takes about 1.3 MB/s, so 5 s are millions of characters.
pub const TYPE_WITHIN: Duration = Duration::from_secs(10);

/// Counted from the arrival of the request until its answer, when the member's process does not take what is written: then
/// nobody knows whether it gets the line. The write itself cannot be taken back; until it is over the worker takes no
/// other line, and the line keeps its number. One second is left of the 15 s of the page for the way.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(14);

/// Numbers remembered per worker. A line is sent again right after it was given up, not 64 lines later.
const REMEMBERED: usize = 64;

pub struct Line<'a> {
    pub text: &'a str,
    pub id: Option<&'a str>,
    pub received: Instant,
}

/// The member's process has the line.
#[derive(Debug)]
pub struct Said {
    pub thread: Value,
    /// It had it before: nothing was typed this time.
    pub repeated: bool,
    /// The process that had it is over or being stopped; the member as it runs now has not got it.
    pub earlier_run: bool,
}

/// The lines a worker's process was given, by number.
#[derive(Default)]
pub struct Lines(VecDeque<Kept>);

struct Kept {
    id: String,
    text: u64,
    /// The process ended right after the write.
    unconfirmed: bool,
    reader: Option<Reader>,
}

fn digest(text: &str) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(text)
}

impl Lines {
    fn find(&self, id: &str) -> Option<&Kept> {
        self.0.iter().find(|kept| kept.id == id)
    }

    fn keep(&mut self, id: &str, text: &str, unconfirmed: bool, reader: Option<Reader>) {
        if self.0.len() == REMEMBERED {
            self.0.pop_front();
        }
        self.0.push_back(Kept { id: id.into(), text: digest(text), unconfirmed, reader });
    }
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub async fn say(state: &Shared, thread_id: &str, line: Line<'_>) -> ApiResult<Said> {
    if line.id.is_some_and(|id| !valid_id(id)) {
        return Err(ApiError::bad_request("inputId 只能是 1 到 64 个字母、数字或连字符", "INVALID_INTERVENE"));
    }
    let deadline = line.received + TYPE_WITHIN;
    let missing = || ApiError::not_found(format!("Thread not found: {thread_id}"), None);
    let read = timeout_at(deadline, get_thread(state, thread_id)).await;
    let rt = state.orchestrator.registry().runtime(thread_id);
    // Held until the outcome is known: the same line sent meanwhile waits here and then finds it. Nothing
    // is written down when nothing was typed, so a line that failed can be sent again.
    let mut lines = match &rt {
        Some(rt) => match timeout_at(deadline, rt.lines.clone().lock_owned()).await {
            Ok(lines) => Some(lines),
            // The line being typed may be this very one: only without a number is it certainly another.
            Err(_) => return Err(if line.id.is_some() { pending() } else { too_late() }),
        },
        None => None,
    };
    if let Some(id) = line.id
        && let Some(kept) = lines.as_ref().and_then(|lines| lines.find(id))
    {
        if kept.text != digest(line.text) {
            return Err(ApiError::bad_request("这个 inputId 已经用在另一条上了", "INVALID_INTERVENE"));
        }
        if kept.unconfirmed {
            return Err(unconfirmed());
        }
        let earlier_run = !kept.reader.as_ref().is_some_and(|reader| state.pty.still_at_work(thread_id, reader));
        drop(lines);
        let thread = match read {
            Ok(thread) => thread,
            Err(_) => get_thread(state, thread_id).await,
        };
        return Ok(Said { thread: seen(state, thread.ok_or_else(missing)?), repeated: true, earlier_run });
    }
    let Ok(thread) = read else { return Err(too_late()) };
    let thread = thread.ok_or_else(missing)?;
    // On a task of its own: it goes on, and keeps `lines`, when the sender has gone or has been answered.
    let typing = tokio::spawn({
        let (state, thread, text, id) = (state.clone(), thread.clone(), line.text.to_string(), line.id.map(str::to_string));
        async move {
            let (typed, reader) = type_to_member(&state, &thread, rt.as_deref(), &text, move || Instant::now() < deadline).await;
            let is_unconfirmed = typed.as_ref().is_err_and(|e| e.code == Some(UNCONFIRMED));
            if let (Some(id), Some(lines)) = (id, lines.as_mut())
                && (typed.is_ok() || is_unconfirmed)
            {
                lines.keep(&id, &text, is_unconfirmed, reader);
            }
            typed
        }
    });
    match timeout_at(line.received + ANSWER_WITHIN, typing).await {
        Ok(typed) => typed.map_err(|e| ApiError::internal(format!("typing for a member: {e}")))??,
        Err(_) => return Err(being_written()),
    }
    // As it was read before: typing changes nothing in it, and reading it again could take any time.
    Ok(Said { thread: seen(state, thread), repeated: false, earlier_run: false })
}

fn seen(state: &Shared, mut thread: Value) -> Value {
    super::exit_confirm::overlay_thread(state, &mut thread);
    thread
}

const UNCONFIRMED: &str = "THREAD_INPUT_UNCONFIRMED";

pub(super) fn unconfirmed() -> ApiError {
    ApiError::conflict("成员随即结束了，不确定有没有读到这条", Some(UNCONFIRMED))
}

fn pending() -> ApiError {
    let why = "前面还有一条正在写，这一次没有打字；这句有没有送到，以还在写的那条为准";
    ApiError::conflict(why, Some("THREAD_INPUT_PENDING"))
}

fn being_written() -> ApiError {
    let why = "成员还没有把这条收下，写入还没结束；这句有没有送到，以这次写入为准";
    ApiError::conflict(why, Some("THREAD_INPUT_WRITING"))
}

pub(super) fn too_late() -> ApiError {
    let why = format!("本地服务太忙，{} 秒内没轮到这条，没有送", TYPE_WITHIN.as_secs());
    ApiError::conflict(why, Some("THREAD_INPUT_TOO_LATE"))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::super::exit_confirm::{clear_for_test, test_state};
    use super::super::member_fixture_tests::{HANGS, Stuck, node, stored_thread, working};
    use super::*;

    /// Says back every line it gets.
    const ECHO: &str = "let b='';process.stdin.on('data',d=>{b+=d;for(let i;(i=b.search(/[\\r\\n]/))>=0;){const l=b.slice(0,i);\
        b=b.slice(i+1);if(l)console.log('got:'+l+';');}});console.log('ready');setInterval(()=>{},1000)";

    type Answer = Result<bool, (u16, Option<&'static str>)>;

    /// Whether it was a repeat, or the refusal.
    async fn send(state: &Shared, tid: &str, text: &str, id: Option<&str>) -> Answer {
        send_at(state, tid, text, id, Instant::now()).await
    }

    async fn send_at(state: &Shared, tid: &str, text: &str, id: Option<&str>, received: Instant) -> Answer {
        say(state, tid, Line { text, id, received }).await.map(|s| s.repeated).map_err(|e| (e.status.as_u16(), e.code))
    }

    /// How often the member got `text`, up to a line of its own said now.
    async fn got(state: &Shared, tid: &str, text: &str) -> usize {
        let end = format!("end{}", crate::util::uuid_prefix(8));
        assert_eq!(send(state, tid, &end, None).await, Ok(false));
        let heard = |what: &str| state.pty.scrollback(tid).unwrap_or_default().matches(&format!("got:{what};")).count();
        for _ in 0..3000 {
            if heard(&end) > 0 {
                return heard(text);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the member did not get the last line: {:?}", state.pty.scrollback(tid));
    }

    async fn member(state: &Shared, tag: &str) -> String {
        let (tid, _) = stored_thread(state, tag, "RUNNING").await;
        working(state, &tid);
        state.pty.create(node(&tid, ECHO)).unwrap();
        tid
    }

    async fn end(state: &Shared) {
        state.pty.abandon_all(Duration::from_secs(10)).await;
        clear_for_test(state);
    }

    #[tokio::test]
    async fn a_numbered_line_is_typed_once_however_often_it_is_sent() {
        let (_dir, state) = test_state("say-once");
        let tid = member(&state, "once").await;
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, Ok(false));
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, Ok(true));
        // A number stands for one line; the same words under another number, or none, are another line.
        assert_eq!(send(&state, &tid, "two", Some("a-1")).await, Err((400, Some("INVALID_INTERVENE"))));
        assert_eq!(got(&state, &tid, "one").await, 1);
        assert_eq!(got(&state, &tid, "two").await, 0);
        assert_eq!(send(&state, &tid, "one", Some("a-2")).await, Ok(false));
        assert_eq!(send(&state, &tid, "one", None).await, Ok(false));
        assert_eq!(send(&state, &tid, "one", None).await, Ok(false));
        assert_eq!(got(&state, &tid, "one").await, 4);
        for bad in ["", "a b", &"x".repeat(65)] {
            assert_eq!(send(&state, &tid, "one", Some(bad)).await, Err((400, Some("INVALID_INTERVENE"))), "{bad}");
        }
        end(&state).await;
    }

    #[tokio::test]
    async fn sent_several_times_at_once_it_is_typed_once_and_each_is_answered() {
        let (_dir, state) = test_state("say-at-once");
        let tid = member(&state, "at-once").await;
        let one = || send(&state, &tid, "one", Some("a-1"));
        let answers = tokio::join!(one(), one(), one(), one());
        let mut answers = [answers.0, answers.1, answers.2, answers.3].map(|a| a.expect("each is told that the member has it"));
        answers.sort();
        assert_eq!(answers, [false, true, true, true]);
        assert_eq!(got(&state, &tid, "one").await, 1);
        end(&state).await;
    }

    // What the acceptor saw: the database held up for longer than the page waits, the line sent again meanwhile.
    #[tokio::test]
    async fn a_line_held_up_by_the_database_is_given_up_in_time_and_arrives_once_when_sent_again() {
        let (_dir, state) = test_state("say-held-up");
        let tid = member(&state, "held-up").await;
        assert_eq!(send(&state, &tid, "zero", Some("a-0")).await, Ok(false));
        let (release, held) = mpsc::channel::<()>();
        let (busy, is_busy) = tokio::sync::oneshot::channel();
        let db = state.clone();
        let holding = tokio::spawn(async move {
            let hold = move |_: &mut rusqlite::Connection| {
                let _ = busy.send(());
                let _ = held.recv();
                Ok(())
            };
            db.db.call(hold).await
        });
        is_busy.await.unwrap();
        // The clock jumps to whatever is waited for: the limit of the line, or an hour if it has none.
        tokio::time::pause();
        let sent = Instant::now();
        let both = async { tokio::join!(send(&state, &tid, "one", Some("a-1")), send(&state, &tid, "one", Some("a-1"))) };
        let answers = tokio::time::timeout(Duration::from_secs(3600), both).await;
        let late = Err((409, Some("THREAD_INPUT_TOO_LATE")));
        assert_eq!(answers, Ok((late, late)), "answered while the database is still held up");
        assert_eq!(sent.elapsed().as_secs(), TYPE_WITHIN.as_secs());
        // What the member has already is not called "not sent", however long it takes to say so.
        let known = send(&state, &tid, "zero", Some("a-0"));
        let freeing = async {
            tokio::time::sleep(TYPE_WITHIN * 2).await;
            tokio::time::resume();
            release.send(()).unwrap();
        };
        assert_eq!(tokio::join!(known, freeing).0, Ok(true));
        holding.await.unwrap().unwrap();
        assert_eq!(got(&state, &tid, "one").await, 0, "given up is given up");
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, Ok(false));
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, Ok(true));
        assert_eq!(got(&state, &tid, "one").await, 1);
        end(&state).await;
    }

    // Both lines have been waiting for their turn to be written: another write takes long.
    #[tokio::test]
    async fn up_to_the_limit_a_line_is_typed_and_from_then_on_it_is_not() {
        let (_dir, state) = test_state("say-limit");
        let tid = member(&state, "limit").await;
        let rt = state.orchestrator.registry().runtime(&tid).unwrap();
        let mut answers = vec![];
        for (text, waited) in [("before", TYPE_WITHIN - Duration::from_millis(1)), ("after", TYPE_WITHIN)] {
            let release = state.pty.hold_input_for_test(&tid);
            let received = Instant::now();
            let sending = async {
                let line = Line { text, id: Some(text), received };
                say(&state, &tid, line).await.map(|s| s.repeated).map_err(|e| e.code)
            };
            let turn = async {
                // The task was read from the database once the numbers are taken.
                for tries in 0.. {
                    if rt.lines.try_lock().is_err() {
                        break;
                    }
                    assert!(tries < 5000, "the numbers are not held while the line waits to be written");
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                tokio::time::pause();
                tokio::time::advance(received + waited - Instant::now()).await;
                release.send(()).unwrap();
            };
            answers.push(tokio::join!(sending, turn).0);
            tokio::time::resume();
        }
        assert_eq!(answers, [Ok(false), Err(Some("THREAD_INPUT_TOO_LATE"))]);
        assert_eq!((got(&state, &tid, "before").await, got(&state, &tid, "after").await), (1, 0));
        end(&state).await;
    }

    #[tokio::test]
    async fn a_line_that_could_not_be_written_may_be_sent_again_under_its_number() {
        let (_dir, state) = test_state("say-failed");
        let (tid, _) = stored_thread(&state, "failed", "RUNNING").await;
        working(&state, &tid);
        let refused = Err((409, Some("THREAD_NOT_RECEIVING")));
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, refused, "no terminal yet");
        state.pty.create(node(&tid, ECHO)).unwrap();
        let input = state.pty.take_input_for_test(&tid);
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, refused, "the write fails");
        state.pty.give_input_for_test(&tid, input);
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, Ok(false));
        assert_eq!(got(&state, &tid, "one").await, 1);
        end(&state).await;
    }

    // The process ended right after the write: asked again, that is still all the kernel knows.
    #[tokio::test]
    async fn a_line_nobody_can_be_sure_about_stays_so_when_it_is_sent_again() {
        let left: Arc<std::sync::OnceLock<(crate::pty::PtyManager, String)>> = Arc::default();
        let asked = left.clone();
        let after_typing: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let (pty, tid) = asked.get().unwrap();
            for _ in 0..2000 {
                if pty.leader_left_for_test(tid) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("the process did not exit");
        });
        let hooks = crate::pty::TestHooks { after_typing: Some(after_typing), ..Default::default() };
        let make = |events| crate::pty::PtyManager::with_test_tuning(events, crate::pty::ConfirmTiming::DEFAULT, hooks);
        let (_dir, state) = super::super::exit_confirm::test_state_with_pty("say-unsure", make);
        let (tid, _) = stored_thread(&state, "unsure", "RUNNING").await;
        working(&state, &tid);
        let _ = left.set((state.pty.clone(), tid.clone()));
        state.pty.create(node(&tid, "process.stdin.on('data',()=>process.exit(0));setInterval(()=>{},1000)")).unwrap();
        let unsure = Err((409, Some(UNCONFIRMED)));
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, unsure);
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, unsure);
        end(&state).await;
    }

    #[test]
    fn the_numbers_kept_are_the_latest_and_know_the_uncertain_ones() {
        let mut lines = Lines::default();
        for n in 0..=REMEMBERED {
            lines.keep(&format!("a-{n}"), "one", n == 5, None);
        }
        assert!(lines.find("a-0").is_none() && lines.find("a-1").is_some());
        assert!(lines.find("a-5").unwrap().unconfirmed && !lines.find("a-6").unwrap().unconfirmed);
        assert_eq!(lines.0.len(), REMEMBERED);
    }

    // One line takes long to write; the others wait for it, and none of them longer than the limit.
    // The answer does not wait for a process that takes nothing. The write goes on: until it is over the line keeps its
    // number and its place, so that it is not typed a second time.
    #[tokio::test]
    async fn a_line_that_the_member_does_not_take_is_answered_in_time_and_typed_once() {
        let (_dir, state) = test_state("say-stuck");
        let tid = member(&state, "stuck").await;
        for (text, number) in [("one", Some("a-1")), ("two", None)] {
            let input = state.pty.take_input_for_test(&tid);
            let mut stuck = Stuck::put(&state.pty, &tid);
            let received = Instant::now();
            let (st, id) = (state.clone(), tid.clone());
            let sending = tokio::spawn(async move { send_at(&st, &id, text, number, received).await });
            stuck.begun().await;
            tokio::time::pause();
            tokio::time::advance(ANSWER_WITHIN - Duration::from_millis(1) - received.elapsed()).await;
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            assert!(!sending.is_finished(), "{text}: not before the limit");
            tokio::time::advance(Duration::from_millis(2)).await;
            assert_eq!(sending.await.unwrap(), Err((409, Some("THREAD_INPUT_WRITING"))), "{text}");
            tokio::time::resume();
            // Sent again, it waits for the write that is under way, and finds that the member has it.
            let again = send(&state, &tid, text, Some("a-1"));
            let release = async {
                tokio::task::yield_now().await;
                stuck.release.send(()).unwrap();
            };
            if number.is_some() {
                assert_eq!(tokio::join!(again, release).0, Ok(true));
            } else {
                release.await;
                let rt = state.orchestrator.registry().runtime(&tid).unwrap();
                drop(rt.lines.lock().await);
            }
            let written = String::from_utf8(stuck.written.lock().unwrap().clone()).unwrap();
            assert_eq!(written.matches(text).count(), 1, "{written:?}");
            state.pty.give_input_for_test(&tid, input);
        }
        end(&state).await;
    }

    // Stopped while it takes nothing: nobody waits for the write, and in the end the line is not called handed over.
    #[tokio::test]
    async fn a_member_is_aborted_while_a_line_is_being_written_to_it() {
        let (_dir, state) = test_state("say-aborted");
        let tid = member(&state, "aborted").await;
        let mut stuck = Stuck::put(&state.pty, &tid);
        let (st, id) = (state.clone(), tid.clone());
        // The limit of the answer is not what this is about: it comes in an hour.
        let received = Instant::now() + Duration::from_secs(3600);
        let sending = tokio::spawn(async move { send_at(&st, &id, "one", Some("a-1"), received).await });
        stuck.begun().await;
        let ended = async {
            let thread = super::super::control::intervene(&state, &tid, "abort", None).await.unwrap();
            assert_eq!(thread["status"], "FAILED");
            state.pty.stop(&tid).await;
        };
        tokio::time::timeout(HANGS / 2, ended).await.expect("it is over while the write goes on");
        assert_eq!(state.pty.session_of(&tid), None);
        assert!(!sending.is_finished());
        stuck.release.send(()).unwrap();
        assert_eq!(sending.await.unwrap(), Err((409, Some("THREAD_INPUT_UNCONFIRMED"))));
        end(&state).await;
    }

    // Whoever sent it is gone before the write is over: it is written all the same, and known.
    #[tokio::test]
    async fn a_line_whose_sender_has_gone_keeps_its_number() {
        let (_dir, state) = test_state("say-gone");
        let tid = member(&state, "gone").await;
        let input = state.pty.take_input_for_test(&tid);
        let mut stuck = Stuck::put(&state.pty, &tid);
        let (st, id) = (state.clone(), tid.clone());
        let sending = tokio::spawn(async move { send(&st, &id, "one", Some("a-1")).await });
        stuck.begun().await;
        sending.abort();
        assert!(sending.await.unwrap_err().is_cancelled());
        let release = async {
            tokio::task::yield_now().await;
            stuck.release.send(()).unwrap();
        };
        assert_eq!(tokio::join!(send(&state, &tid, "one", Some("a-1")), release).0, Ok(true));
        state.pty.give_input_for_test(&tid, input);
        assert_eq!(got(&state, &tid, "one").await, 0, "only into the stand-in");
        end(&state).await;
    }

    #[tokio::test]
    async fn behind_a_line_being_written_the_wait_ends_in_time_and_nobody_is_told_more_than_is_known() {
        let (_dir, state) = test_state("say-behind");
        let tid = member(&state, "behind").await;
        let rt = state.orchestrator.registry().runtime(&tid).unwrap();
        let release = state.pty.hold_input_for_test(&tid);
        let (st, id) = (state.clone(), tid.clone());
        let first = tokio::spawn(async move { send(&st, &id, "one", Some("a-1")).await });
        for tries in 0.. {
            if rt.lines.try_lock().is_err() {
                break;
            }
            assert!(tries < 5000, "the first line does not get to its write");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::time::pause();
        let received = Instant::now();
        let behind = |text: &'static str, number: Option<&'static str>| {
            let (st, id) = (state.clone(), tid.clone());
            tokio::spawn(async move { send_at(&st, &id, text, number, received).await })
        };
        let waiting = [behind("one", Some("a-1")), behind("two", Some("a-2")), behind("three", None)];
        // Whoever has run by now has asked the database, and has the answer when a later question has one. The
        // clock moves only by hand: the first line's write is at work on a thread of its own.
        let settle = async || {
            for _ in 0..3 {
                for _ in 0..20 {
                    tokio::task::yield_now().await;
                }
                state.db.call(|_| Ok(())).await.unwrap();
            }
        };
        settle().await;
        tokio::time::advance(TYPE_WITHIN - Duration::from_millis(1)).await;
        settle().await;
        assert!(waiting.iter().all(|w| !w.is_finished()), "not before the limit");
        // The limit itself, and the one tick by which a timer that is not set on a whole millisecond is rounded up.
        tokio::time::advance(Duration::from_millis(2)).await;
        settle().await;
        assert!(waiting.iter().all(|w| w.is_finished()), "while the first one is still being written");
        let mut answers = vec![];
        for one in waiting {
            answers.push(one.await.unwrap());
        }
        let refused = |code| Err((409, Some(code)));
        assert_eq!(answers, [refused("THREAD_INPUT_PENDING"), refused("THREAD_INPUT_PENDING"), refused("THREAD_INPUT_TOO_LATE")]);
        tokio::time::resume();
        release.send(()).unwrap();
        // It had begun to wait for its turn before the clock was moved, so it is given up as well: by its own answer.
        assert_eq!(first.await.unwrap(), refused("THREAD_INPUT_TOO_LATE"));
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, Ok(false), "still to be sent, under its number");
        for (text, times) in [("one", 1), ("two", 0), ("three", 0)] {
            assert_eq!(got(&state, &tid, text).await, times, "{text}");
        }
        end(&state).await;
    }

    #[tokio::test]
    async fn a_line_that_an_earlier_process_got_is_not_typed_again_and_that_is_said() {
        let (_dir, state) = test_state("say-earlier-run");
        let tid = member(&state, "earlier").await;
        let again = async |id: &str| {
            let line = Line { text: "one", id: Some(id), received: Instant::now() };
            say(&state, &tid, line).await.map(|s| (s.repeated, s.earlier_run)).map_err(|e| e.code)
        };
        assert_eq!(again("a-1").await, Ok((false, false)));
        assert_eq!(again("a-1").await, Ok((true, false)), "the process that has it is at work");
        state.pty.stop(&tid).await;
        assert_eq!(again("a-1").await, Ok((true, true)), "it is over");
        for tries in 0.. {
            if !state.pty.has(&tid) {
                break;
            }
            assert!(tries < 3000, "the terminal stays");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The next attempt of the same worker.
        state.pty.create(node(&tid, ECHO)).unwrap();
        assert_eq!(again("a-1").await, Ok((true, true)), "another one is at work");
        assert_eq!(got(&state, &tid, "one").await, 0);
        assert_eq!(again("a-2").await, Ok((false, false)), "as a new line");
        assert_eq!(again("a-2").await, Ok((true, false)));
        assert_eq!(got(&state, &tid, "one").await, 1);
        end(&state).await;
    }

    #[tokio::test]
    async fn the_numbers_go_with_the_worker() {
        let (_dir, state) = test_state("say-gone");
        let tid = member(&state, "gone").await;
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, Ok(false));
        let lines = Arc::downgrade(&state.orchestrator.registry().runtime(&tid).unwrap());
        state.orchestrator.registry().runtimes.lock().unwrap().remove(&tid);
        assert!(lines.upgrade().is_none());
        end(&state).await;
    }
}
