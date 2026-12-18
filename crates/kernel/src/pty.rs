//! Terminals for worker CLIs (the `PtyManager` of packages/kernel/src/pty/pty-manager.ts):
//! create, write, resize, pause, stop, exit notice, bounded scrollback, and `PTY_DATA` events
//! that the hub filters by session (ws.md).
//!
//! Built on `portable-pty` (forkpty on POSIX, ConPTY on Windows). It uses the process layer's
//! rules: the same environment filter, the same program resolution (an npm `.cmd` shim runs as
//! `node <script>`; any other batch file is refused here, because a terminal cannot use the
//! checked `cmd.exe` command line), no shell. On POSIX the child leads a new session and so its
//! own process group; stopping sends SIGTERM to the group, waits `grace`, then SIGKILLs the
//! group, and `stop` returns only after the child has exited and its group has been swept.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::json;
use tokio::sync::{oneshot, watch};

use crate::logging;
use crate::process::group::{self, Sig};
use crate::process::output::{Tail, Utf8Stream};
use crate::process::resolve::Launch;
use crate::process::{self, Env, KILL_GRACE, env::EnvPatch};

/// Scrollback kept per terminal, in characters (the orchestrator keeps the same 32 000-character
/// tail of a worker's output, ops-workers.ts).
pub const SCROLLBACK_CHARS: usize = 32_000;
const DRAIN_AFTER_EXIT: Duration = Duration::from_secs(2);

/// Typed input as a Windows pseudoconsole should get it. ConPTY reads input as key presses: only
/// a carriage return is the Enter key, while a line feed is Ctrl+Enter, which ends no line, so a
/// program reading whole lines never sees input that ends in `\n` (a POSIX terminal ends a line on
/// either). Each line break (`\r\n`, or a lone `\n`) becomes `\r`, as a terminal's own Enter key and
/// paste send it.
fn enter_keys(data: &str) -> std::borrow::Cow<'_, str> {
    if !data.contains('\n') {
        return std::borrow::Cow::Borrowed(data);
    }
    std::borrow::Cow::Owned(data.replace("\r\n", "\r").replace('\n', "\r"))
}

/// ConPTY's cursor position question (DSR) and the kernel's answer: row 1, column 1.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const CURSOR_ANSWER: &[u8] = b"\x1b[1;1R";

/// portable-pty creates the Windows pseudoconsole with `PSEUDOCONSOLE_INHERIT_CURSOR`, so ConPTY
/// first asks the terminal where the cursor is and renders none of the child's output until it is
/// answered: a terminal nobody answers looks hung (no output, and a child blocked writing to it
/// never exits). The kernel answers that first question itself and keeps it out of the output.
/// It is ConPTY's own, because ConPTY renders nothing of the child's before it has the answer;
/// later questions come from the program and pass to the viewer like any other output.
struct FirstCursorQuery {
    done: bool,
    held: Vec<u8>,
}

impl FirstCursorQuery {
    fn new(active: bool) -> FirstCursorQuery {
        FirstCursorQuery { done: !active, held: Vec::new() }
    }

    /// The output to pass on, and whether this chunk completed the question.
    fn filter<'a>(&mut self, chunk: &'a [u8]) -> (std::borrow::Cow<'a, [u8]>, bool) {
        if self.done {
            return (chunk.into(), false);
        }
        self.held.extend_from_slice(chunk);
        if let Some(at) = self.held.windows(CURSOR_QUERY.len()).position(|w| w == CURSOR_QUERY) {
            self.done = true;
            let mut out = std::mem::take(&mut self.held);
            out.drain(at..at + CURSOR_QUERY.len());
            return (out.into(), true);
        }
        // Hold back only an end that could still become the question.
        let keep = (1..CURSOR_QUERY.len()).rev().find(|&n| self.held.ends_with(&CURSOR_QUERY[..n])).unwrap_or(0);
        let out: Vec<u8> = self.held.drain(..self.held.len() - keep).collect();
        (out.into(), false)
    }

    /// Whatever is still held back when the output ends.
    fn finish(&mut self) -> Vec<u8> {
        self.done = true;
        std::mem::take(&mut self.held)
    }
}

