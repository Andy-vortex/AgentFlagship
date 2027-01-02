//! The orchestrator: reading chat messages, planning with the supervisor CLI and the plan approval
//! gate. Runs, workers and recovery come in a later stage. See the module map in
//! `crates/kernel/README.md`.

pub mod adjustment;
pub mod api_model;
pub mod api_worker;
pub mod approve;
pub mod batch_review;
pub mod budget;
pub mod carry_on;
pub mod chat;
mod claude_quota;
pub mod claude_stream;
pub mod cleaner;
pub mod compact;
pub mod complexity;
pub mod control;
pub mod coverage;
mod degraded;
pub mod delivery;
pub mod delivery_check;
pub mod direct;
pub mod dispatch;
pub mod exit_confirm;
pub mod finish;
pub mod git_run;
pub mod given;
pub mod graph;
pub mod insights;
pub mod intent;
pub mod js_syntax;
mod kept_refs;
pub mod late;
pub mod lineup;
pub mod live;
pub mod managed;
pub mod memory;
pub mod mention;
mod nested;
pub mod orphans;
mod own_stash;
pub mod parse;
mod plan_gate;
pub mod plan_json;
pub mod plan_revise;
mod planned_by;
pub mod planner;
mod planning;
pub mod plans;
pub mod plugins;
mod position_limits;
pub mod preflight;
pub mod readback;
pub mod receipt;
pub mod recovery;
pub mod recovery_ops;
mod recovery_policy;
pub mod recovery_state;
pub mod repair;
pub mod review;
pub mod route_sim;
pub mod routing;
pub mod runs;
pub mod say;
pub mod scheduled_turn;
pub mod shown;
pub mod skill_use;
pub mod stages;
pub(crate) mod still_allowed;
pub mod stopping;
pub mod store;
pub mod take_back;
pub mod teams;
pub mod text;
pub mod unattended;
pub mod usage;
pub mod worker;
pub mod worker_prompt;
pub mod worker_tap;
pub mod wrap_up;

#[cfg(test)]
mod abort_tests;
#[cfg(test)]
mod acc_r6b2_tests;
#[cfg(test)]
mod accdlv2b_tests;
#[cfg(test)]
mod accdlv2c2_tests;
#[cfg(test)]
mod ask_again_tests;
#[cfg(test)]
mod check_permission_kept_tests;
#[cfg(test)]
mod dlv2c_tests;
#[cfg(test)]
mod dlv2d_rounds_tests;
#[cfg(test)]
mod dlv2d_tests;
#[cfg(test)]
mod dlv2e_tests;
#[cfg(test)]
mod git_held_tests;
#[cfg(test)]
pub(crate) mod git_landing_tests;
#[cfg(test)]
mod git_others_tests;
#[cfg(test)]
mod git_silence_tests;
#[cfg(test)]
mod lineup_flow_tests;
#[cfg(test)]
mod local_away_tests;
#[cfg(test)]
mod local_consent_tests;
#[cfg(test)]
mod local_early_undo_tests;
#[cfg(test)]
mod local_gone_tests;
#[cfg(test)]
mod local_guard_tests;
#[cfg(all(test, windows))]
mod local_in_use_tests;
#[cfg(test)]
mod local_kept_tests;
#[cfg(test)]
mod local_left_tests;
#[cfg(test)]
mod local_lost_tests;
#[cfg(test)]
mod local_overwrite_look_accept_tests;
#[cfg(test)]
mod local_overwrite_tests;
#[cfg(test)]
mod local_planless_tests;
#[cfg(test)]
pub(crate) mod local_publish_tests;
#[cfg(test)]
mod local_reasons_tests;
#[cfg(test)]
mod local_refused_tests;
#[cfg(test)]
mod local_removal_tests;
#[cfg(test)]
mod local_rights_tests;
#[cfg(test)]
pub(crate) mod local_run_tests;
#[cfg(test)]
mod local_settle_tests;
#[cfg(test)]
mod local_turn_tests;
#[cfg(test)]
pub(crate) mod local_wait_tests;
#[cfg(test)]
pub(crate) mod member_fixture_tests;
#[cfg(test)]
mod org_stamp_tests;
#[cfg(test)]
mod plan_approval_tests;
#[cfg(test)]
mod plan_gate_fixture_tests;
#[cfg(test)]
mod plan_gate_tests;
#[cfg(test)]
mod position_accept_tests;
#[cfg(test)]
mod position_planless_tests;
#[cfg(test)]
mod recovery_checkpoint_tests;
#[cfg(test)]
mod recovery_matrix_tests;
#[cfg(test)]
mod recovery_questions_tests;
#[cfg(test)]
mod recovery_stage_refused_tests;
#[cfg(test)]
mod shown_tests;
#[cfg(test)]
mod skill_gate_tests;
#[cfg(test)]
mod supervisor_fit_tests;
#[cfg(test)]
mod supervisor_swap_tests;
#[cfg(test)]
mod take_back_tests;
#[cfg(test)]
mod unfinished_tests;
#[cfg(test)]
mod worker_clearing_tests;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use serde_json::{Map, Value, json};
use tokio::sync::watch;

