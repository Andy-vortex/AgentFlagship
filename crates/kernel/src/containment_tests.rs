use super::*;

/// Not a test of its own: when the kernel's unit tests start a terminal, the "shim" is this test
/// binary running only this function (see `shim_launch`). Does nothing in a normal run.
#[test]
fn shim_entry() {
    let Some(spec) = std::env::var_os(TEST_SHIM_ARGV) else { return };
    let argv: Vec<String> = serde_json::from_str(&spec.to_string_lossy()).expect("shim argv");
    let argv: Vec<OsString> = argv.into_iter().map(OsString::from).collect();
    std::process::exit(divert_shim_args(&argv).unwrap_or(99));
}

#[test]
fn only_a_shim_command_line_is_diverted() {
    assert_eq!(divert_shim_args(&[]), None);
    assert_eq!(divert_shim_args(&["--mcp-stdio".into()]), None);
    assert_eq!(divert_shim_args(&["--ready-file".into(), contain::common::SHIM_FLAG.into()]), None);
    // A malformed shim command line is the shim's setup failure, not a kernel start.
    assert_eq!(divert_shim_args(&[contain::common::SHIM_FLAG.into()]), Some(contain::common::SHIM_SETUP_FAILED));
}

#[test]
fn tokens_are_remembered_with_their_attempt() {
    let token = issue_token().unwrap();
    assert_eq!(token_state(Some(&token)), TokenState::Running);
    attempt_ended(&token);
    assert_eq!(token_state(Some(&token)), TokenState::Ended);
    assert_eq!(token_state(Some(&Token::generate().unwrap())), TokenState::Foreign);
    assert_eq!(token_state(None), TokenState::Absent);
}

#[test]
fn adopted_processes_follow_the_token_rules() {
    // Zombies are only reaped, whoever they are.
    for token in [TokenState::Absent, TokenState::Foreign, TokenState::Running, TokenState::Ended] {
        assert_eq!(judge_adopted(true, token, false), Adopted::Reap);
    }
    // Without one of our tokens: report only, never a signal, even when idle (9.2 #5).
    assert_eq!(judge_adopted(false, TokenState::Absent, true), Adopted::Report);
    assert_eq!(judge_adopted(false, TokenState::Foreign, true), Adopted::Report);
    // A running attempt's process is that executor's member.
    assert_eq!(judge_adopted(false, TokenState::Running, true), Adopted::Leave);
    // An ended attempt's process is killed only when nothing runs (or at shutdown).
    assert_eq!(judge_adopted(false, TokenState::Ended, false), Adopted::Wait);
    assert_eq!(judge_adopted(false, TokenState::Ended, true), Adopted::Kill);
}

#[test]
fn known_children_are_registered_and_forgotten() {
    register_child(4_000_000_001);
    assert!(is_known_child(4_000_000_001));
    unregister_child(4_000_000_001);
    assert!(!is_known_child(4_000_000_001));
}