pub struct PtySpec {
    /// Terminal id: the worker thread id that `PTY_INPUT`/`PTY_RESIZE`/`PTY_DATA` name.
    pub id: String,
    pub session_id: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: EnvPatch,
    pub cols: u16,
    pub rows: u16,
    pub time_limit: Option<Duration>,
    pub grace: Duration,
}

impl PtySpec {
    pub fn new(
        id: impl Into<String>,
        session_id: impl Into<String>,
        program: impl Into<String>,
        args: Vec<String>,
        cwd: impl Into<PathBuf>,
    ) -> PtySpec {
        PtySpec {
            id: id.into(),
            session_id: session_id.into(),
            program: program.into(),
            args,
            cwd: cwd.into(),
            env: Vec::new(),
            cols: 120,
            rows: 32,
            time_limit: None,
            grace: KILL_GRACE,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PtyExit {
    pub code: Option<u32>,
    pub signal: Option<String>,
    pub timed_out: bool,
    pub stopped: bool,
}

pub enum PtyEvent {
    Data { id: String, session_id: String, data: String },
    Exit { id: String, session_id: String, exit: Arc<PtyExit> },
}

pub type PtyEvents = Arc<dyn Fn(PtyEvent) + Send + Sync>;

#[derive(Debug)]
pub enum PtyError {
    Exists,
    Spawn(String),
}

impl std::fmt::Display for PtyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PtyError::Exists => write!(f, "这个终端已经在运行"),
            PtyError::Spawn(message) => write!(f, "{message}"),
        }
    }
}

struct Terminal {
    session_id: String,
    pid: Option<u32>,
    /// Closed (`None`) once the child has exited and its output was drained.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    input_closed_logged: AtomicBool,
    paused: AtomicBool,
    scrollback: Mutex<Tail>,
    stop: Mutex<Option<oneshot::Sender<()>>>,
    done: watch::Receiver<Option<Arc<PtyExit>>>,
}

#[derive(Clone)]
pub struct PtyManager {
    terminals: Arc<Mutex<HashMap<String, Arc<Terminal>>>>,
    events: PtyEvents,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Polite signal to the terminal's tree (Windows: `taskkill /T`).
async fn signal_tree(pid: u32, sig: Sig) {
    let _ = tokio::task::spawn_blocking(move || group::signal(pid, sig, true)).await;
}

impl PtyManager {
    pub fn new(events: PtyEvents) -> PtyManager {
        PtyManager { terminals: Arc::default(), events }
    }

    /// Starts `spec` in a new terminal. Output arrives as `PtyEvent::Data`; the exit as
    /// `PtyEvent::Exit` once the process has exited and its group was swept.
    pub fn create(&self, spec: PtySpec) -> Result<Option<u32>, PtyError> {
        self.start(spec).map(|(pid, _)| pid)
    }

    /// Starts `spec` like `create` and keeps a handle to wait for its exit and output, which
    /// stays usable after the terminal has left the manager.
    pub fn create_watched(&self, spec: PtySpec) -> Result<(Option<u32>, Watched), PtyError> {
        self.start(spec).map(|(pid, terminal)| (pid, Watched(terminal)))
    }

    fn start(&self, spec: PtySpec) -> Result<(Option<u32>, Arc<Terminal>), PtyError> {
        if lock(&self.terminals).contains_key(&spec.id) {
            return Err(PtyError::Exists);
        }
        let mut env = process::child_env(&Env::Worker(spec.env.clone()));
        if process::env::lookup(&env, "TERM", cfg!(windows)).is_none() {
            env.push(("TERM".into(), "xterm-256color".into()));
        }
        let mut command = match process::launch_for(&spec.program, &env).map_err(|e| PtyError::Spawn(e.to_string()))? {
            Launch::Direct(path) => CommandBuilder::new(path),
            Launch::Node { node, script } => {
                let mut command = CommandBuilder::new(node);
                command.arg(script);
                command
            }
            Launch::Batch(path) => {
                return Err(PtyError::Spawn(format!("终端里无法安全启动批处理文件: {}", path.display())));
            }
        };
        command.args(&spec.args);
        command.env_clear();
        for (key, value) in &env {
            command.env(key, value);
        }
        command.cwd(&spec.cwd);

        let size = PtySize { rows: spec.rows.max(1), cols: spec.cols.max(1), pixel_width: 0, pixel_height: 0 };
        let pair = native_pty_system().openpty(size).map_err(|e| PtyError::Spawn(format!("无法创建终端: {e}")))?;
        let mut child = pair.slave.spawn_command(command).map_err(|e| PtyError::Spawn(format!("无法启动进程: {e}")))?;
        // The kernel keeps no handle to the terminal's child side, so its reader ends when the
        // child side is closed by every process that had it.
        drop(pair.slave);
        let pid = child.process_id();
        let reader = pair.master.try_clone_reader().map_err(|e| PtyError::Spawn(format!("无法读取终端: {e}")));
        let writer = pair.master.take_writer().ok();
        let mut killer: Box<dyn ChildKiller + Send + Sync> = child.clone_killer();
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                let _ = killer.kill();
                let _ = child.wait();
                return Err(error);
            }
        };