/// Thread id of the supervisor's live terminal (`SUPERVISOR_STREAM_THREAD_ID`).
pub const SUPERVISOR_STREAM_THREAD_ID: &str = "__supervisor__";

/// Statuses of a thread that still runs (`ACTIVE_THREAD_STATUSES`).
pub const ACTIVE_THREAD_STATUSES: [&str; 5] = ["PENDING", "DISPATCHING", "RUNNING", "REVIEWING", "REWORKING"];

/// What an agent is doing right now, laid over its listed status (`AgentRuntimeOverlay`).
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    pub status: &'static str,
    pub progress: i64,
    pub title: Option<String>,
}

/// How much of a paused member stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Standing {
    Whole,
    /// `partlyPaused` as its thread tells it.
    Part(Value),
}

/// Orchestrator state kept in memory: agent overlays and the running planner of each session.
#[derive(Default)]
pub struct Orchestrator {
    overlays: Mutex<HashMap<String, Overlay>>,
    /// Members whose task the user has paused, whole or in part; over with the overlay that it was said about.
    paused: Mutex<HashMap<String, Standing>>,
    planners: Mutex<HashMap<String, (u64, watch::Sender<bool>)>>,
    next_planner: AtomicU64,
    /// How many plannings of a session are under way (`planning`).
    plannings: Mutex<HashMap<String, usize>>,
    shutting_down: AtomicBool,
    registry: std::sync::Arc<managed::Registry>,
}

impl Orchestrator {
    pub fn set_overlay(&self, agent: &str, overlay: Option<Overlay>) {
        self.set_paused(agent, None);
        let mut map = self.overlays.lock().unwrap_or_else(|p| p.into_inner());
        match overlay {
            Some(o) => map.insert(agent.to_string(), o),
            None => map.remove(agent),
        };
    }

    /// Whether a due sentence waits for the user on a card with this member's name. What else he is at stays said: only
    /// "ready" and this status are changed.
    pub fn set_waits_to_start(&self, agent: &str, waits: bool) {
        let mut map = self.overlays.lock().unwrap_or_else(|p| p.into_inner());
        match map.get(agent).map(|o| o.status) {
            None if waits => {
                let title = Some("有句定时的话等你开始".into());
                map.insert(agent.to_string(), Overlay { status: store::AWAITING_START, progress: 25, title });
            }
            Some(store::AWAITING_START) if !waits => {
                map.remove(agent);
            }
            _ => {}
        }
    }

    /// Whether the task of a member is paused, for the list of members.
    pub fn set_paused(&self, agent: &str, standing: Option<Standing>) {
        let mut paused = self.paused.lock().unwrap_or_else(|p| p.into_inner());
        match standing {
            Some(standing) => paused.insert(agent.to_string(), standing),
            None => paused.remove(agent),
        };
    }

    /// `buildAgentsList`'s use of overlays: status, progress and the task title after progress.
    pub fn apply_overlays(&self, agents: &mut [Value]) {
        let map = self.overlays.lock().unwrap_or_else(|p| p.into_inner());
        let paused = self.paused.lock().unwrap_or_else(|p| p.into_inner());
        for agent in agents.iter_mut() {
            let Some((id, overlay)) = agent["id"].as_str().and_then(|id| map.get_key_value(id)) else { continue };
            let Value::Object(fields) = agent else { continue };
            let mut next = Map::new();
            for (key, value) in std::mem::take(fields) {
                match key.as_str() {
                    "status" => {
                        next.insert(key, json!(overlay.status));
                    }
                    "progress" => {
                        next.insert(key, json!(overlay.progress));
                        if let Some(title) = &overlay.title {
                            next.insert("currentTaskTitle".into(), json!(title));
                        }
                        match paused.get(id) {
                            Some(Standing::Whole) => next.insert("currentTaskPaused".into(), json!(true)),
                            Some(Standing::Part(partly)) => next.insert("currentTaskPartlyPaused".into(), partly.clone()),
                            None => None,
                        };
                    }
                    _ => {
                        next.insert(key, value);
                    }
                }
            }
            *fields = next;
        }
    }

