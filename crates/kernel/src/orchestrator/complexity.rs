//! Complexity rating of a request (`assessTaskComplexity` of shared/complexity.ts): picks the
//! thinking level, which decides between a direct answer, a local template plan and a planner run.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::text::{js_len, js_trim, re};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Low,
    Medium,
    High,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Low => "low",
            Level::Medium => "medium",
            Level::High => "high",
        }
    }

    pub fn parse(text: &str) -> Option<Level> {
        match text {
            "low" => Some(Level::Low),
            "medium" => Some(Level::Medium),
            "high" => Some(Level::High),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Level::Low => "快速响应",
            Level::Medium => "均衡思考",
            Level::High => "深度思考",
        }
    }

    #[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
    pub fn short_label(self) -> &'static str {
        match self {
            Level::Low => "快速",
            Level::Medium => "均衡",
            Level::High => "深度",
        }
    }

    #[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
    pub fn description(self) -> &'static str {
        match self {
            Level::Low => "轻量问答或单步小改，采用低推理开销快速输出",
            Level::Medium => "常规工程开发与缺陷修复，兼顾响应速度与代码严谨度",
            Level::High => "高复杂度架构设计、跨模块重构、并发排查或大附件方案推演",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Assessment {
    /// `auto` or the locked level.
    pub mode: String,
    pub level: Level,
    pub score: i64,
    pub reasons: Vec<String>,
}

impl Assessment {
    pub fn label(&self) -> &'static str {
        self.level.label()
    }

    #[allow(dead_code)] // Used by the direct answer and worker output in the next stage.
    pub fn to_json(&self) -> Value {
        json!({"mode": self.mode, "level": self.level.as_str(), "score": self.score, "label": self.label(),
               "shortLabel": self.level.short_label(), "reasons": self.reasons})
    }
}

#[derive(Default)]
pub struct Input<'a> {
    pub text: &'a str,
    pub attachment_count: usize,
    pub attachment_total_bytes: i64,
    pub target_files_count: usize,
    pub skill_name: Option<&'a str>,
    /// `auto`, `low`, `medium` or `high`.
    pub mode: Option<&'a str>,
}

const B: &str = r"(?-u:\b)";

static HIGH: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let mut list: Vec<Regex> = [
        "架构",
        "重构",
        "系统设计",
        "并发",
        "死锁",
        "竞态",
        "性能优化",
        "性能调优",
        "内存泄漏",
        "安全审计",
        "算法",
        "全栈",
        "数据库迁移",
        "状态机",
        "分布式",
        "多文件",
        "跨模块",
        "根因",
        "深度排查",
        "技术方案",
        "端到端",
        "深度思考",
        "高强度思考",
    ]
    .iter()
    .map(|p| re(p))
    .collect();
    for word in [
        "e2e",
        "spec",
        "prd",
        "rfc",
        "architecture",
        "refactor",
        "concurrency",
        "deadlock",
        r"memory\s+leak",
        r"security\s+audit",
        "algorithm",
        "migration",
        r"root\s+cause",
        "optimize",
        "distributed",
        r"state\s+machine",
    ] {
        list.push(re(&format!("(?i){B}{word}{B}")));
    }
    list
});

static MEDIUM: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let mut list: Vec<Regex> = [
        "实现",
        "开发",
        "新增",
        "修复",
        "调试",
        "组件",
        "接口",
        "样式",
        "布局",
        "测试",
        "单元测试",
        "对接",
        "列表",
        "浮窗",
        "路由",
        "状态",
        "缓存",
        "脚本",
        "报错",
        "异常",
    ]
    .iter()
    .map(|p| re(p))
    .collect();
    for word in ["api", "bug", "fix", "implement", "feature", "component", "test", "debug", "build"] {
        list.push(re(&format!("(?i){B}{word}{B}")));
    }
    list
});