#[test]
fn known_child_guard_unregisters_on_drop_and_unwind() {
    let pid_drop = 4_000_000_011;
    {
        let _guard = KnownChildGuard::register(pid_drop);
        assert!(is_known_child(pid_drop));
    }
    assert!(!is_known_child(pid_drop));

    let pid_unwind = 4_000_000_012;
    let _ = std::panic::catch_unwind(|| {
        let _guard = KnownChildGuard::register(pid_unwind);
        assert!(is_known_child(pid_unwind));
        panic!("simulated unwind");
    });
    assert!(!is_known_child(pid_unwind));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sweep_adopted_skips_running_process_layer_children() {
    let registry = std::sync::Arc::new(crate::process::Registry::default());
    let spec = crate::process::Spec::new("sleep", ["30"]);
    let running = crate::process::spawn_in(spec, &registry).unwrap();
    let pid = running.pid().unwrap();
    assert!(is_known_child(pid));

    let me = contain::posix::own_pid();
    let table = contain::posix::process_table().unwrap();
    assert!(table.entries.iter().any(|e| e.pid == pid && e.ppid == me));
    let known = children::known();
    assert!(adopted_children(&table, me, &known).iter().all(|e| e.pid != pid));

    let _ = running.stop().await;
    assert!(!is_known_child(pid));
}

#[test]
fn hardening_outcome_maps_to_expected_log_level_and_message() {
    let ok: Result<(), String> = Ok(());
    let err: Result<(), String> = Err("access denied".into());

    assert_eq!(hardening_log(true, Some(&ok)), Some(HardeningLog::Info("内核进程加固已启用")));
    assert_eq!(hardening_log(false, Some(&ok)), None);

    assert_eq!(
        hardening_log(true, Some(&err)),
        Some(HardeningLog::Warn { message: "内核进程加固失败", error: Some("access denied".into()) })
    );
    assert_eq!(
        hardening_log(false, Some(&err)),
        Some(HardeningLog::Warn { message: "内核进程加固失败", error: Some("access denied".into()) })
    );

    assert_eq!(hardening_log(true, None), Some(HardeningLog::Warn { message: "内核进程加固尚未执行（init_process 未调用）", error: None }));
    assert_eq!(
        hardening_log(false, None),
        Some(HardeningLog::Warn { message: "内核进程加固尚未执行（init_process 未调用）", error: None })
    );
}

#[test]
fn bye_outcome_requires_drained_true() {
    use contain::common::protocol::ShimMessage;

    assert_eq!(judge_bye(Some(&ShimMessage::Bye { code: 0, drained: true, remaining: 0, unseen: false })), ReleaseOutcome::confirmed());
    assert_eq!(
        judge_bye(Some(&ShimMessage::Bye { code: 0, drained: false, remaining: 3, unseen: false })),
        ReleaseOutcome::unconfirmed(Some(3))
    );
    // Nobody was seen: that is no survivor.
    assert_eq!(
        judge_bye(Some(&ShimMessage::Bye { code: 0, drained: false, remaining: 1, unseen: true })),
        ReleaseOutcome::unconfirmed(Some(0))
    );
    assert_eq!(judge_bye(None), ReleaseOutcome::unconfirmed(None));
    assert_eq!(judge_bye(Some(&ShimMessage::Members { members: Vec::new(), complete: true })), ReleaseOutcome::unconfirmed(None));
}

#[test]
fn link_phase_transitions_are_monotonic_and_never_overwrite_terminal_states() {
    // From Pending, any target is allowed.
    assert_eq!(advance_link_phase(LinkPhase::Pending, LinkPhase::Up), LinkPhase::Up);
    assert_eq!(advance_link_phase(LinkPhase::Pending, LinkPhase::NeverUp), LinkPhase::NeverUp);
    assert_eq!(advance_link_phase(LinkPhase::Pending, LinkPhase::Gone), LinkPhase::Gone);

    // From Up, only Gone is allowed; NeverUp/Pending cannot downgrade it.
    assert_eq!(advance_link_phase(LinkPhase::Up, LinkPhase::Gone), LinkPhase::Gone);
    assert_eq!(advance_link_phase(LinkPhase::Up, LinkPhase::NeverUp), LinkPhase::Up);
    assert_eq!(advance_link_phase(LinkPhase::Up, LinkPhase::Pending), LinkPhase::Up);

    // Terminal states (NeverUp, Gone) can never be overwritten (e.g. by a late wait_leader_inner).
    for next in [LinkPhase::Pending, LinkPhase::Up, LinkPhase::NeverUp, LinkPhase::Gone] {
        assert_eq!(advance_link_phase(LinkPhase::NeverUp, next), LinkPhase::NeverUp);
        assert_eq!(advance_link_phase(LinkPhase::Gone, next), LinkPhase::Gone);
    }

    // Pending abandon/release decides NeverUp iff the one-time gate key was still unused.
    assert_eq!(pending_abandon_phase(true), LinkPhase::NeverUp);
    assert_eq!(pending_abandon_phase(false), LinkPhase::Gone);
}

#[test]
fn missing_link_only_reports_setup_failed_when_settled_never_up() {
    // Pending + key still unused -> NeverUp, safe to report setup_failed.
    let settled = settle_pending_phase(LinkPhase::Pending, || true);
    assert_eq!(settled, LinkPhase::NeverUp);
    assert!(should_report_setup_failed(settled));

    // Pending + key already accepted by shim -> Gone, must not claim executor never started.
    let settled = settle_pending_phase(LinkPhase::Pending, || false);
    assert_eq!(settled, LinkPhase::Gone);
    assert!(!should_report_setup_failed(settled));

    // Already settled to Gone (e.g. by release()) -> never downgraded to NeverUp, never calls revoke_unused.
    let settled = settle_pending_phase(LinkPhase::Gone, || panic!("must not re-check key once settled"));
    assert_eq!(settled, LinkPhase::Gone);
    assert!(!should_report_setup_failed(settled));

    // Already settled to NeverUp -> keeps NeverUp without re-checking key.
    let settled = settle_pending_phase(LinkPhase::NeverUp, || panic!("must not re-check key once settled"));
    assert_eq!(settled, LinkPhase::NeverUp);
    assert!(should_report_setup_failed(settled));
}

#[test]
fn unreaped_process_downgrades_release_outcome_to_unconfirmed() {
    assert_eq!(apply_reap_outcome(ReleaseOutcome::confirmed(), true), ReleaseOutcome::confirmed());
    assert_eq!(apply_reap_outcome(ReleaseOutcome::confirmed(), false), ReleaseOutcome::unconfirmed(None));
    assert_eq!(apply_reap_outcome(ReleaseOutcome::unconfirmed(Some(2)), false), ReleaseOutcome::unconfirmed(Some(2)));
    // Not even the leader's end is known then.
    assert_eq!(apply_reap_outcome(ReleaseOutcome::leader_only(), false), ReleaseOutcome::unconfirmed(None));
    assert_eq!(apply_reap_outcome(ReleaseOutcome::leader_only(), true), ReleaseOutcome::leader_only());
    assert_eq!(apply_reap_outcome(ReleaseOutcome::unconfirmed(Some(2)), true), ReleaseOutcome::unconfirmed(Some(2)));
}

#[test]
fn nobody_is_reaped_or_reported_while_a_child_may_be_unregistered() {
    for found in [Adopted::Reap, Adopted::Report] {
        assert_eq!(spare_the_unregistered(found, true), Adopted::Wait);
        assert_eq!(spare_the_unregistered(found, false), found);
    }
    // These carry a token of ours, so they are known for what they are.
    for found in [Adopted::Kill, Adopted::Leave, Adopted::Wait] {
        assert_eq!(spare_the_unregistered(found, true), found);
    }
}

#[test]
fn a_child_may_be_unregistered_as_long_as_somebody_has_the_lock() {
    // Other tests start children meanwhile; while this one has the lock none of them can.
    let guard = spawn_lock();
    assert!(being_created() && held::here());
    drop(guard);
    assert!(!held::here());
}

/// In a process of its own: the sweep reaps every child of the process that is not registered.
#[cfg(target_os = "linux")]
#[test]
fn the_sweep_leaves_a_child_that_is_not_registered_yet_to_its_starter() {
    const ALONE: &str = "AF_KERNEL_TEST_SWEEP_ALONE";
    let name = "containment::tests::the_sweep_leaves_a_child_that_is_not_registered_yet_to_its_starter";
    if std::env::var_os(ALONE).is_none() {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command.args([name, "--exact", "--nocapture", "--test-threads=1"]).env(ALONE, "1");
        let out = command.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
        return;
    }
    init_process();
    // Ended, and not waited for: what `create` has in hand between the start and the registration.
    let ended = || {
        let child = std::process::Command::new("/bin/true").spawn().unwrap();
        // Only against a hanging test.
        let start = std::time::Instant::now();
        while !contain::posix::process_table().unwrap().entries.iter().any(|e| e.pid == child.id() && e.zombie) {
            assert!(start.elapsed() < Duration::from_secs(60), "it does not end");
            std::thread::yield_now();
        }
        child
    };
    let spawning = spawn_lock();
    let mut own = ended();
    sweep_adopted(false);
    assert!(own.wait().expect("still there for its starter").success());
    drop(spawning);
    let mut adopted = ended();
    sweep_adopted(false);
    assert!(adopted.wait().is_err(), "with nobody starting anything it is an orphan and reaped");
}