        let (stop_sender, stop_receiver) = oneshot::channel::<()>();
        let (done_sender, done) = watch::channel(None);
        let terminal = Arc::new(Terminal {
            session_id: spec.session_id.clone(),
            pid,
            master: Mutex::new(Some(pair.master)),
            writer: Mutex::new(writer),
            input_closed_logged: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            scrollback: Mutex::new(Tail::new(SCROLLBACK_CHARS)),
            stop: Mutex::new(Some(stop_sender)),
            done,
        });
        lock(&self.terminals).insert(spec.id.clone(), terminal.clone());

        // Output: a blocking reader thread.
        let (drained_sender, drained) = oneshot::channel::<()>();
        {
            let (events, id, session_id, terminal) = (self.events.clone(), spec.id.clone(), spec.session_id.clone(), terminal.clone());
            let mut reader = reader;
            let started = std::thread::Builder::new().name("af-pty-read".into()).spawn(move || {
                let mut decoder = Utf8Stream::default();
                let mut cursor_query = FirstCursorQuery::new(cfg!(windows));
                let mut buffer = [0u8; 8192];
                // EOF or an error (EIO once the child side is closed; on Windows once the
                // pseudoconsole is closed) ends the output.
                while let Ok(n) = reader.read(&mut buffer) {
                    if n == 0 {
                        break;
                    }
                    let (bytes, asked) = cursor_query.filter(&buffer[..n]);
                    if asked && let Some(pipe) = lock(&terminal.writer).as_mut() {
                        let _ = pipe.write_all(CURSOR_ANSWER).and_then(|_| pipe.flush());
                    }
                    let text = decoder.push(&bytes);
                    if !text.is_empty() {
                        lock(&terminal.scrollback).push(&text);
                        events(PtyEvent::Data { id: id.clone(), session_id: session_id.clone(), data: text });
                    }
                }
                let mut rest = decoder.push(&cursor_query.finish());
                rest.push_str(&decoder.finish());
                if !rest.is_empty() {
                    lock(&terminal.scrollback).push(&rest);
                    events(PtyEvent::Data { id, session_id, data: rest });
                }
                let _ = drained_sender.send(());
            });
            if started.is_err() {
                logging::warn("PTY", "无法启动终端输出线程", json!({}));
            }
        }

        // Exit: a blocking wait thread.
        let (exited_sender, exited) = oneshot::channel::<std::io::Result<portable_pty::ExitStatus>>();
        let started = std::thread::Builder::new().name("af-pty-wait".into()).spawn(move || {
            let _ = exited_sender.send(child.wait());
        });
        if started.is_err() {
            logging::warn("PTY", "无法启动终端等待线程", json!({}));
        }