static FILE_PATHS: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"(?i)(?:packages|src|apps)/[a-zA-Z0-9_.\-/]+\.[a-zA-Z0-9]+|[a-zA-Z0-9_.-]+\.(?:ts|tsx|js|jsx|py|go|rs|sql|json|md|yaml|yml){B}"
    ))
});
static SKILL_DIRECTIVE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)/skill:[a-zA-Z0-9._\-\x{4e00}-\x{9fa5}]+"));
static MENTION: LazyLock<Regex> = LazyLock::new(|| re(r"@[a-zA-Z0-9._\-\x{4e00}-\x{9fa5}]+"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"\s+"));
static LIST_MARKERS: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)(?:^|\n)\s*(?:\d+[.、)]|[-*•])\s+"));
static LIGHT_END: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:为什么|为何|怎么回事|什么意思|看不到|没出现|没显示|在哪里|在哪|是什么|有没有|能不能|可以吗|[？?])$"));
static LIGHT_START: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:为什么|为何|请问|查一下|看看|帮我看下|解释一下|说明一下)"));
static BUILD_ACTION: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:实现|开发|新增|重构|修改|编写|创建|安装|改造|修复|解决|优化|搭建|接入|部署|迁移|设计)"));
static LINE_SPLIT: LazyLock<Regex> = LazyLock::new(|| re(r"\r?\n"));
static MULTI_STEP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(并且|同时|以及|另外|第一步|第二步|要求如下)"));
static FENCED_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"```[\s\S]*```"));
static STACK: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:Error:|Exception:|Traceback|at\s+[^\s]+\s*\(.*:\d+:\d+\))"));

fn hits(text: &str, patterns: &[Regex]) -> usize {
    patterns.iter().filter(|p| p.is_match(text)).count()
}

/// `countMentionedFilePaths`.
pub fn count_file_paths(text: &str) -> usize {
    FILE_PATHS.find_iter(text).map(|m| m.as_str().to_lowercase()).collect::<HashSet<_>>().len()
}

