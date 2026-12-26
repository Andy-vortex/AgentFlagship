use super::*;

#[test]
fn the_soft_limit_goes_up_to_what_is_wanted_or_allowed_and_never_down() {
    let raise = |soft, hard, most: u64| {
        let mut set_to = Vec::new();
        let raised = raise_with(soft, hard, |to| {
            assert!(to <= hard, "above the hard limit the system refuses it: {to} > {hard}");
            let taken = to <= most;
            if taken {
                set_to.push(to);
            }
            taken
        });
        assert_eq!((raised.before, raised.hard), (soft, hard));
        // What it says is what the system was last told.
        assert_eq!(raised.after, set_to.last().copied().unwrap_or(soft));
        raised.after
    };
    assert_eq!(raise(256, u64::MAX, u64::MAX), WANTED, "macOS: 256, hard limit unlimited");
    assert_eq!(raise(256, 600, u64::MAX), 600, "no further than the hard limit");
    assert_eq!(raise(256, 256, u64::MAX), 256);
    assert_eq!(raise(WANTED, u64::MAX, u64::MAX), WANTED);
    assert_eq!(raise(65_536, u64::MAX, u64::MAX), 65_536, "a higher limit is left alone");
    // `kern.maxfilesperproc` below the hard limit: as far as it lets us.
    let part = raise(256, u64::MAX, 700);
    assert!((512..=700).contains(&part), "{part}");
    assert_eq!(raise(256, u64::MAX, 0), 256, "always refused: it stays, and that is all");
}

/// A member holds at most this many of the kernel's descriptors while it runs; the test with real programs below.
const HELD: usize = 6;

#[test]
fn there_is_room_for_a_hundred_members_and_select_still_works() {
    const { assert!((WANTED as usize - 64) / HELD >= 100) };
    // FD_SETSIZE, on Linux and macOS alike. The children get this limit.
    const { assert!(WANTED <= 1024) };
}

#[test]
fn an_error_that_names_the_limit_is_told_in_words() {
    let std_text = "Too many open files (os error 24)";
    let portable_pty = "failed to openpty: Os { code: 24, kind: Uncategorized, message: \"Too many open files\" }";
    assert_eq!(named(std_text, true), Some(Full::Kernel));
    assert_eq!(named(portable_pty, true), Some(Full::Kernel));
    assert_eq!(named("Too many open files in system (os error 23)", true), Some(Full::System));
    for other in ["No such file or directory (os error 2)", "x (os error 240)", "Os { code: 2, kind: NotFound }", "24"] {
        assert_eq!(named(other, true), None, "{other}");
    }
    for text in [std_text, portable_pty, "(os error 23)"] {
        assert_eq!(named(text, false), None, "24 is another error on Windows");
    }
    let kernel = told(Full::Kernel, Some(256));
    assert!(kernel.contains("上限（256 个）") && kernel.contains("再重试"), "{kernel}");
    assert!(told(Full::System, Some(256)).contains("整台电脑"));
}

#[cfg(windows)]
#[test]
fn windows_is_left_alone() {
    raise_at_start();
    assert_eq!(reason("(os error 24)"), None);
    assert_eq!(reason_now("(os error 24)"), None);
    assert_eq!(crate::start_failure("unable to open database file"), "unable to open database file");
}

/// With real programs. The limit belongs to the whole process, and so does the list of open files: each
/// test runs alone in a child test process, started with the limits it is about.
#[cfg(unix)]
mod real {
    use super::super::*;
    use super::HELD;
    use crate::process::{self, Output, Spec};
    use crate::pty::{PtyError, PtyEvent, PtyManager, PtySpec};
    use nix::sys::resource::{Resource, getrlimit};
    use std::fs::File;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Only against a hanging test; says nothing about how fast the kernel is.
    const HANG_GUARD: Duration = Duration::from_secs(60);
    const EXPECTED: &str = "AF_KERNEL_TEST_OPEN_FILES";
    /// Starts a line that belongs into the log of the test run although the test passes.
    const FIGURE: &str = "open files: ";