        let handle = terminal.clone();
        let (manager, id, events) = (self.clone(), spec.id.clone(), self.events.clone());
        let (grace, limit) = (spec.grace, spec.time_limit);
        tokio::spawn(async move {
            let mut exited = exited;
            let deadline = async {
                match limit {
                    Some(limit) => tokio::time::sleep(limit).await,
                    None => std::future::pending().await,
                }
            };
            let (status, stopped, timed_out) = tokio::select! {
                status = &mut exited => (status.ok(), false, false),
                _ = stop_receiver => (stop_terminal(&terminal, &mut killer, &mut exited, grace).await, true, false),
                _ = deadline => (stop_terminal(&terminal, &mut killer, &mut exited, grace).await, false, true),
            };
            if (stopped || timed_out)
                && let Some(pid) = terminal.pid
            {
                // Sweep whatever the child left in its group (never a pid on its own).
                let _ = tokio::task::spawn_blocking(move || group::signal(pid, Sig::Kill, false)).await;
            }
            lock(&terminal.writer).take();
            let _ = tokio::time::timeout(DRAIN_AFTER_EXIT, drained).await;
            // ConPTY keeps its output open until the pseudoconsole is closed, so on Windows the
            // reader thread (and conhost) end only here. Closing may wait for that output to be
            // read, so it happens on a thread of its own.
            if let Some(master) = lock(&terminal.master).take() {
                let _ = std::thread::Builder::new().name("af-pty-close".into()).spawn(move || drop(master));
            }
            let exit = match status {
                Some(Ok(status)) => PtyExit {
                    code: if status.signal().is_some() { None } else { Some(status.exit_code()) },
                    signal: status.signal().map(str::to_string),
                    timed_out,
                    stopped,
                },
                _ => PtyExit { code: None, signal: None, timed_out, stopped },
            };
            let exit = Arc::new(exit);
            {
                let mut terminals = lock(&manager.terminals);
                if terminals.get(&id).is_some_and(|t| Arc::ptr_eq(t, &terminal)) {
                    terminals.remove(&id);
                }
            }
            let _ = done_sender.send(Some(exit.clone()));
            events(PtyEvent::Exit { id, session_id: terminal.session_id.clone(), exit });
        });
        Ok((pid, handle))
    }

    fn get(&self, id: &str) -> Option<Arc<Terminal>> {
        lock(&self.terminals).get(id).cloned()
    }

    pub fn has(&self, id: &str) -> bool {
        lock(&self.terminals).contains_key(id)
    }

    /// Writes typed input. `false` for an unknown or finished terminal or a closed input; the
    /// first failure is logged (pty-manager.ts).
    pub fn write(&self, id: &str, data: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        if terminal.done.borrow().is_some() {
            return false;
        }
        let mut writer = lock(&terminal.writer);
        let Some(pipe) = writer.as_mut() else { return false };
        let data = if cfg!(windows) { enter_keys(data) } else { std::borrow::Cow::Borrowed(data) };
        let result = pipe.write_all(data.as_bytes()).and_then(|_| pipe.flush());
        if let Err(error) = result {
            *writer = None;
            if !terminal.input_closed_logged.swap(true, Ordering::SeqCst) {
                logging::warn("PTY", "终端的输入已关闭，后续输入不再写入", json!({ "id": id, "error": error.to_string() }));
            }
            return false;
        }
        true
    }

    /// Changes the terminal size; sizes of 0 are ignored (`false`).
    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        if cols == 0 || rows == 0 || terminal.done.borrow().is_some() {
            return false;
        }
        lock(&terminal.master).as_ref().is_some_and(|m| m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).is_ok())
    }

    /// POSIX: `SIGSTOP` to the terminal's group. Windows has no equivalent (platforms.md 16).
    pub fn pause(&self, id: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        let Some(pid) = terminal.pid.filter(|_| cfg!(unix)) else { return false };
        let paused = group::signal(pid, Sig::Pause, true);
        terminal.paused.store(paused, Ordering::SeqCst);
        paused
    }

    pub fn resume(&self, id: &str) -> bool {
        let Some(terminal) = self.get(id) else { return false };
        let Some(pid) = terminal.pid.filter(|_| cfg!(unix)) else { return false };
        terminal.paused.store(false, Ordering::SeqCst);
        group::signal(pid, Sig::Resume, true)
    }

    pub fn session_of(&self, id: &str) -> Option<String> {
        self.get(id).map(|t| t.session_id.clone())
    }

    pub fn scrollback(&self, id: &str) -> Option<String> {
        self.get(id).map(|t| lock(&t.scrollback).text().to_string())
    }

    /// Stops a terminal and returns once its process has exited (`None`: no such terminal).
    pub async fn stop(&self, id: &str) -> Option<Arc<PtyExit>> {
        let terminal = self.get(id)?;
        if let Some(sender) = lock(&terminal.stop).take() {
            let _ = sender.send(());
        }
        Some(wait_done(&terminal).await)
    }

    /// Waits for a terminal to exit (`None`: no such terminal).
    pub async fn wait(&self, id: &str) -> Option<Arc<PtyExit>> {
        let terminal = self.get(id)?;
        Some(wait_done(&terminal).await)
    }

    /// Stops every terminal; returns how many were still running at `deadline`.
    pub async fn stop_all(&self, deadline: Duration) -> usize {
        let ids: Vec<String> = lock(&self.terminals).keys().cloned().collect();
        let stops = ids.iter().map(|id| self.stop(id));
        let _ = tokio::time::timeout(deadline, futures_util::future::join_all(stops)).await;
        lock(&self.terminals).len()
    }
}

