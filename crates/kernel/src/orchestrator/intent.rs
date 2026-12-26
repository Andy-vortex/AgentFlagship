//! Reading a chat message: `/skill:` and `@member` directives (`parseUserDirective`), plan-only
//! and approval phrases (planning-intent.ts), status questions (`isTaskStatusInquiry`), the
//! verification split hint and file paths in the text. JavaScript lookaheads are written out as
//! equivalent plain patterns; each is noted where it occurs.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::text::{js_len, js_trim, re};

static EXACT_APPROVAL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:确认方案(?:[，,]\s*立即派发)?|确认执行|开始执行方案|approve plan)[。.!！]?$"));
// JavaScript: `^\/(?:plan|规划|方案)(?=$|[\s:：])\s*[:：]?\s*`. The lookahead only requires the next
// character to be whitespace or a colon, which the rest of the pattern then consumes anyway.
static PLAN_COMMAND: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^/(?:plan|规划|方案)(?:$|(?:\s+[:：]?|[:：])\s*)"));
// The trailing lookahead of the JavaScript pattern becomes a consumed group: the pattern is
// only tested, never used for its match.
static PLAN_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?:^|[，,。.!！?？；;：:\s])(?:请\s*)?(?:只(?:需|要)?|仅(?:需)?|先)\s*(?:做|出|给出?|提供|生成|制定|写)?\s*(?:一份|一下|一个|个)?\s*(?:执行方案|计划书|方案|规划|计划)(?:$|[，,。.!！?？；;：:\s]|再|先|不|暂|等)",
    )
});
static HOLD_EXECUTION: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:不(?:要|用|必)?|暂不|暂缓|先别|等我确认再)\s*(?:实际|自动|直接|立即)?\s*(?:执行|派发|实施|写代码|修改(?:代码|文件))|(?-u:\b)(?:plan only|only (?:make|write|provide) (?:a |the )?plan|do not (?:execute|implement|dispatch))(?-u:\b)",
    )
});
static PLAN_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)方案|规划|计划|(?-u:\b)plan(?-u:\b)"));

pub fn is_exact_plan_approval(text: &str) -> bool {
    EXACT_APPROVAL.is_match(js_trim(text))
}

const REVISION: &str = "修改意见：";

/// What the session keeps of the feedback a plan is revised with.
pub fn revision_note(feedback: &str) -> String {
    format!("{REVISION}{feedback}")
}

/// Whether a stored message is such a note: it belongs to the plan it revises and begins no turn. Both
/// who reads the messages of a session and who must keep a task from saying one ask here.
pub fn is_revision_note(content: &str) -> bool {
    content.starts_with(REVISION)
}

/// `readPlanIntent`: whether the user asked for a plan only, and the goal without a `/plan` prefix.
pub fn read_plan_intent(text: &str) -> (bool, String) {
    if let Some(found) = PLAN_COMMAND.find(text) {
        let goal = js_trim(&text[found.end()..]);
        return (true, if goal.is_empty() { text.to_string() } else { goal.to_string() });
    }
    let plan_only = PLAN_ONLY.is_match(text) || (HOLD_EXECUTION.is_match(text) && PLAN_WORD.is_match(text));
    (plan_only, text.to_string())
}

pub const CLI_AGENT_ALIASES: [(&str, &str); 28] = [
    ("agy", "antigravity"),
    ("antigravity", "antigravity"),
    ("antigravitycli", "antigravity"),
    ("反重力", "antigravity"),
    ("反重力cli", "antigravity"),
    ("grok", "grok"),
    ("gork", "grok"),
    ("grokcli", "grok"),
    ("gorkcli", "grok"),
    ("cursor", "cursor"),
    ("cursoragent", "cursor"),
    ("cursor-agent", "cursor"),
    ("cursorcli", "cursor"),
    ("codebuddy", "codebuddy"),
    ("workbuddy", "codebuddy"),
    ("cbc", "codebuddy"),
    ("腾讯", "codebuddy"),
    ("gemini", "gemini"),
    ("geminicli", "gemini"),
    ("qwen", "qwen"),
    ("qwencode", "qwen"),
    ("tongyi", "qwen"),
    ("千问", "qwen"),
    ("kimi", "kimi"),
    ("kimicode", "kimi"),
    ("moonshot", "kimi"),
    ("copilot", "copilot"),
    ("ghcopilot", "copilot"),
];

pub fn alias(token: &str) -> Option<&'static str> {
    CLI_AGENT_ALIASES.iter().find(|(name, _)| *name == token).map(|(_, id)| *id)
}