    /// In the child: what it was told to expect. In the first process: runs the test `name` again under
    /// these limits, and `None` once it has passed.
    fn alone(name: &str, soft: u64, hard: u64, expected: u64) -> Option<u64> {
        if let Ok(expected) = std::env::var(EXPECTED) {
            return Some(expected.parse().unwrap());
        }
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("ulimit -Sn {soft} && ulimit -Hn {hard} && exec \"$0\" \"$@\"")])
            .arg(std::env::current_exe().unwrap())
            .args([name.split_once("::").unwrap().1, "--exact", "--test-threads=1", "--nocapture"])
            .env(EXPECTED, expected.to_string())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{name} with {soft}/{hard}: {text}");
        // Past the capture of the test harness.
        let mut log = std::io::stderr().lock();
        for line in text.lines().filter_map(|l| l.find(FIGURE).map(|at| &l[at..])) {
            let _ = writeln!(log, "{line}");
        }
        None
    }

    async fn guarded<T>(what: &str, work: impl Future<Output = T>) -> T {
        tokio::time::timeout(HANG_GUARD, work).await.unwrap_or_else(|_| panic!("{what}: nothing happens any more"))
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let wait = async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        guarded(what, wait).await;
    }

    /// Descriptors this process has open, without the one that reads the list.
    fn open() -> usize {
        std::fs::read_dir("/dev/fd").unwrap().count() - 1
    }

    fn soft() -> u64 {
        getrlimit(Resource::RLIMIT_NOFILE).unwrap().0
    }

    /// The output of the stand-ins, all in one.
    type Said = Arc<Mutex<String>>;

    fn said(said: &Said) -> String {
        said.lock().unwrap().clone()
    }

    fn terminals() -> (PtyManager, Said) {
        let text = Said::default();
        let to = text.clone();
        let manager = PtyManager::new(Arc::new(move |event| {
            if let PtyEvent::Data { data, .. } = event {
                to.lock().unwrap().push_str(&data);
            }
        }));
        (manager, text)
    }

    /// Runs until it is stopped.
    const STAYS: &str = "echo up; exec sleep 600";

    fn terminal(id: &str, script: &str) -> PtySpec {
        PtySpec::new(id, "session", "/bin/sh", vec!["-c".into(), script.into()], std::env::temp_dir())
    }

    fn piped(script: &str, to: &Said) -> Spec {
        let to = to.clone();
        Spec::new("/bin/sh", ["-c", script]).output(Output::Stream(Arc::new(move |text| to.lock().unwrap().push_str(text))))
    }

    /// Notes the most files open at one time while it lives, as far as it looks in time.
    struct Highest(Arc<AtomicBool>, Arc<AtomicUsize>, Option<std::thread::JoinHandle<()>>);

    impl Highest {
        fn watch() -> Highest {
            let (stop, most) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
            let (s, m) = (stop.clone(), most.clone());
            let thread = std::thread::spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    m.fetch_max(open(), Ordering::SeqCst);
                    std::thread::yield_now();
                }
            });
            Highest(stop, most, Some(thread))
        }

        fn seen(mut self) -> usize {
            self.0.store(true, Ordering::SeqCst);
            self.2.take().unwrap().join().unwrap();
            self.1.load(Ordering::SeqCst)
        }
    }

    const MEMBERS: usize = 20;

    fn figure(kind: &str, before: usize, running: usize, highest: usize) {
        let held = running - before;
        println!(
            "{FIGURE}{kind}: {before} before, {running} with {MEMBERS} running ({:.2} each), highest seen while they started {highest}",
            held as f64 / MEMBERS as f64
        );
        assert!(held <= HELD * MEMBERS, "{kind}: {held} descriptors for {MEMBERS} members");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_running_member_holds_a_handful() {
        let name = concat!(module_path!(), "::a_running_member_holds_a_handful");
        if alone(name, 1024, 1024, 0).is_none() {
            return;
        }
        let ups = |text: &Said| said(text).matches("up").count();
        // What the first member sets up for all, the control socket, is not counted to the others.
        let (manager, text) = terminals();
        manager.create(terminal("first", STAYS)).unwrap();
        until("the first terminal", || ups(&text) == 1).await;
        guarded("its stop", manager.stop_all(HANG_GUARD)).await;
        let first = Said::default();
        let running = guarded("the first piped member", process::spawn_async(piped("echo up", &first).contain_subtree())).await.unwrap();
        guarded("its end", running.wait()).await;

        let (manager, text) = terminals();
        let (before, highest) = (open(), Highest::watch());
        for n in 0..MEMBERS {
            manager.create(terminal(&format!("t{n}"), STAYS)).unwrap();
        }
        until("the terminals", || ups(&text) == MEMBERS).await;
        let most = highest.seen();
        figure("terminal members", before, open(), most);
        guarded("the stop of the terminals", manager.stop_all(HANG_GUARD)).await;
        until("the terminals give back what they held", || open() <= before).await;

        for (kind, contained) in [("piped members", true), ("plain children (git)", false)] {
            let text = Said::default();
            let (before, highest) = (open(), Highest::watch());
            let mut all = Vec::new();
            for _ in 0..MEMBERS {
                let spec = piped(STAYS, &text);
                let spec = if contained { spec.with_stdin().contain_subtree() } else { spec };
                all.push(guarded(kind, process::spawn_async(spec)).await.unwrap());
            }
            until(kind, || ups(&text) == MEMBERS).await;
            let most = highest.seen();
            figure(kind, before, open(), most);
            for running in &all {
                guarded("the stop", running.stop()).await;
            }
            drop(all);
            until("they give back what they held", || open() <= before).await;
        }

        // A provider that takes the request and does not answer. Its ends of the connections are ours too.
        let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", provider.local_addr().unwrap());
        let (before, highest) = (open(), Highest::watch());
        let calls: Vec<_> = (0..MEMBERS)
            .map(|_| {
                let url = url.clone();
                tokio::spawn(async move { crate::net::send(crate::net::Request::get(&url, HANG_GUARD)).await.is_ok() })
            })
            .collect();
        let mut ends = Vec::new();
        for _ in 0..MEMBERS {
            ends.push(guarded("a call", provider.accept()).await.unwrap());
        }
        let most = highest.seen();
        figure("API members", before, open() - ends.len(), most.saturating_sub(ends.len()));
        calls.iter().for_each(|call| call.abort());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_kernel_raises_its_limit_and_every_child_has_the_same() {
        let name = concat!(module_path!(), "::the_kernel_raises_its_limit_and_every_child_has_the_same");
        // From 256 as on macOS; under a low hard limit; with a high limit that the user set.
        let mut child = None;
        for (soft, hard, expected) in [(256, 4096, 1024), (256, 600, 600), (2048, 4096, 2048)] {
            child = alone(name, soft, hard, expected);
            if child.is_some() {
                break;
            }
        }
        let Some(expected) = child else { return };
        raise_at_start();
        assert_eq!(soft(), expected);
        // Only to know: Node raises its own limit and hands that on to what it starts, as most AI CLIs do.
        let text = Said::default();
        let script = "process.stdout.write(require('child_process').execSync('ulimit -Sn').toString().trim())";
        let to = text.clone();
        let node = Spec::new("node", ["-e", script]).output(Output::Stream(Arc::new(move |out| to.lock().unwrap().push_str(out))));
        guarded("node", guarded("its start", process::spawn_async(node)).await.unwrap().wait()).await;
        println!("{FIGURE}limit {expected}: what a program started by node gets: {}", said(&text));

        const SAYS: &str = "echo \"limit=$(ulimit -Sn).\"";
        let shown = format!("limit={expected}.");
        let (manager, text) = terminals();
        let (_, watched) = manager.create_watched(terminal("t", SAYS)).unwrap();
        guarded("the terminal", watched.wait()).await;
        assert!(said(&text).contains(&shown), "a terminal member has {}, not {shown}", said(&text));
        for contained in [true, false] {
            let text = Said::default();
            let spec = piped(SAYS, &text);
            let spec = if contained { spec.contain_subtree() } else { spec };
            guarded("the child", guarded("its start", process::spawn_async(spec)).await.unwrap().wait()).await;
            assert!(said(&text).contains(&shown), "contained {contained}: has {}, not {shown}", said(&text));
        }
    }

    /// Opens files until none is left, then closes `free` of them.
    fn fill(free: usize) -> Vec<File> {
        let mut held: Vec<File> = std::iter::from_fn(|| File::open("/dev/null").ok()).collect();
        assert!(held.len() > free, "nothing to fill");
        held.truncate(held.len() - free);
        held
    }

    /// A start needs more descriptors than a running member holds. With any number left it either works or
    /// says that the limit is what is in the way.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn with_none_left_everything_says_so() {
        let name = concat!(module_path!(), "::with_none_left_everything_says_so");
        if alone(name, 256, 256, 0).is_none() {
            return;
        }
        const MOST: usize = 24;
        let words = "上限（256 个）";
        let dir = crate::util::test_dir("open-files");
        drop(crate::db::open_database(&dir).unwrap());
        let (manager, text) = terminals();
        // Everything that is set up once, is.
        let (_, watched) = manager.create_watched(terminal("first", "echo up")).unwrap();
        guarded("the first terminal", watched.wait()).await;
        let first = guarded("the first piped member", process::spawn_async(piped("echo up", &text).contain_subtree())).await.unwrap();
        guarded("its end", first.wait()).await;

        let mut started = Vec::new();
        for free in 0..=MOST {
            let held = fill(free);
            let start = manager.create_watched(terminal(&format!("t{free}"), "echo up"));
            drop(held);
            match start {
                Ok((_, watched)) => {
                    guarded("a terminal", watched.wait()).await;
                    started.push(free);
                }
                Err(PtyError::NoOpenFiles(reason)) => assert!(reason.contains(words), "{reason}"),
                Err(other) => panic!("a terminal with {free} left: {other:?}"),
            }
        }
        assert!(!started.contains(&0) && started.contains(&MOST), "terminals started with {started:?} left");

        for contained in [true, false] {
            let mut started = Vec::new();
            for free in 0..=MOST {
                let spec = piped("echo up", &text).with_stdin();
                let spec = if contained { spec.contain_subtree() } else { spec };
                let held = fill(free);
                let start = guarded("a start", process::spawn_async(spec)).await;
                drop(held);
                match start {
                    Ok(running) => {
                        guarded("a piped member", running.wait()).await;
                        started.push(free);
                    }
                    Err(error) => {
                        let reason = error.no_open_files().unwrap_or_else(|| panic!("with {free} left: {error:?}"));
                        assert!(reason.contains(words) && error.to_string().contains(&reason), "{error}");
                    }
                }
            }
            assert!(!started.contains(&0) && started.contains(&MOST), "contained {contained}: started with {started:?} left");
        }

        let held = fill(0);
        let database = crate::db::open_database(&dir).err().expect("no file for the database").to_string();
        let told = crate::start_failure(&database);
        let request = crate::net::Request::get("http://127.0.0.1:9/", Duration::from_secs(5));
        let call = crate::net::send(request).await.unwrap_err().to_string();
        let call_told = reason_now(&call);
        drop(held);
        assert!(told.starts_with(&database) && told.contains(words), "{told}");
        assert!(call_told.as_ref().is_some_and(|t| t.contains(words)), "{call}: {call_told:?}");
        // With files left the same words say nothing about a limit.
        assert_eq!(crate::start_failure(&database).contains(words), reason(&database).is_some());
        assert_eq!(crate::start_failure("unable to open database file"), "unable to open database file");
    }
}