/// A terminal started with `create_watched`.
pub struct Watched(Arc<Terminal>);

impl Watched {
    /// Waits for the exit; returns it with the last `SCROLLBACK_CHARS` characters of output.
    pub async fn wait(&self) -> (Arc<PtyExit>, String) {
        let exit = wait_done(&self.0).await;
        (exit, lock(&self.0.scrollback).text().to_string())
    }
}

async fn wait_done(terminal: &Terminal) -> Arc<PtyExit> {
    let mut done = terminal.done.clone();
    loop {
        if let Some(exit) = done.borrow().clone() {
            return exit;
        }
        if done.changed().await.is_err() {
            return done.borrow().clone().unwrap_or_default();
        }
    }
}

/// Polite signal, grace, forced kill of the group; waits for the real exit.
async fn stop_terminal(
    terminal: &Terminal,
    killer: &mut Box<dyn ChildKiller + Send + Sync>,
    exited: &mut oneshot::Receiver<std::io::Result<portable_pty::ExitStatus>>,
    grace: Duration,
) -> Option<std::io::Result<portable_pty::ExitStatus>> {
    match terminal.pid {
        Some(pid) => {
            if terminal.paused.load(Ordering::SeqCst) {
                signal_tree(pid, Sig::Resume).await;
            }
            signal_tree(pid, Sig::Terminate).await;
        }
        None => {
            let _ = killer.kill();
        }
    }
    if let Ok(status) = tokio::time::timeout(grace, &mut *exited).await {
        return status.ok();
    }
    if let Some(pid) = terminal.pid {
        signal_tree(pid, Sig::Kill).await;
    }
    let _ = killer.kill();
    exited.await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    type Seen = Arc<Mutex<Vec<(String, String, String)>>>;
    type Exits = Arc<Mutex<Vec<(String, Arc<PtyExit>)>>>;

    fn manager() -> (PtyManager, Seen, Exits) {
        let data: Seen = Arc::default();
        let exits: Exits = Arc::default();
        let (d, e) = (data.clone(), exits.clone());
        let manager = PtyManager::new(Arc::new(move |event| match event {
            PtyEvent::Data { id, session_id, data } => lock(&d).push((id, session_id, data)),
            PtyEvent::Exit { id, exit, .. } => lock(&e).push((id, exit)),
        }));
        (manager, data, exits)
    }

    fn node(id: &str, script: &str, args: &[&str]) -> PtySpec {
        let mut all = vec!["-e".to_string(), script.to_string()];
        all.extend(args.iter().map(|a| a.to_string()));
        PtySpec::new(id, "session-a", "node", all, std::env::temp_dir())
    }

    fn output(seen: &Seen, id: &str) -> String {
        lock(seen).iter().filter(|(i, _, _)| i == id).map(|(_, _, d)| d.as_str()).collect()
    }

    async fn wait_for_output(seen: &Seen, id: &str, needle: &str) -> bool {
        for _ in 0..200 {
            if output(seen, id).contains(needle) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    }

    #[test]
    fn line_breaks_become_the_enter_key() {
        assert_eq!(enter_keys("继续写\n"), "继续写\r");
        assert_eq!(enter_keys("a\r\nb\nc\r"), "a\rb\rc\r");
        assert!(matches!(enter_keys("plain\r"), std::borrow::Cow::Borrowed("plain\r")));
    }

    #[test]
    fn only_the_first_cursor_query_is_answered_and_kept_out_of_the_output() {
        let mut query = FirstCursorQuery::new(true);
        let (out, asked) = query.filter(b"\x1b[?9001h\x1b");
        assert_eq!((&*out, asked), (&b"\x1b[?9001h"[..], false), "a possible start is held back");
        let (out, asked) = query.filter(b"[6nhello");
        assert_eq!((&*out, asked), (&b"hello"[..], true));
        let (out, asked) = query.filter(b"\x1b[6n");
        assert_eq!((&*out, asked), (&b"\x1b[6n"[..], false), "the program's own question passes");
        let mut query = FirstCursorQuery::new(true);
        assert_eq!(&*query.filter(b"ab\x1b[").0, b"ab");
        assert_eq!(query.finish(), b"\x1b[", "held bytes are not lost at the end");
        let mut off = FirstCursorQuery::new(false);
        assert_eq!(off.filter(b"\x1b[6n"), (std::borrow::Cow::Borrowed(&b"\x1b[6n"[..]), false));
    }

    #[tokio::test]
    async fn output_and_exit_are_reported_for_the_session() {
        let (manager, data, exits) = manager();
        manager.create(node("t1", "console.log('你好 terminal');process.exit(3)", &[])).unwrap();
        let exit = manager.wait("t1").await.unwrap();
        assert_eq!(exit.code, Some(3));
        assert!(!exit.stopped && !exit.timed_out);
        assert!(output(&data, "t1").contains("你好 terminal"));
        assert!(lock(&data).iter().all(|(_, session, _)| session == "session-a"));
        assert_eq!(lock(&exits).len(), 1, "one exit notice");
        assert!(!manager.has("t1"), "released after the exit");
        assert!(!manager.write("t1", "x"), "an unknown terminal takes no input");
        assert!(manager.stop("t1").await.is_none());
    }

    #[tokio::test]
    async fn input_reaches_the_program_and_resize_is_seen() {
        let (manager, data, _) = manager();
        let script = "process.stdout.write('size '+process.stdout.columns+'x'+process.stdout.rows+'\\n');\
                      process.stdout.on('resize',()=>process.stdout.write('size '+process.stdout.columns+'x'+process.stdout.rows+'\\n'));\
                      process.stdin.setRawMode(true);process.stdin.on('data',d=>{const s=String(d);process.stdout.write('got '+s.toUpperCase()+'\\n');if(s.includes('q'))process.exit(0)})";
        let mut spec = node("t2", script, &[]);
        spec.cols = 90;
        spec.rows = 30;
        manager.create(spec).unwrap();
        assert!(wait_for_output(&data, "t2", "size 90x30").await, "{}", output(&data, "t2"));
        assert!(manager.resize("t2", 100, 40));
        assert!(!manager.resize("t2", 0, 40), "a zero size is ignored");
        assert!(wait_for_output(&data, "t2", "size 100x40").await, "{}", output(&data, "t2"));
        assert!(manager.write("t2", "ab"));
        assert!(wait_for_output(&data, "t2", "got AB").await, "{}", output(&data, "t2"));
        assert!(manager.write("t2", "q"));
        let exit = manager.wait("t2").await.unwrap();
        assert_eq!(exit.code, Some(0));
    }

    #[tokio::test]
    async fn a_line_of_input_reaches_a_program_that_reads_whole_lines() {
        let (manager, data, exits) = manager();
        let script = "process.stdin.setEncoding('utf8');process.stdout.write('ready\\n');\
                      process.stdin.on('data',d=>{process.stdout.write('line '+d.trim()+'\\n');process.exit(0)})";
        manager.create(node("t8", script, &[])).unwrap();
        assert!(wait_for_output(&data, "t8", "ready").await, "{}", output(&data, "t8"));
        assert!(manager.write("t8", "继续写\n"));
        assert!(wait_for_output(&data, "t8", "line 继续写").await, "{}", output(&data, "t8"));
        for _ in 0..400 {
            if let Some((_, exit)) = lock(&exits).iter().find(|(id, _)| id == "t8") {
                assert_eq!(exit.code, Some(0));
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no exit notice: {}", output(&data, "t8"));
    }

    #[tokio::test]
    async fn a_terminal_id_runs_once() {
        let (manager, _, _) = manager();
        manager.create(node("t3", "setInterval(()=>{},1000)", &[])).unwrap();
        assert!(matches!(manager.create(node("t3", "", &[])), Err(PtyError::Exists)));
        assert!(manager.stop("t3").await.unwrap().stopped);
        assert!(matches!(
            manager.create(PtySpec::new("t4", "s", "af-no-such-program", vec![], std::env::temp_dir())),
            Err(PtyError::Spawn(_))
        ));
    }

    #[tokio::test]
    async fn scrollback_is_bounded() {
        let (manager, _, _) = manager();
        manager.create(node("t5", "process.stdout.write('x'.repeat(50000)+'END');setInterval(()=>{},1000)", &[])).unwrap();
        for _ in 0..200 {
            if manager.scrollback("t5").is_some_and(|s| s.ends_with("END")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let tail = manager.scrollback("t5").unwrap();
        assert!(tail.ends_with("END"));
        assert!(tail.chars().count() <= SCROLLBACK_CHARS);
        manager.stop("t5").await;
    }

    #[tokio::test]
    async fn the_time_limit_stops_a_terminal() {
        let (manager, _, _) = manager();
        let mut spec = node("t6", "setInterval(()=>{},1000)", &[]);
        spec.time_limit = Some(Duration::from_millis(300));
        manager.create(spec).unwrap();
        let exit = manager.wait("t6").await.unwrap();
        assert!(exit.timed_out && !exit.stopped);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_stubborn_terminal_child_and_its_grandchild_are_ended_after_the_grace_period() {
        use std::time::Instant;

        let dir = crate::util::test_dir("pty-stubborn");
        let file = dir.join("pids.json");
        let grandchild = "process.on('SIGTERM',()=>{});process.on('SIGHUP',()=>{});require('fs').writeFileSync(process.argv[1],'');setInterval(()=>{},1000)";
        let script = format!(
            "const fs=require('fs'),{{spawn}}=require('child_process');process.on('SIGTERM',()=>{{}});process.on('SIGHUP',()=>{{}});\
             const g=spawn(process.execPath,['-e',{grandchild:?},process.argv[1]+'.ready'],{{stdio:'ignore'}});\
             fs.writeFileSync(process.argv[1],JSON.stringify({{child:process.pid,grandchild:g.pid}}));setInterval(()=>{{}},1000)"
        );
        let (manager, _, exits) = manager();
        let mut spec = node("t7", &script, &[&file.to_string_lossy()]);
        spec.grace = Duration::from_millis(300);
        manager.create(spec).unwrap();
        let ready = dir.join("pids.json.ready");
        for _ in 0..400 {
            if file.exists() && ready.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pids: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let (child, grand) = (pids["child"].as_i64().unwrap() as i32, pids["grandchild"].as_i64().unwrap() as i32);
        let alive = |pid: i32| {
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
                && !std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|s| s.split(") ").nth(1).is_some_and(|r| r.starts_with('Z')))
        };
        let requested = Instant::now();
        let stopping = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.stop("t7").await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(manager.has("t7"), "not released before the exit");
        let exit = stopping.await.unwrap().unwrap();
        assert!(requested.elapsed() >= Duration::from_millis(250));
        assert!(exit.stopped);
        assert!(!manager.has("t7"));
        assert_eq!(lock(&exits).len(), 1);
        assert!(!alive(child));
        let mut grand_gone = false;
        for _ in 0..80 {
            if !alive(grand) {
                grand_gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        for pid in [child, grand] {
            let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL);
        }
        assert!(grand_gone, "the grandchild is ended too");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn stop_all_ends_every_terminal() {
        let (manager, _, _) = manager();
        manager.create(node("a", "setInterval(()=>{},1000)", &[])).unwrap();
        manager.create(node("b", "process.on('SIGTERM',()=>{});setInterval(()=>{},1000)", &[])).unwrap();
        assert_eq!(manager.stop_all(Duration::from_secs(5)).await, 0);
    }
}