/// A send-message request as the orchestrator reads it.
#[derive(Default)]
pub struct Request<'a> {
    pub content: &'a str,
    pub skill_name: Option<&'a str>,
    pub target_agent_id: Option<&'a str>,
    pub thinking_mode: Option<&'a str>,
    pub disable_prerequisites: bool,
    pub attachment_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Directive {
    pub clean_content: String,
    pub target_agent_id: Option<String>,
    pub explicit_skill_name: Option<String>,
    pub thinking_mode: String,
    pub disable_prerequisites: bool,
    pub plan_only: bool,
    pub confirm_plan: bool,
}

static SKILL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)/skill:([a-zA-Z0-9._\-\x{4e00}-\x{9fa5}]+)"));
static MENTION: LazyLock<Regex> = LazyLock::new(|| re(r"@([a-zA-Z0-9._\-\x{4e00}-\x{9fa5}]+)"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"\s+"));

fn lower(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_lowercase()
}

/// `parseUserDirective`. `agents` is the member list (`id`, `name`, `displayName`).
pub fn parse(req: &Request, agents: &[Value]) -> Directive {
    let mut text = js_trim(req.content).to_string();
    let mut skill = req.skill_name.map(js_trim).filter(|s| !s.is_empty()).map(str::to_string);
    let mut target = req.target_agent_id.map(js_trim).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(found) = SKILL.captures(&text) {
        if skill.is_none() {
            skill = Some(found[1].to_string());
        }
        let whole = found[0].to_string();
        text = js_trim(&text.replacen(&whole, "", 1)).to_string();
    }
    if text.contains('@') {
        let mentions: Vec<(String, String)> = MENTION.captures_iter(&text).map(|c| (c[0].to_string(), c[1].to_lowercase())).collect();
        for (whole, token) in mentions {
            let canonical = alias(&token);
            let found = agents.iter().find(|a| {
                let id = lower(&a["id"]);
                target.as_deref().is_none_or(|t| a["id"].as_str() == Some(t))
                    && (id == token
                        || canonical.is_some_and(|c| id == c)
                        || lower(&a["name"]) == token
                        || SPACES.replace_all(&lower(&a["displayName"]), "") == token)
            });
            if let Some(agent) = found {
                target = agent["id"].as_str().map(str::to_string);
                text = js_trim(&text.replacen(&whole, "", 1)).to_string();
                break;
            }
        }
    }
    let source = if text.is_empty() { js_trim(req.content).to_string() } else { text };
    let (plan_only, goal) = read_plan_intent(&source);
    Directive {
        clean_content: goal,
        target_agent_id: if plan_only { None } else { target },
        explicit_skill_name: skill,
        thinking_mode: req.thinking_mode.unwrap_or("auto").to_string(),
        disable_prerequisites: req.disable_prerequisites,
        plan_only,
        confirm_plan: is_exact_plan_approval(req.content)
            && req.target_agent_id.is_none()
            && req.skill_name.is_none()
            && req.attachment_count == 0,
    }
}

#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static STATUS_ENDING: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?:是否完成|完成了吗|完成没有|做好了吗|做好了没|好了吗|好了没|做到哪了?|进展如何|进度如何|什么状态|还有没完成)[？?！!。]*$")
});
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static STATUS_BUILD_REQUEST: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:帮我|请|去|给我|麻烦).*(?:并|然后).*(?:实现|开发|新增|重构|修改|编写|创建|安装|改造|修复|搭建|接入|部署)"));
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static BUILD_ACTION: LazyLock<Regex> = LazyLock::new(|| re(r"(?:实现|开发|新增|重构|修改|编写|创建|安装|改造|修复|搭建|接入|部署)"));
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
static STATUS_WORDS: LazyLock<Regex> = LazyLock::new(|| re(r"(?:进度|进展|什么状态|之前的任务|刚才的任务|上一个任务|上次.*任务|任务.*完)"));

/// `isTaskStatusInquiry`.
#[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
pub fn is_status_inquiry(text: &str) -> bool {
    let cleaned = js_trim(text);
    if cleaned.is_empty() || js_len(cleaned) > 80 {
        return false;
    }
    if STATUS_ENDING.is_match(cleaned) {
        return !STATUS_BUILD_REQUEST.is_match(cleaned);
    }
    !BUILD_ACTION.is_match(cleaned) && STATUS_WORDS.is_match(cleaned)
}

static VERIFY_SPLIT: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(重构|实现|开发|新增|修复|测试|迁移|架构|组件|接口|页面|对接|构建|优化|spec|refactor|implement|build|fix|test)")
});

/// `shouldSplitVerificationTask`.
pub fn should_split_verification(goal: &str, attachment_count: usize, file_count: usize) -> bool {
    if attachment_count > 0 || file_count > 0 {
        return true;
    }
    let trimmed = js_trim(goal);
    js_len(trimmed) >= 28 && VERIFY_SPLIT.is_match(trimmed)
}

