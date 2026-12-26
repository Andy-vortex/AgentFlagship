//! What the user says to a member at work (`intervene` with `action: input`): once, or not at all.
//!
//! - A line that waited longer than [`TYPE_WITHIN`] is not typed any more, and the sender is told so at
//!   that moment, whatever the database is doing. So nobody who gave up waiting gets it typed later.
//! - A line that carries a number (`inputId`) also carries the run of the member that its sender saw (`memberRun`,
//!   [`crate::pty::Run`]) and is typed for that run only, once, however often it is sent: the sender who does not know
//!   whether it arrived can send it again. Another run is another process, after a retry, a rework or a new start of the
//!   kernel: it is given nothing, and the sender is told which run is at work now. So the numbers are asked only where
//!   they are complete, with the process that they belong to ([`crate::numbers`]).
//! - What becomes of a numbered line after its sender was answered, or has gone, is told to every page
//!   (`THREAD_INPUT_SETTLED`): nobody goes on saying that it is still being written.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout_at};

use super::control::type_to_member;
use super::managed::get_thread;
use crate::error::{ApiError, ApiResult};
use crate::numbers::Known;
use crate::pty::Meant;
use crate::server::Shared;

/// Counted from the arrival of the request until the write begins. The page waits 15 s for an answer
/// (`ANSWER_LIMIT_MS`, packages/ui/src/components/injectionDrafts.ts); the 5 s left are for the write and
/// the way back: a Windows console takes about 1.3 MB/s, so 5 s are millions of characters.
pub const TYPE_WITHIN: Duration = Duration::from_secs(10);

/// Counted from the arrival of the request until its answer, when the member's process does not take what is written: then
/// nobody knows whether it gets the line. The write itself cannot be taken back; until it is over the worker takes no
/// other line, and the line keeps its number. One second is left of the 15 s of the page for the way.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(14);

pub struct Line<'a> {
    pub text: &'a str,
    pub id: Option<&'a str>,
    /// The run that the sender saw at work.
    pub run: Option<&'a str>,
    pub received: Instant,
}

/// The member's process has the line.
#[derive(Debug)]
pub struct Said {
    /// As it is now: with the run that is at work.
    pub thread: Value,
    /// It had it before: nothing was typed this time.
    pub repeated: bool,
    /// The run that has it.
    pub run: Option<String>,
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
    let to_one = line.id.is_some() || line.run.is_some();
    let meant = if to_one { Meant::Run(line.run.map(str::to_string)) } else { Meant::Whoever };
    // Held until the outcome is known: the same line sent meanwhile waits here and then finds it.
    let mut numbers = match state.pty.run_of(thread_id).filter(|run| !to_one || line.run == Some(&run.name)) {
        Some(run) => match timeout_at(deadline, run.numbers.lock_owned()).await {
            Ok(numbers) => Some(numbers),
            // The line being typed may be this very one: only without a number is it certainly another. Nothing is being
            // written any more for a run that is over; what became of that line nobody knows.
            Err(_) if line.id.is_none() => return Err(too_late()),
            Err(_) if state.pty.run_at_work(thread_id).is_none() => return Err(unconfirmed()),
            Err(_) => return Err(pending()),
        },
        None => None,
    };
    match line.id.and_then(|id| numbers.as_ref()?.find(id, line.text)) {
        Some(Known::OtherText) => return Err(ApiError::bad_request("这个 inputId 已经用在另一条上了", "INVALID_INTERVENE")),
        Some(Known::Unconfirmed) => return Err(unconfirmed()),
        Some(Known::HandedOver) => {
            drop(numbers);
            let thread = match read {
                Ok(thread) => thread,
                Err(_) => get_thread(state, thread_id).await,
            };
            let run = line.run.map(str::to_string);
            return Ok(Said { thread: seen(state, thread.ok_or_else(missing)?), repeated: true, run });
        }
        None => {}
    }
    let Ok(thread) = read else { return Err(too_late()) };
    let thread = thread.ok_or_else(missing)?;
    // On a task of its own: it goes on, and keeps `numbers`, when the sender has gone or has been answered.
    let (answer, mut answered) = oneshot::channel();
    tokio::spawn({
        let (state, thread, text, id) = (state.clone(), thread.clone(), line.text.to_string(), line.id.map(str::to_string));
        async move {
            let mut kept = id.as_deref().zip(numbers.as_mut());
            if let Some((id, numbers)) = &mut kept {
                numbers.begin(id, &text);
            }
            let (typed, run) = type_to_member(&state, &thread, rt.as_deref(), meant, &text, move || Instant::now() < deadline).await;
            if let Some((id, numbers)) = kept {
                match &typed {
                    Ok(()) => numbers.handed_over(id),
                    Err(e) if e.code == Some(UNCONFIRMED) || e.status.is_server_error() => {}
                    Err(_) => numbers.forget(id),
                }
            }
            drop(numbers);
            if let Err(typed) = answer.send(typed.map(|()| run))
                && let Some(id) = id
            {
                tell_everybody(&state, &thread, &id, typed.err());
            }
        }
    });
    let typed = match timeout_at(line.received + ANSWER_WITHIN, &mut answered).await {
        Ok(typed) => typed.ok(),
        Err(_) => {
            // Either it has come just now, or it is told to everybody.
            answered.close();
            let Ok(typed) = answered.try_recv() else { return Err(being_written()) };
            Some(typed)
        }
    };
    let run = typed.unwrap_or_else(|| Err(ApiError::internal("typing for a member broke off")))?;
    // As it was read before: typing changes nothing in it, and reading it again could take any time.
    Ok(Said { thread: seen(state, thread), repeated: false, run })
}