    /// Registers the planner of a session, cancelling the one it replaces (`planners` map).
    fn start_planner(&self, session: &str) -> (u64, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        let id = self.next_planner.fetch_add(1, Ordering::Relaxed);
        let previous = self.planners.lock().unwrap_or_else(|p| p.into_inner()).insert(session.to_string(), (id, tx));
        if let Some((_, old)) = previous {
            let _ = old.send(true);
        }
        (id, rx)
    }

    fn end_planner(&self, session: &str, id: u64) {
        let mut map = self.planners.lock().unwrap_or_else(|p| p.into_inner());
        if map.get(session).is_some_and(|(current, _)| *current == id) {
            map.remove(session);
        }
    }

    /// Cancels the planner running for a session (`stopAll`); whether there was one.
    pub fn cancel_planner(&self, session: &str) -> bool {
        let planner = self.planners.lock().unwrap_or_else(|p| p.into_inner()).remove(session);
        planner.is_some_and(|(_, tx)| tx.send(true).is_ok())
    }

    fn count_planning(&self, session: &str, begins: bool) {
        let mut all = self.plannings.lock().unwrap_or_else(|p| p.into_inner());
        let count = all.entry(session.to_string()).or_default();
        *count = if begins { *count + 1 } else { count.saturating_sub(1) };
        if *count == 0 {
            all.remove(session);
        }
    }

    fn is_planning(&self, session: &str) -> bool {
        self.plannings.lock().unwrap_or_else(|p| p.into_inner()).contains_key(session)
    }

    /// Cancels every planner on shutdown; cancelled placeholders are then left as they are.
    pub fn shut_down(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        for (_, (_, tx)) in self.planners.lock().unwrap_or_else(|p| p.into_inner()).drain() {
            let _ = tx.send(true);
        }
        for (_, run) in self.registry.all() {
            run.answer(Err(take_back::CLOSING.into()));
        }
    }

    /// Managed runs, worker threads and execution slots.
    pub fn registry(&self) -> std::sync::Arc<managed::Registry> {
        self.registry.clone()
    }

    pub(crate) fn shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlays_replace_status_and_progress_and_add_the_title_after_progress() {
        let o = Orchestrator::default();
        let mut agents = vec![json!({"id": "claude", "status": "IDLE", "isSupervisor": true, "progress": 0, "roleTag": "x"})];
        o.set_overlay("claude", Some(Overlay { status: "PLANNING", progress: 15, title: Some("规划中".into()) }));
        o.apply_overlays(&mut agents);
        let keys: Vec<&str> = agents[0].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["id", "status", "isSupervisor", "progress", "currentTaskTitle", "roleTag"]);
        assert_eq!(agents[0]["status"], json!("PLANNING"));
        // Paused until it is not, or until the member does something else.
        let paused = |o: &Orchestrator| {
            let mut agents = vec![json!({"id": "claude", "status": "IDLE", "progress": 0})];
            o.apply_overlays(&mut agents);
            (agents[0]["currentTaskPaused"] == true, agents[0].get("currentTaskPartlyPaused").cloned())
        };
        let partly = json!({"pids": [7], "reason": "part"});
        o.set_paused("claude", Some(Standing::Whole));
        assert_eq!(paused(&o), (true, None));
        o.set_paused("claude", None);
        assert_eq!(paused(&o), (false, None));
        o.set_paused("claude", Some(Standing::Whole));
        o.set_paused("claude", Some(Standing::Part(partly.clone())));
        assert_eq!(paused(&o), (false, Some(partly)), "one of the two");
        o.set_overlay("claude", Some(Overlay { status: "RUNNING", progress: 25, title: None }));
        assert_eq!(paused(&o), (false, None));
        o.set_overlay("claude", None);
        let mut again = vec![json!({"id": "claude", "status": "IDLE", "progress": 0})];
        o.apply_overlays(&mut again);
        assert_eq!(again[0]["status"], json!("IDLE"));
    }

    #[test]
    fn a_new_planner_cancels_the_previous_one() {
        let o = Orchestrator::default();
        let (first, rx) = o.start_planner("s");
        let (second, rx2) = o.start_planner("s");
        assert!(*rx.borrow());
        o.end_planner("s", first);
        assert!(!*rx2.borrow());
        o.cancel_planner("s");
        assert!(*rx2.borrow());
        o.end_planner("s", second);
    }
}