static TEXT_PATHS: LazyLock<Regex> = LazyLock::new(|| re(r"(?:packages|src|apps)/[a-zA-Z0-9_.\-/]+\.[a-zA-Z0-9]+"));

/// `extractFilePathsFromText`: up to eight distinct paths under packages/, src/ or apps/.
pub fn file_paths(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for found in TEXT_PATHS.find_iter(text) {
        if !out.iter().any(|p| p == found.as_str()) {
            out.push(found.as_str().to_string());
        }
    }
    out.truncate(8);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plan_intents_match_the_typescript_patterns() {
        assert_eq!(read_plan_intent("/plan 做一个登录页"), (true, "做一个登录页".into()));
        assert_eq!(read_plan_intent("/规划：重写缓存"), (true, "重写缓存".into()));
        assert_eq!(read_plan_intent("/plan"), (true, "/plan".into()));
        assert!(!read_plan_intent("/planner x").0);
        assert!(read_plan_intent("先出一份方案，不要执行").0);
        assert!(read_plan_intent("请只给出方案").0);
        assert!(read_plan_intent("plan only: refactor the cache").0);
        assert!(!read_plan_intent("实现登录页并测试").0);
        assert!(is_exact_plan_approval(" 确认方案 "));
        assert!(is_exact_plan_approval("确认方案，立即派发。"));
        assert!(is_exact_plan_approval("Approve Plan!"));
        assert!(!is_exact_plan_approval("确认方案吧"));
    }

    #[test]
    fn directives_strip_skill_and_mentions() {
        let agents = [
            json!({"id": "codex", "name": "codex", "displayName": "Codex CLI"}),
            json!({"id": "qwen", "name": "qwen", "displayName": "Qwen"}),
        ];
        let d = parse(&Request { content: "/skill:review @千问 看看 src/a.ts", ..Request::default() }, &agents);
        assert_eq!(d.explicit_skill_name.as_deref(), Some("review"));
        assert_eq!(d.target_agent_id.as_deref(), Some("qwen"));
        assert_eq!(d.clean_content, "看看 src/a.ts");
        let d = parse(&Request { content: "@codexcli 修一下", ..Request::default() }, &agents);
        assert_eq!(d.target_agent_id.as_deref(), Some("codex"));
        let d = parse(&Request { content: "确认方案", ..Request::default() }, &agents);
        assert!(d.confirm_plan);
        let d = parse(&Request { content: "确认方案", attachment_count: 1, ..Request::default() }, &agents);
        assert!(!d.confirm_plan);
    }

    #[test]
    fn status_questions_and_paths() {
        assert!(is_status_inquiry("刚才的任务完成了吗？"));
        assert!(!is_status_inquiry("请帮我实现登录并修复进度条"));
        assert!(should_split_verification("x", 0, 1));
        assert!(!should_split_verification("短句", 0, 0));
        assert_eq!(file_paths("改 src/a.ts 和 src/a.ts 以及 packages/x/y.json"), vec!["src/a.ts", "packages/x/y.json"]);
    }

    // TS: planning-approval.test.ts — 显式规划采用常用自然语言变体，不启动工作线程
    #[test]
    fn natural_language_plan_only_variant_is_detected() {
        assert!(read_plan_intent("请只给出一个方案：怎么改设置页？").0);
    }

    // TS: planning-approval.test.ts — UI 给出 targetAgentId 时，点名后的 /plan 仍先规划
    #[test]
    fn directed_plan_command_with_ui_target_stays_plan_only() {
        let agents = [json!({"id": "worker", "name": "worker", "displayName": "Worker"})];
        let d = parse(&Request { content: "@worker /plan 实现设置页", target_agent_id: Some("worker"), ..Request::default() }, &agents);
        assert!(d.plan_only);
        assert_eq!(d.target_agent_id, None);
        assert_eq!(d.clean_content, "实现设置页");
    }

    // TS: planning-approval.test.ts — characterization: directed messages, skill and attachment never become implicit approval
    #[test]
    fn directed_messages_plan_and_chinese_skill_never_become_implicit_approval() {
        let agents = [json!({"id": "codex", "name": "codex", "displayName": "Codex"})];

        let directed = parse(&Request { content: "@codex 确认方案", ..Request::default() }, &agents);
        assert!(!directed.confirm_plan);

        let plan = parse(&Request { content: "/plan @codex 修复接口", ..Request::default() }, &agents);
        assert!(plan.plan_only);
        assert_eq!(plan.target_agent_id, None);

        let skill = parse(&Request { content: "/skill:审查 检查接口", ..Request::default() }, &agents);
        assert_eq!(skill.explicit_skill_name.as_deref(), Some("审查"));
        assert!(!skill.confirm_plan);
    }
}