/// What became of line `id`, whose sender did not wait for it or was told that nobody knows yet. Of a failure of the kernel
/// itself nothing is told: then still nobody knows.
fn tell_everybody(state: &Shared, thread: &Value, id: &str, refused: Option<ApiError>) {
    let mut event = json!({"type": "THREAD_INPUT_SETTLED", "sessionId": thread["sessionId"], "threadId": thread["id"], "inputId": id});
    match refused {
        None => event["outcome"] = json!("handed-over"),
        Some(e) if e.status.is_server_error() => return,
        Some(e) => {
            event["outcome"] = json!(if e.code == Some(UNCONFIRMED) { "unconfirmed" } else { "not-typed" });
            event["code"] = json!(e.code);
            event["error"] = json!(e.message);
        }
    }
    state.hub.broadcast(&event);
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

/// `run`: the one that is at work.
pub(super) fn other_run(run: Option<&str>) -> ApiError {
    let why = "成员已经换了一次运行（或程序重启过），不是发送时看到的那次；这一次没有打字";
    let error = ApiError::conflict(why, Some("THREAD_RUN_CHANGED"));
    match run {
        Some(run) => error.with("memberRun", run),
        None => error,
    }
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
        // The sender saw it at work, also when it is over by now.
        let run = state.pty.run_of(tid).map(|run| run.name);
        say(state, tid, Line { text, id, run: run.as_deref(), received }).await.map(|s| s.repeated).map_err(|e| (e.status.as_u16(), e.code))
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

    /// Starts it, and returns once it reads. Before that its input must stay where it is: the Windows console asks there
    /// where its cursor is, and shows nothing of the process, ever, if that is not answered ([`crate::pty`]).
    async fn starts(state: &Shared, tid: &str) {
        state.pty.create(node(tid, ECHO)).unwrap();
        for tries in 0.. {
            if state.pty.scrollback(tid).is_some_and(|text| text.contains("ready")) {
                return;
            }
            assert!(tries < 3000, "the member does not start: {:?}", state.pty.scrollback(tid));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn member(state: &Shared, tag: &str) -> String {
        let (tid, _) = stored_thread(state, tag, "RUNNING").await;
        working(state, &tid);
        starts(state, &tid).await;
        tid
    }

    /// What every page was told of line `id` after its answer, or without one.
    fn settled(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>, id: &str) -> Vec<Value> {
        let all = std::iter::from_fn(|| events.try_recv().ok());
        all.filter(|e| e["type"] == "THREAD_INPUT_SETTLED" && e["inputId"] == id).map(|e| json!([e["outcome"], e["code"]])).collect()
    }

    /// The first of them, which has to come.
    async fn settles(events: &mut tokio::sync::mpsc::UnboundedReceiver<Value>, id: &str) -> Value {
        let told = async {
            loop {
                let event = events.recv().await.expect("the hub is there");
                if event["type"] == "THREAD_INPUT_SETTLED" && event["inputId"] == id {
                    return event;
                }
            }
        };
        tokio::time::timeout(HANGS, told).await.expect("nobody is told what became of it")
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
        let run = state.pty.run_of(&tid).unwrap();
        let mut answers = vec![];
        for (text, waited) in [("before", TYPE_WITHIN - Duration::from_millis(1)), ("after", TYPE_WITHIN)] {
            let release = state.pty.hold_input_for_test(&tid);
            let received = Instant::now();
            let sending = async {
                let line = Line { text, id: Some(text), run: Some(&run.name), received };
                say(&state, &tid, line).await.map(|s| s.repeated).map_err(|e| e.code)
            };
            let turn = async {
                // The task was read from the database once the numbers are taken.
                for tries in 0.. {
                    if run.numbers.try_lock().is_err() {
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
        starts(&state, &tid).await;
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
        // Its exit is not confirmed while this lasts: until then the kernel knows what became of its lines.
        let check: crate::pty::CheckHook = Arc::new(|_| crate::containment::Check { confirmed: false, pids: vec![1] });
        let hooks = crate::pty::TestHooks { after_typing: Some(after_typing), check: Some(check), ..Default::default() };
        let make = |events| crate::pty::PtyManager::with_test_tuning(events, crate::pty::ConfirmTiming::DEFAULT, hooks);
        let (_dir, state) = super::super::exit_confirm::test_state_with_pty("say-unsure", make);
        let (tid, _) = stored_thread(&state, "unsure", "RUNNING").await;
        working(&state, &tid);
        let _ = left.set((state.pty.clone(), tid.clone()));
        state.pty.create(node(&tid, "process.stdin.on('data',()=>process.exit(0));setInterval(()=>{},1000)")).unwrap();
        let unsure = Err((409, Some(UNCONFIRMED)));
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, unsure);
        assert_eq!(send(&state, &tid, "one", Some("a-1")).await, unsure);
        assert_eq!(state.pty.run_at_work(&tid), None, "that run is over");
        end(&state).await;
    }

    // One line takes long to write; the others wait for it, and none of them longer than the limit.
    // The answer does not wait for a process that takes nothing. The write goes on: until it is over the line keeps its
    // number and its place, so that it is not typed a second time.
    #[tokio::test]
    async fn a_line_that_the_member_does_not_take_is_answered_in_time_and_typed_once() {
        let (_dir, state) = test_state("say-stuck");
        let tid = member(&state, "stuck").await;
        let mut events = state.hub.tap_for_test();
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
                drop(state.pty.run_of(&tid).unwrap().numbers.lock().await);
            }
            let written = String::from_utf8(stuck.written.lock().unwrap().clone()).unwrap();
            assert_eq!(written.matches(text).count(), 1, "{written:?}");
            state.pty.give_input_for_test(&tid, input);
            // Whoever was told that it is still being written is told that it is there.
            if number.is_some() {
                let told = settles(&mut events, "a-1").await;
                assert_eq!(
                    (&told["threadId"], &told["outcome"], &told["code"]),
                    (&json!(tid), &json!("handed-over"), &Value::Null),
                    "{told}"
                );
            }
            assert_eq!(settled(&mut events, "a-1"), [] as [Value; 0], "{text}: once");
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

    // The member is ended while it takes nothing and the sender has been told so: asked again, nobody says that something is
    // still being written, and every page is told that it is not known.
    #[tokio::test]
    async fn a_line_that_was_being_written_when_the_member_ended_is_not_called_under_way() {
        let check: crate::pty::CheckHook = Arc::new(|_| crate::containment::Check { confirmed: false, pids: vec![1] });
        let hooks = crate::pty::TestHooks { check: Some(check), ..Default::default() };
        let make = |events| crate::pty::PtyManager::with_test_tuning(events, crate::pty::ConfirmTiming::DEFAULT, hooks);
        let (_dir, state) = super::super::exit_confirm::test_state_with_pty("say-cut-off", make);
        let tid = member(&state, "cut-off").await;
        let mut events = state.hub.tap_for_test();
        let mut stuck = Stuck::put(&state.pty, &tid);
        let (st, id) = (state.clone(), tid.clone());
        let received = Instant::now();
        let sending = tokio::spawn(async move { send_at(&st, &id, "one", Some("a-1"), received).await });
        stuck.begun().await;
        // Its time is up already.
        let late = Instant::now() - TYPE_WITHIN;
        assert_eq!(send_at(&state, &tid, "one", Some("a-1"), late).await, Err((409, Some("THREAD_INPUT_PENDING"))));
        tokio::time::pause();
        tokio::time::advance(ANSWER_WITHIN).await;
        assert_eq!(sending.await.unwrap(), Err((409, Some("THREAD_INPUT_WRITING"))));
        tokio::time::resume();
        super::super::control::intervene(&state, &tid, "abort", None).await.unwrap();
        for tries in 0.. {
            if state.pty.leader_left_for_test(&tid) {
                break;
            }
            assert!(tries < 3000, "the process stays");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(state.pty.run_of(&tid).is_some(), "its exit is not confirmed yet");
        assert_eq!(send_at(&state, &tid, "one", Some("a-1"), late).await, Err((409, Some("THREAD_INPUT_UNCONFIRMED"))));
        assert_eq!(settled(&mut events, "a-1"), [] as [Value; 0], "the write itself is not over");
        stuck.release.send(()).unwrap();
        let told = settles(&mut events, "a-1").await;
        assert_eq!((&told["outcome"], &told["code"]), (&json!("unconfirmed"), &json!("THREAD_INPUT_UNCONFIRMED")), "{told}");
        end(&state).await;
    }

    // Whoever sent it is gone before the write is over: it is written all the same, and known.
    #[tokio::test]
    async fn a_line_whose_sender_has_gone_keeps_its_number() {
        let (_dir, state) = test_state("say-gone");
        let tid = member(&state, "gone").await;
        let mut events = state.hub.tap_for_test();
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
        assert_eq!(settles(&mut events, "a-1").await["outcome"], "handed-over");
        // One that is answered in time is told to nobody else.
        assert_eq!(send(&state, &tid, "two", Some("a-2")).await, Ok(false));
        assert_eq!(settled(&mut events, "a-2"), [] as [Value; 0]);
        end(&state).await;
    }

    #[tokio::test]
    async fn behind_a_line_being_written_the_wait_ends_in_time_and_nobody_is_told_more_than_is_known() {
        let (_dir, state) = test_state("say-behind");
        let tid = member(&state, "behind").await;
        let run = state.pty.run_of(&tid).unwrap();
        let release = state.pty.hold_input_for_test(&tid);
        let (st, id) = (state.clone(), tid.clone());
        let first = tokio::spawn(async move { send(&st, &id, "one", Some("a-1")).await });
        for tries in 0.. {
            if run.numbers.try_lock().is_err() {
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

    async fn gone(state: &Shared, tid: &str) {
        state.pty.stop(tid).await;
        for tries in 0.. {
            if !state.pty.has(tid) {
                return;
            }
            assert!(tries < 3000, "the terminal stays");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// `one` under a number and for a run: whether it was a repeat and which run has it, or the code and the run at work.
    async fn send_to(state: &Shared, tid: &str, id: &str, run: Option<&str>) -> Result<(bool, String), (Option<&'static str>, Value)> {
        let line = Line { text: "one", id: Some(id), run, received: Instant::now() };
        match say(state, tid, line).await {
            Ok(said) => Ok((said.repeated, said.run.unwrap())),
            Err(error) => {
                let code = error.code;
                let response = axum::response::IntoResponse::into_response(error);
                let body = axum::body::to_bytes(response.into_body(), 10_000).await.unwrap();
                Err((code, serde_json::from_slice::<Value>(&body).unwrap()["memberRun"].clone()))
            }
        }
    }

    // The three ways to another run. What was sent for the first one is not typed for the next, whatever is still known
    // about its number, and the answer names the run that is at work.
    #[tokio::test]
    async fn a_line_for_an_earlier_run_is_not_typed_for_the_next_one() {
        let (_dir, state) = test_state("say-other-run");
        let tid = member(&state, "other-run").await;
        let first = state.pty.run_at_work(&tid).unwrap();
        assert_eq!(send_to(&state, &tid, "a-1", Some(&first)).await, Ok((false, first.clone())));
        assert_eq!(send_to(&state, &tid, "a-1", Some(&first)).await, Ok((true, first.clone())));
        gone(&state, &tid).await;
        let refused = send_to(&state, &tid, "a-1", Some(&first)).await;
        assert_eq!(refused, Err((Some("THREAD_NOT_RECEIVING"), Value::Null)), "between two runs");
        let mut earlier = vec![first];
        for given_back in [false, true] {
            // The next attempt of the same worker; and the task given back: a worker of its own under the same thread.
            if given_back {
                working(&state, &tid);
            }
            state.pty.create(node(&tid, ECHO)).unwrap();
            let run = state.pty.run_at_work(&tid).unwrap();
            assert!(!earlier.contains(&run));
            for old in &earlier {
                let changed = Err((Some("THREAD_RUN_CHANGED"), Value::from(run.clone())));
                // Its number is known to that run, new, or that of a line that never went out: all the same.
                for id in ["a-1", "a-9"] {
                    assert_eq!(send_to(&state, &tid, id, Some(old)).await, changed, "{id}, given back: {given_back}");
                }
                assert_eq!(send_to(&state, &tid, "a-1", None).await, changed, "a number without a run");
            }
            assert_eq!(got(&state, &tid, "one").await, 0);
            // For this run it is a line like any other, once.
            assert_eq!(send_to(&state, &tid, "b-1", Some(&run)).await, Ok((false, run.clone())));
            assert_eq!(send_to(&state, &tid, "b-1", Some(&run)).await, Ok((true, run.clone())));
            assert_eq!(got(&state, &tid, "one").await, 1);
            earlier.push(run);
            gone(&state, &tid).await;
        }
        end(&state).await;
    }

    #[tokio::test]
    async fn a_line_for_a_run_of_the_kernel_before_is_not_typed_by_the_next_kernel() {
        let mut before: Option<String> = None;
        for start in ["say-kernel-1", "say-kernel-2"] {
            let (_dir, state) = test_state(start);
            let tid = member(&state, "restart").await;
            let run = state.pty.run_at_work(&tid).unwrap();
            if let Some(old) = &before {
                assert_eq!(send_to(&state, &tid, "a-1", Some(old)).await, Err((Some("THREAD_RUN_CHANGED"), Value::from(run.clone()))));
                assert_eq!(got(&state, &tid, "one").await, 0);
            } else {
                assert_eq!(send_to(&state, &tid, "a-1", Some(&run)).await, Ok((false, run.clone())));
            }
            before = Some(run);
            end(&state).await;
        }
    }

    // It waits behind a line that the first run does not take; when its turn comes, the next run is there.
    #[tokio::test]
    async fn a_line_whose_run_is_replaced_while_it_waits_is_not_typed_for_the_next_one() {
        let (_dir, state) = test_state("say-replaced");
        let tid = member(&state, "replaced").await;
        let first = state.pty.run_of(&tid).unwrap();
        let turn = first.numbers.clone().lock_owned().await;
        let waiting = tokio::spawn({
            let (state, tid, run) = (state.clone(), tid.clone(), first.name.clone());
            async move { send_to(&state, &tid, "a-1", Some(&run)).await }
        });
        // It has asked the database and the terminal by then, or does so after: then it finds the next run at once.
        for _ in 0..3 {
            state.db.call(|_| Ok(())).await.unwrap();
            tokio::task::yield_now().await;
        }
        gone(&state, &tid).await;
        state.pty.create(node(&tid, ECHO)).unwrap();
        let next = state.pty.run_at_work(&tid).unwrap();
        // The next run does not wait for what the first one was given.
        assert_eq!(send_to(&state, &tid, "b-1", Some(&next)).await, Ok((false, next.clone())));
        drop(turn);
        assert_eq!(waiting.await.unwrap(), Err((Some("THREAD_RUN_CHANGED"), Value::from(next))));
        assert_eq!(got(&state, &tid, "one").await, 1);
        end(&state).await;
    }

    #[tokio::test]
    async fn the_run_at_work_is_told_with_the_thread_and_the_numbers_go_with_it() {
        let (_dir, state) = test_state("say-told");
        let tid = member(&state, "told").await;
        let run = state.pty.run_of(&tid).unwrap();
        let told = async || {
            let mut thread = get_thread(&state, &tid).await.unwrap();
            assert!(thread.get("memberRun").is_none(), "not stored");
            super::super::exit_confirm::overlay_thread(&state, &mut thread);
            thread["memberRun"].clone()
        };
        assert_eq!(told().await, Value::from(run.name.clone()));
        let numbers = Arc::downgrade(&run.numbers);
        drop(run);
        gone(&state, &tid).await;
        assert_eq!(told().await, Value::Null);
        for tries in 0.. {
            if numbers.upgrade().is_none() {
                break;
            }
            assert!(tries < 3000, "somebody keeps them");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        end(&state).await;
    }
}
