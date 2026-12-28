//! The words a scheduled task is stored and answered with: its limits, what to do with missed slots,
//! and why a run was skipped or failed. The codes and limits equal `packages/shared/src/schedule.ts`
//! (`SCHEDULE_LIMITS`, `SCHEDULE_REASON_CODES`, …); a test compares the two.

pub const NAME_MAX_CHARS: usize = 40;
pub const CONTENT_MAX_CHARS: usize = 2000;
pub const PER_SESSION: i64 = 5;
pub const ENABLED_TOTAL: i64 = 20;
pub const RUNS_KEPT: i64 = 100;
pub const GRACE_MAX_MINUTES: i64 = 720;
/// How much of an error the run row repeats.
const TURN_ERROR_MAX_CHARS: usize = 300;

/// What happens to the slots that passed while the app was closed or the machine asleep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missed {
    /// They are noted and not made up for (the default).
    Skip,
    /// The latest one is made up for when it is at most `grace_minutes` old; the others are noted.
    LatestWithinGrace,
}

impl Missed {
    pub fn code(self) -> &'static str {
        match self {
            Missed::Skip => "skip",
            Missed::LatestWithinGrace => "latest_within_grace",
        }
    }

    pub fn from_code(code: &str) -> Option<Missed> {
        [Missed::Skip, Missed::LatestWithinGrace].into_iter().find(|m| m.code() == code)
    }
}

/// What made a run: its slot came, or the user clicked "run now".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Scheduled,
    Manual,
}

impl Trigger {
    pub fn code(self) -> &'static str {
        match self {
            Trigger::Scheduled => "scheduled",
            Trigger::Manual => "manual",
        }
    }
}

/// Why a run was skipped or failed (design 3.3 G1–G6, 3.4, 3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    ApprovalOff,
    ApprovalPhrase,
    DirectMention,
    RevisionPrefix,
    SkillNotGranted,
    Compact,
    BusyPlanning,
    BusyExecuting,
    BusyPendingPlan,
    BusyActiveThread,
    Missed,
    CostUnconfirmed,
    PostFailed,
    StoppedBeforeStart,
    TurnFailed,
}

impl Reason {
    #[cfg(test)]
    pub const ALL: [Reason; 15] = [
        Reason::ApprovalOff,
        Reason::ApprovalPhrase,
        Reason::DirectMention,
        Reason::RevisionPrefix,
        Reason::SkillNotGranted,
        Reason::Compact,
        Reason::BusyPlanning,
        Reason::BusyExecuting,
        Reason::BusyPendingPlan,
        Reason::BusyActiveThread,
        Reason::Missed,
        Reason::CostUnconfirmed,
        Reason::PostFailed,
        Reason::StoppedBeforeStart,
        Reason::TurnFailed,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Reason::ApprovalOff => "approval_off",
            Reason::ApprovalPhrase => "approval_phrase",
            Reason::DirectMention => "direct_mention",
            Reason::RevisionPrefix => "revision_prefix",
            Reason::SkillNotGranted => "skill_not_granted",
            Reason::Compact => "compact_command",
            Reason::BusyPlanning => "busy_planning",
            Reason::BusyExecuting => "busy_executing",
            Reason::BusyPendingPlan => "busy_pending_plan",
            Reason::BusyActiveThread => "busy_active_thread",
            Reason::Missed => "missed",
            Reason::CostUnconfirmed => "cost_unconfirmed",
            Reason::PostFailed => "post_failed",
            Reason::StoppedBeforeStart => "stopped_before_start",
            Reason::TurnFailed => "turn_failed",
        }
    }

    /// The status of the run row a reason goes with.
    pub fn status(self) -> &'static str {
        match self {
            Reason::ApprovalOff
            | Reason::ApprovalPhrase
            | Reason::DirectMention
            | Reason::RevisionPrefix
            | Reason::SkillNotGranted
            | Reason::Compact
            | Reason::CostUnconfirmed => "skipped_gate",
            Reason::BusyPlanning | Reason::BusyExecuting | Reason::BusyPendingPlan | Reason::BusyActiveThread => "skipped_busy",
            Reason::Missed => "skipped_missed",
            Reason::PostFailed => "failed",
            Reason::StoppedBeforeStart | Reason::TurnFailed => "posted",
        }
    }

    /// The reason in plain words, without saying what follows from it.
    pub fn cause(self) -> &'static str {
        match self {
            Reason::ApprovalOff => "这个会话关掉了方案确认，定时任务只在需要你确认方案的会话里说话",
            Reason::ApprovalPhrase => "这句话等于替你确认方案，确认方案只能由你自己来",
            Reason::DirectMention => "这句话点名了成员，会跳过方案直接派活",
            Reason::RevisionPrefix => "这句话以“修改意见”开头，会被当成对方案的修改",
            Reason::SkillNotGranted => "这句话点名的技能在本项目没有启用",
            Reason::Compact => "这句话是压缩记忆的命令，不是交给主控的事",
            Reason::BusyPlanning => "主控还在处理上一条消息",
            Reason::BusyExecuting => "上次的任务还在执行",
            Reason::BusyPendingPlan => "上次的方案还在等你确认，或有句没开始的话在等你",
            Reason::BusyActiveThread => "还有成员在干活",
            Reason::Missed => "应用没有打开，或电脑在睡眠",
            Reason::CostUnconfirmed => "换了主控，或改过内容、时间，或者费用说明更新过，需要你重新确认费用",
            Reason::PostFailed => "消息没能发出",
            Reason::StoppedBeforeStart => "已经发出，但应用在开始规划前退出了",
            Reason::TurnFailed => "已经发出，但主控没能完成规划",
        }
    }

    /// The text of a run row that stands for `times` slots.
    pub fn text(self, times: i64) -> String {
        match self {
            Reason::Missed => format!("{}，错过 {times} 次。", self.cause()),
            Reason::PostFailed => format!("{}，请稍后重试。", self.cause()),
            Reason::StoppedBeforeStart | Reason::TurnFailed => format!("{}，请到会话里重新发送。", self.cause()),
            _ => format!("{}，这次没有发送。", self.cause()),
        }
    }

    /// The text of a posted run whose turn broke off: what went wrong, as the session was told.
    pub fn turn_failed(detail: &str) -> String {
        let detail = detail.trim();
        let mut short: String = detail.chars().take(TURN_ERROR_MAX_CHARS).collect();
        if short.len() < detail.len() {
            short.push('…');
        }
        format!("{}：{}。请到会话里重新发送。", Reason::TurnFailed.cause(), short.trim_end_matches('。'))
    }
}
