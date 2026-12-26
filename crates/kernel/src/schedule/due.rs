// 改编自 Orca（https://github.com/stablyai/orca）提交 3381ac9 的 src/main/automations/dispatch/automation-wake-settle.ts、src/main/automations/dispatch/dispatch-refusal.ts
// Copyright (c) 2026 Lovecast Inc. MIT 许可，全文见 THIRD-PARTY-NOTICES.md 第 7 节
// 本项目的改动：在 Rust 里重写成纯函数——没有系统“清醒时钟”，用两拍之间墙上时间的跳变判断刚唤醒；迟到判定照搬；默认不补跑，错过的槽位合成一段

//! What falls due at an instant, and whether the machine has been awake long enough to act on it.
//! Nothing here reads a clock.

use super::model::Missed;
use super::occurrence::{MINUTE_MS, Zone, latest_at_or_before, slots_between, spread_ms};
use super::spec::Spec;

/// How often the kernel looks (design 2.2).
pub const TICK_MS: i64 = 30_000;
/// After a wake nothing is posted for this long: a short dark wake must not start anything.
pub const WAKE_SETTLE_MS: i64 = 2 * MINUTE_MS;
/// How late a run may be and still count as on time: two minutes of jitter and one tick.
pub const LATE_TOLERANCE_MS: i64 = 2 * MINUTE_MS + TICK_MS;
/// More missed slots than this are counted as this many.
const COUNT_LIMIT: usize = 10_000;

/// Slots in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub first: i64,
    pub last: i64,
    pub times: i64,
}

fn span(slots: &[i64]) -> Option<Span> {
    Some(Span { first: *slots.first()?, last: *slots.last()?, times: slots.len() as i64 })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Due {
    /// Every slot is too old for the task's policy.
    Missed(Span),
    /// `slot` runs now: on time, or (`late`) made up for. The slots before it were missed.
    Run { slot: i64, late: bool, earlier: Option<Span> },
}

/// What a task whose next slot is `next_run_at` has to do at `now`. `held` is how long the wake
/// gate kept this pass waiting; that and the task's spread are not lateness.
pub fn due(id: &str, spec: &Spec, zone: &dyn Zone, next_run_at: i64, policy: (Missed, i64), now: i64, held: i64) -> Option<Due> {
    let starts = |slot: i64| slot + spread_ms(id, spec, zone, slot);
    let mut slots = slots_between(spec, zone, next_run_at - 1, now, COUNT_LIMIT);
    if slots.len() == COUNT_LIMIT
        && let (Some(last), Some(latest)) = (slots.last_mut(), latest_at_or_before(spec, zone, now))
    {
        *last = latest;
    }
    while slots.last().is_some_and(|slot| starts(*slot) > now) {
        slots.pop();
    }
    let all = span(&slots)?;
    let late_by = now - held - starts(all.last);
    let grace = match policy {
        (Missed::Skip, _) => 0,
        (Missed::LatestWithinGrace, minutes) => minutes * MINUTE_MS,
    };
    if late_by > grace + LATE_TOLERANCE_MS {
        return Some(Due::Missed(all));
    }
    Some(Due::Run { slot: all.last, late: late_by > LATE_TOLERANCE_MS, earlier: span(&slots[..slots.len() - 1]) })
}

/// Holds every run back until the machine has been awake for `WAKE_SETTLE_MS`. A gap of more than
/// three ticks between two looks, or a clock that went back, counts as a wake; the first look
/// after the kernel starts does not.
#[derive(Debug, Default)]
pub struct WakeGate {
    last: Option<i64>,
    /// The first look that was held back, and the latest wake.
    held: Option<(i64, i64)>,
}

impl WakeGate {
    /// `None` while held back; otherwise how long the runs of this look were held back, at most
    /// the settle wait and one tick.
    pub fn admit(&mut self, now: i64) -> Option<i64> {
        let gap = self.last.replace(now).map_or(0, |last| now - last);
        if !(0..=3 * TICK_MS).contains(&gap) {
            self.held = Some((self.held.map_or(now, |(first, _)| first), now));
        }
        let Some((first, woke)) = self.held else { return Some(0) };
        if now - woke < WAKE_SETTLE_MS {
            return None;
        }
        self.held = None;
        Some((now - first).clamp(0, WAKE_SETTLE_MS + TICK_MS))
    }
}