pub fn assess(input: &Input) -> Assessment {
    let mode = input.mode.unwrap_or("auto");
    if let Some(level) = Level::parse(mode) {
        let score = match level {
            Level::Low => 15,
            Level::Medium => 45,
            Level::High => 85,
        };
        return Assessment { mode: mode.into(), level, score, reasons: vec![format!("已手动锁定为{}", level.label())] };
    }
    let low = |score, reason: &str| Assessment { mode: "auto".into(), level: Level::Low, score, reasons: vec![reason.into()] };
    let raw = js_trim(input.text);
    let skill = input.skill_name.map(js_trim).filter(|s| !s.is_empty());
    let cleaned = SKILL_DIRECTIVE.replace_all(raw, " ");
    let cleaned = MENTION.replace_all(&cleaned, " ");
    let cleaned = SPACES.replace_all(&cleaned, " ");
    let cleaned = js_trim(&cleaned).to_string();
    let len = js_len(&cleaned);
    let files = input.target_files_count.max(count_file_paths(raw));
    let subject = if cleaned.is_empty() { raw } else { cleaned.as_str() };
    let (high, medium) = (hits(subject, &HIGH), hits(subject, &MEDIUM));
    let attachments = input.attachment_count;

    if len <= 14 && attachments == 0 && files == 0 && skill.is_none() && high == 0 && medium == 0 {
        return low(10, "简短对话或轻量查询");
    }
    let has_fence_or_list = raw.contains("```") || LIST_MARKERS.is_match(raw);
    let light_question = LIGHT_END.is_match(&cleaned) || LIGHT_START.is_match(&cleaned);
    if len <= 60
        && attachments == 0
        && files == 0
        && skill.is_none()
        && high == 0
        && !has_fence_or_list
        && light_question
        && !BUILD_ACTION.is_match(&cleaned)
    {
        return low(14, "轻量问答或状态查询，优先快速响应");
    }

    let mut score = 0;
    let mut reasons: Vec<String> = Vec::new();
    if len >= 260 {
        score += 26;
        reasons.push("长篇复杂需求描述".into());
    } else if len >= 120 {
        score += 18;
        reasons.push("中等篇幅需求说明".into());
    } else if len >= 45 {
        score += 10;
    } else if len >= 18 {
        score += 4;
    }
    match high {
        0 => {}
        1 => {
            score += 28;
            reasons.push("包含高阶系统设计或复杂排障诉求".into());
        }
        2 => {
            score += 42;
            reasons.push("涉及架构设计、重构或深层问题排查".into());
        }
        n => {
            score += 52;
            reasons.push(format!("命中 {n} 类架构/深度排障关键词"));
        }
    }
    if medium >= 2 {
        score += 24;
        reasons.push("多维度工程实现或联调诉求".into());
    } else if medium == 1 {
        score += 16;
        reasons.push("常规功能开发或缺陷修复".into());
    }
    let lines = LINE_SPLIT.split(raw).filter(|l| !js_trim(l).is_empty()).count();
    if LIST_MARKERS.is_match(raw) || lines >= 3 || MULTI_STEP.is_match(raw) {
        score += 14;
        reasons.push("包含多步骤或分点约束条件".into());
    }
    if files >= 3 {
        score += 22;
        reasons.push(format!("涉及 {files} 个文件协同修改"));
    } else if files >= 1 {
        score += 12;
        reasons.push("明确指定源码或配置文件路径".into());
    }
    if FENCED_BLOCK.is_match(raw) || STACK.is_match(raw) {
        score += 18;
        reasons.push("附带代码片段或错误堆栈定位".into());
    }
    if attachments >= 2 {
        score += 26;
        reasons.push(format!("携带 {attachments} 份文档或截图上下文"));
    } else if attachments == 1 {
        score += 16;
        reasons.push("携带文档或视觉设计附件".into());
    }
    if input.attachment_total_bytes >= 50_000 {
        score += 8;
        reasons.push("包含较大体积参考文档".into());
    }
    if let Some(skill) = skill {
        score += 12;
        reasons.push(format!("挂载技能 SOP ({skill})"));
    }
    let score = score.clamp(0, 100);
    let level = if score >= 64 {
        Level::High
    } else if score >= 30 {
        Level::Medium
    } else {
        Level::Low
    };
    let mut seen = HashSet::new();
    let mut reasons: Vec<String> = reasons.into_iter().filter(|r| seen.insert(r.clone())).take(3).collect();
    if reasons.is_empty() {
        reasons.push(if level == Level::Low {
            "轻量任务，优先快速响应".into()
        } else {
            format!("{}自动匹配", level.label())
        });
    }
    Assessment { mode: "auto".into(), level, score, reasons }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(text: &str) -> Assessment {
        assess(&Input { text, ..Input::default() })
    }

    #[test]
    fn short_talk_and_light_questions_are_low() {
        assert_eq!(rate("你好").score, 10);
        assert_eq!(rate("为什么技能栏里看不到这个技能").reasons, vec!["简短对话或轻量查询"]);
        assert_eq!(rate("为什么技能栏里看不到我昨天装好的那个技能？").reasons, vec!["轻量问答或状态查询，优先快速响应"]);
    }

    #[test]
    fn engineering_requests_score_like_the_typescript_kernel() {
        let goal = rate("请在 src/feature.ts 与 docs/notes.md 中实现完整的功能模块并补充文档，拆分任务后交给成员实现，验证通过后合入。");
        // Figures from the TypeScript function: 45+ characters, two medium hits, file paths.
        assert_eq!((goal.level, goal.score), (Level::Medium, 46));
        assert_eq!(goal.reasons, vec!["多维度工程实现或联调诉求", "明确指定源码或配置文件路径"]);
        let deep = rate("重构 the architecture of the cache layer and fix the deadlock in src/a.ts, src/b.ts and src/c.ts");
        assert_eq!(deep.level, Level::High);
        assert_eq!(deep.score, 100);
        assert_eq!(deep.reasons, vec!["命中 3 类架构/深度排障关键词", "常规功能开发或缺陷修复", "涉及 3 个文件协同修改"]);
    }

    #[test]
    fn word_boundaries_are_ascii_like_javascript() {
        // `\b` in JavaScript sees Chinese characters as non-word characters.
        assert_eq!(hits("修bug中", &MEDIUM), 1);
        assert_eq!(hits("debugger", &MEDIUM), 0);
        assert_eq!(rate("修bug中 debugger").score, 16);
    }

    #[test]
    fn manual_modes_lock_the_level() {
        let locked = assess(&Input { text: "x", mode: Some("high"), ..Input::default() });
        assert_eq!((locked.level, locked.score), (Level::High, 85));
        assert_eq!(locked.reasons, vec!["已手动锁定为深度思考"]);
    }
}
