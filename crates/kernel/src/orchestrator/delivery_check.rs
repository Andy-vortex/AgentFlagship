//! The delivery check of `verifyTaskDelivery` (delivery-verifier.ts) for an answer with no file
//! changes and no target files: what the request asks to receive (text, links, images, HTML/SVG,
//! files) and whether the answer delivers it, with files it names looked up in the workspace.
//! The supervisor's direct answer uses it to fall back to planning when the request needs a real
//! file. Paths are checked by their real location: a file reached through a linked folder that
//! leads out of the workspace does not count (the TypeScript kernel only resolves the text path).

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::receipt::ReceiptInput;
use super::text::{js_len, js_trim, re};
use crate::worktree::Context;

const NL: &str = r"[^\n\r\x{2028}\x{2029}]";

static LINK_ASK_1: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"(?i)(?:给出|提供|附上|附带|列出|返回|给我|带上|带有|包含|找出|搜索|查一下|查找){NL}{{0,16}}(?:链接|网址|url|官网|来源|出处|参考链接|原文链接|下载地址|仓库地址|项目地址)"
    ))
});
static LINK_ASK_2: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:链接|网址|url|参考链接|官网地址|原文链接|下载地址)(?:也|一并|一起)?(?:发给我|给我|列出来|附上|返回)"));
static LINK_ASK_3: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?-u:\b)(?:with\s+links?|include\s+urls?|provide\s+links?|reference\s+links?|source\s+urls?)(?-u:\b)"));
static HTML_ASK: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(?:(?-u:\b)html(?-u:\b)|(?-u:\b)svg(?-u:\b)|网页|页面展示|静态页面|交互页面|动画展示|可视化页面|小游戏页面|canvas动画)")
});
static IMAGE_ASK_1: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:图片|配图|插图|照片|海报|封面|截图|png|jpg|jpeg|webp|gif)"));
static IMAGE_ASK_2: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?:画一张|生成一张|画一幅|生成图|绘制一张|做一张图|画个图|draw\s+an?\s+image|generate\s+an?\s+image)"));
static FILE_ASK_1: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:创建|新建|写入|保存到|保存为|保存至|落地到|修改代码|改一下代码|修复\s*bug|重构|编写脚本|写一个脚本|写个脚本|输出到文件|导出为|create\s+file|write\s+to\s+file|modify\s+the\s+code|implement\s+)",
    )
});
static FILE_ASK_2: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(r"(?i)(?:制作|生成|写一个|编写){NL}{{0,14}}(?:\.(?:html|svg|ts|tsx|js|py|css|json|sh)|文件|脚本|组件|模块)"))
});

const PATH_CHARS: &str = r"[A-Za-z0-9_\x{4e00}-\x{9fa5}.-]";
// The TypeScript pattern ends in a lookahead; the Rust regex has none, so the character after a
// match is checked in code, and longer extensions come first so `a.json` is not read as `a.js`.
static ASSET_PATH: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r#"(?i)(?:^|[\s`'("])((?:\./)?(?:{PATH_CHARS}+/)*{PATH_CHARS}+\.(?:png|jpeg|jpg|webp|gif|bmp|avif|svg|html|htm|pdf|tsx|ts|jsx|json|js|py|go|rs|java|css|sh|yaml|yml))"#
    ))
});
static CLAIMED_SAVE: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r#"(?i)(?:已保存(?:到|至)?|已生成(?:到|至)?|已写入(?:到|至)?|已创建(?:文件)?|saved\s+to|wrote\s+to|created\s+file)\s*[`"'：:]*((?:\./)?(?:{PATH_CHARS}+/)*{PATH_CHARS}+\.[a-z0-9]{{1,8}})"#
    ))
});
static URL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)https?://[^\s<>()\[\]"'`]+"#));
static URL_SHAPE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^https?://[^\s/$.?#][^\n\r\x{2028}\x{2029}][^\s]*$"));
static URL_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r#"[.,;:!?)\]}>"'`，。；！？）】》]+$"#));
static PLACEHOLDER_HOST: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^https?://(?:www\.)?(?:example\.(?:com|org|net)|your-domain\.com|domain\.com|placeholder\.com)(?:/|$)"));
static MD_IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)!\[[^\]]*\]\(([^)\s]+)(?:\s+["'][^"']*["'])?\)"#));
static HTML_IMG: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)<img\b[^>]*\bsrc\s*=\s*["']([^"']+)["'][^>]*>"#));
static REMOTE_IMAGE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:https?://|/api/|data:image/)"));
static IMAGE_EXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(png|jpe?g|webp|gif|bmp|avif)$"));
static SVG_EXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.svg$"));
static HTML_EXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.html?$"));
static CODE_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"```[\s\S]*?```"));
static CHROME: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\[(?:AgentOffice[^\]]*|进程退出[^\]]*|超时保护|成本路由)\]"));
static PUNCT: LazyLock<Regex> = LazyLock::new(|| re(r"[\s`*#>\-_|:：。，、！？!?,.;()\[\]{}]+"));
static SVG_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"<svg\b"));
static HTML_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"<html\b|<body\b"));

const SECTION_STARTS: [&str; 25] = [
    "[当前会话任务台账]",
    "[最近对话记忆",
    "[关联历史记录原文召回",
    "[跨会话关联历史召回",
    "[历史全量归档查档能力]",
    "[代码库结构骨架图",
    "[精准代码查档能力]",
    "[项目架构蓝图",
    "[任务精准上下文包",
    "[并行防冲突禁改边界]",
    "[压缩错误诊断",
    "[会话前情提要",
    "[工作区长期记忆",
    "[前置工程纪律:",
    "[前置技能",
    "[皇冠主控管理者人设]",
    "[分层成本调度规范]",
    "[项目长期记忆]",
    "[可派发成员清单]",
    "[本轮下游经济模型预览]",
    "[交付落地验收要求]",
    "[主控管理者派单指示]",
    "[全局方案确认单]",
    "[工作区文件与附件]",
    "请严格返回 JSON 对象",
];
const RESUME_STARTS: [&str; 5] = ["任务标题:", "用户需求:", "执行规范:", "目标:", "[用户目标]"];

/// `extractUserIntentText` for a request with only the user's goal.
fn intent_text(goal: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in goal.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        let t = js_trim(line);
        if SECTION_STARTS.iter().any(|s| t.starts_with(s)) {
            skipping = true;
            continue;
        }
        if skipping && RESUME_STARTS.iter().any(|s| t.starts_with(s)) {
            skipping = false;
            if t.starts_with("[用户目标]") {
                continue;
            }
        }
        if skipping
            || t.starts_with("重要：不要把本次回答")
            || t.starts_with("你正在为工作区 ")
            || t.starts_with("[推理模式:")
            || t == "---"
        {
            continue;
        }
        kept.push(line);
    }
    kept.join("\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Link,
    Image,
    HtmlSvg,
    File,
}

/// `inferExpectedDeliverables` for a request with only the user's goal, in the fixed order.
pub fn expected_kinds(goal: &str) -> Vec<Kind> {
    task_kinds("", goal, "", &[])
}

/// `inferExpectedDeliverables`: what a task must deliver, from its title, the user's goal, its
/// execution spec and its target files, in the fixed order.
pub fn task_kinds(title: &str, goal: &str, spec: &str, targets: &[String]) -> Vec<Kind> {
    let text = [js_trim(title).to_string(), intent_text(goal), intent_text(spec)]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let lower = text.to_lowercase();
    let mut found = vec![Kind::Text];
    if !targets.is_empty() {
        found.push(Kind::File);
        if targets.iter().any(|f| IMAGE_EXT.is_match(f)) {
            found.push(Kind::Image);
        }
        if targets.iter().any(|f| SVG_EXT.is_match(f) || HTML_EXT.is_match(f)) {
            found.push(Kind::HtmlSvg);
        }
    }
    if LINK_ASK_1.is_match(&text) || LINK_ASK_2.is_match(&text) || LINK_ASK_3.is_match(&lower) {
        found.push(Kind::Link);
    }
    if HTML_ASK.is_match(&text) {
        found.push(Kind::HtmlSvg);
    }
    if IMAGE_ASK_1.is_match(&text) || IMAGE_ASK_2.is_match(&lower) {
        found.push(Kind::Image);
    }
    if FILE_ASK_1.is_match(&text) || FILE_ASK_2.is_match(&text) {
        found.push(Kind::File);
    }
    [Kind::Text, Kind::Link, Kind::Image, Kind::HtmlSvg, Kind::File].into_iter().filter(|k| found.contains(k)).collect()
}

/// `buildDeliveryRequirementHint`: the delivery items a worker is told will be checked.
pub fn requirement_hint(kinds: &[Kind]) -> String {
    if kinds.iter().all(|k| *k == Kind::Text) {
        return String::new();
    }
    let mut items = Vec::new();
    if kinds.contains(&Kind::Link) {
        items.push("正文中必须包含真实可点击的完整 https:// 或 http:// 链接（禁止占位域名）");
    }
    if kinds.contains(&Kind::Image) {
        items.push("必须实际落地图片文件（或完整 SVG / Markdown 图片），确保文件非空且可预览");
    }
    if kinds.contains(&Kind::HtmlSvg) {
        items.push("若输出 HTML/SVG，需确保标签完整闭合（包含 </html> 或 </svg>）并尽量落地对应文件");
    }
    if kinds.contains(&Kind::File) {
        items.push("必须将目标文件/代码改动真实写入工作区磁盘，不能只停留在口头方案");
    }
    format!("[交付落地验收要求]\n完成后系统将自动核验以下交付项：\n- {}", items.join("\n- "))
}

fn sensitive(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/").to_lowercase();
    let base = normalized.rsplit('/').next().unwrap_or_default();
    base == ".env"
        || base.starts_with(".env.")
        || base.ends_with(".pem")
        || base.ends_with(".key")
        || base.ends_with(".p12")
        || base.contains("credentials")
        || base.contains("id_rsa")
        || base.contains("id_ed25519")
        || (base.contains("secret") && !base.ends_with(".md") && !base.ends_with(".ts"))
}

/// `resolveSafeExistingAsset` within the workspace: a non-empty regular file, not a link, whose
/// real location is inside the workspace's real location.
fn existing_asset(rel: &str, root: &Path) -> Option<String> {
    let trimmed = js_trim(rel);
    let clean = trimmed.strip_prefix("./").unwrap_or(trimmed).replace('\\', "/");
    if clean.is_empty()
        || clean.starts_with('/')
        || Path::new(&clean).is_absolute()
        || clean.split('/').any(|p| p == "..")
        || sensitive(&clean)
    {
        return None;
    }
    let parts: Vec<&str> = clean.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() {
        return None;
    }
    let real_root = std::fs::canonicalize(root).ok()?;
    let target = parts.iter().fold(root.to_path_buf(), |p, part| p.join(part));
    let meta = std::fs::symlink_metadata(&target).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 {
        return None;
    }
    std::fs::canonicalize(&target).ok().filter(|real| real.starts_with(&real_root))?;
    Some(parts.join("/"))
}

fn clean_url(raw: &str) -> Option<String> {
    let url = URL_TAIL.replace(js_trim(raw), "").into_owned();
    if !URL_SHAPE.is_match(&url) || url.contains("...") || PLACEHOLDER_HOST.is_match(&url) {
        return None;
    }
    let rest = url.split_once("://").map(|(_, r)| r)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default().to_lowercase();
    if host.is_empty() || (!host.contains('.') && host != "localhost") {
        return None;
    }
    Some(url)
}

fn substantive(output: &str) -> bool {
    let blocks = CODE_BLOCK.replace_all(output, |c: &regex::Captures| if js_len(&c[0]) > 20 { " codeblock " } else { "" });
    let chrome = CHROME.replace_all(&blocks, "");
    let stripped = PUNCT.replace_all(&chrome, "");
    if js_len(js_trim(&stripped)) >= 6 {
        return true;
    }
    let raw = js_trim(output);
    js_len(raw) >= 24 && (raw.contains("http") || raw.contains("<svg") || raw.contains("```"))
}

/// What the check found: whether every required item is there, which kinds the request asked
/// for, and the one-line summary.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub passed: bool,
    pub expected: Vec<Kind>,
    pub summary: String,
}

impl Outcome {
    /// The request needs something the answer text alone cannot be: a file, an image or a page.
    pub fn needs_artifact(&self) -> bool {
        self.expected.iter().any(|k| matches!(k, Kind::File | Kind::Image | Kind::HtmlSvg))
    }
}

/// `verifyTaskDelivery({ userGoal, outputExcerpt, files: [], workspacePath })`.
pub fn check_answer(goal: &str, answer: &str, workspace: &str) -> Outcome {
    let expected = expected_kinds(goal);
    let output = js_trim(answer);
    let root = Path::new(workspace);
    let has_root = !workspace.is_empty();
    let find = |rel: &str| if has_root { existing_asset(rel, root) } else { None };

    let mut links: Vec<String> = Vec::new();
    for m in URL.find_iter(output) {
        if let Some(url) = clean_url(m.as_str())
            && !links.contains(&url)
        {
            links.push(url);
            if links.len() >= 12 {
                break;
            }
        }
    }
    let mut assets: Vec<String> = Vec::new();
    let add = |path: String, assets: &mut Vec<String>| {
        if !assets.contains(&path) && assets.len() < 12 {
            assets.push(path);
        }
    };
    let mut candidates: Vec<String> = Vec::new();
    for c in ASSET_PATH.captures_iter(output) {
        let whole = c.get(1).expect("group");
        let next = output[whole.end()..].chars().next();
        let ends = next.is_none_or(|ch| ch.is_whitespace() || "`'\"),:;。，！？】".contains(ch));
        let path = js_trim(whole.as_str());
        if ends && !path.contains("://") && !candidates.iter().any(|p| p == path) {
            candidates.push(path.to_string());
        }
    }
    let mut missing_claimed: Vec<String> = Vec::new();
    for c in CLAIMED_SAVE.captures_iter(output) {
        let claimed = js_trim(&c[1]).to_string();
        if claimed.is_empty() || claimed.contains("://") {
            continue;
        }
        if !candidates.contains(&claimed) {
            candidates.push(claimed.clone());
        }
        if find(&claimed).is_none() {
            missing_claimed.push(claimed);
        }
    }
    for path in &candidates {
        if let Some(found) = find(path) {
            add(found, &mut assets);
        }
    }
    let mut inline_images = 0usize;
    let mut broken: Vec<String> = Vec::new();
    for (pattern, record_broken) in [(&*MD_IMAGE, true), (&*HTML_IMG, false)] {
        for c in pattern.captures_iter(output) {
            let src = js_trim(&c[1]);
            if src.is_empty() {
                continue;
            }
            if REMOTE_IMAGE.is_match(src) {
                inline_images += 1;
            } else if let Some(found) = find(src) {
                add(found, &mut assets);
                inline_images += 1;
            } else if record_broken {
                broken.push(src.to_string());
            }
        }
    }
    let kind_of = |p: &str| {
        if IMAGE_EXT.is_match(p) {
            Kind::Image
        } else if SVG_EXT.is_match(p) || HTML_EXT.is_match(p) {
            Kind::HtmlSvg
        } else {
            Kind::File
        }
    };
    let landed_images = assets.iter().filter(|a| kind_of(a) == Kind::Image || SVG_EXT.is_match(a)).count();
    let landed_pages = assets.iter().filter(|a| kind_of(a) == Kind::HtmlSvg).count();
    let lower = output.to_lowercase();
    let (svg_open, svg_close) = (SVG_OPEN.is_match(&lower), lower.contains("</svg>"));
    let html_open = lower.contains("<!doctype") || HTML_OPEN.is_match(&lower);
    let html_close = lower.contains("</html>") || lower.contains("</body>");
    let (complete, partial, inline_kind) = if html_open && html_close {
        (true, false, Some("HTML"))
    } else if svg_open && svg_close {
        (true, false, Some("SVG"))
    } else if html_open || svg_open {
        (false, true, Some(if html_open { "HTML" } else { "SVG" }))
    } else {
        (false, false, None)
    };

    // (label, required, ok, count, detail)
    let mut checks: Vec<(&str, bool, bool, Option<usize>, String)> = Vec::new();
    let text_ok = substantive(output);
    let detail = if text_ok {
        format!("有效输出 {} 字符", js_len(output))
    } else if output.is_empty() {
        "未检测到任何有效输出文本".into()
    } else {
        "输出内容过短或仅为空白占位，未形成实质回答".into()
    };
    checks.push(("文本回答", true, text_ok, None, detail));
    let wants = |k: Kind| expected.contains(&k);
    if wants(Kind::Link) || !links.is_empty() {
        let ok = !links.is_empty();
        let detail = if ok {
            format!("已包含 {} 个有效 http(s) 链接", links.len())
        } else {
            "任务要求提供链接/网址，但回复中未检测到任何有效的 http(s):// URL".into()
        };
        checks.push(("链接", wants(Kind::Link), ok, Some(links.len()), detail));
    }
    let total_images = landed_images + inline_images + usize::from(inline_kind == Some("SVG") && complete);
    if wants(Kind::Image) || total_images > 0 || !broken.is_empty() {
        let ok = total_images > 0;
        let detail = if ok {
            format!("已核验 {total_images} 处可预览图片/SVG 产物")
        } else if !broken.is_empty() {
            format!("回复引用了本地图片（{}），但工作区磁盘中未找到对应非空文件", broken.join(", "))
        } else {
            "任务要求生成或附带图片，但既无落盘图片文件也无有效 Markdown/SVG 图片输出".into()
        };
        checks.push(("图片", wants(Kind::Image), ok, Some(total_images), detail));
    }
    let page_ok = landed_pages > 0 || complete;
    if wants(Kind::HtmlSvg) || page_ok || partial {
        let detail = if landed_pages > 0 {
            format!("已在工作区落地 {landed_pages} 个 HTML/SVG 文件")
        } else if complete {
            format!("已在回复正文中输出完整闭合的 {} 代码", inline_kind.unwrap_or_default())
        } else if partial {
            format!("输出的 {} 代码缺少闭合标签（疑似在输出中途截断）", inline_kind.unwrap_or_default())
        } else {
            "未检测到完整 HTML/SVG 成品".into()
        };
        let count = if landed_pages > 0 { landed_pages } else { usize::from(complete) };
        checks.push(("HTML / SVG", wants(Kind::HtmlSvg), page_ok, Some(count), detail));
    }
    let file_count = assets.len();
    if wants(Kind::File) || file_count > 0 || !missing_claimed.is_empty() {
        let ok = file_count > 0 && missing_claimed.is_empty();
        let detail = if ok {
            format!("已在磁盘核实 {file_count} 个落地文件")
        } else if !missing_claimed.is_empty() {
            format!("文本声称已保存文件（{}），但磁盘与 Diff 中均未找到真实文件", missing_claimed.join(", "))
        } else {
            "任务要求创建或修改工作区文件/代码，但未检测到任何磁盘文件改动".into()
        };
        checks.push(("文件落地", wants(Kind::File), ok, Some(file_count), detail));
    }
    let failed: Vec<&str> = checks.iter().filter(|c| c.1 && !c.2).map(|c| c.0).collect();
    let tokens: Vec<String> = checks
        .iter()
        .filter(|c| c.1 || c.2)
        .map(|c| {
            let count = c.3.filter(|n| *n > 0).map(|n| format!("({n})")).unwrap_or_default();
            format!("{}{count} {}", c.0, if c.2 { "✓" } else { "✕" })
        })
        .collect();
    let passed = failed.is_empty();
    let summary = if passed {
        if tokens.is_empty() { "文本回答 ✓".into() } else { tokens.join(" · ") }
    } else {
        let tail = if tokens.is_empty() { String::new() } else { format!("（{}）", tokens.join(" · ")) };
        format!("缺少或未通过交付项：{}{tail}", failed.join("、"))
    };
    Outcome { passed, expected, summary }
}

/// The delivery check of a worker's receipt (`verifyTaskDelivery` on the worker path), as the
/// `deliveryCheck` object: `passed` and `summary` decide the receipt. For now it holds only the
/// earlier checks of the Rust kernel (a writing task must leave its target files in the work tree
/// and change something); the summary is empty when they pass.
#[allow(unused_variables)]
pub async fn check_task(input: &ReceiptInput<'_>, files: &[Value], excerpt: &str) -> Value {
    let checked = match input.ctx {
        Some(ctx) => earlier_check(input.task, ctx, files),
        None => Err("缺少执行工作树".into()),
    };
    match checked {
        Ok(()) => json!({"passed": true, "summary": ""}),
        Err(problem) => json!({"passed": false, "summary": problem}),
    }
}

/// The earlier delivery check of the Rust kernel, unchanged: a writing task must leave its target
/// files in the work tree (the TypeScript `verifyTaskDelivery` also checks links, pictures and
/// markup).
fn earlier_check(task: &Value, ctx: &Context, files: &[Value]) -> Result<(), String> {
    let read_only = task["role"] == "verify" || task["writeScope"].as_array().is_some_and(Vec::is_empty);
    if read_only {
        return Ok(());
    }
    let missing: Vec<&str> = task["targetFiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|f| std::fs::metadata(ctx.execution_path.join(f)).map(|m| m.len() == 0).unwrap_or(true))
        .collect();
    if !missing.is_empty() {
        return Err(format!("目标文件未落地：{}", missing.join("、")));
    }
    if files.is_empty() && task["writeScope"].as_array().is_some_and(|w| !w.is_empty()) {
        return Err("未检测到文件变更".into());
    }
    Ok(())
}

/// A failed read-back fails the check (ops-receipts.ts): `强制回读：` and the error become the
/// summary, and the item `工作树回读` is added.
pub fn add_readback_failure(check: &mut Value, error: &str) {
    check["passed"] = json!(false);
    check["summary"] = json!(format!("强制回读：{error}"));
    if !check["missingLabels"].is_array() {
        check["missingLabels"] = json!([]);
    }
    if let Some(labels) = check["missingLabels"].as_array_mut() {
        labels.push(json!("工作树回读"));
    }
    if !check["checks"].is_array() {
        check["checks"] = json!([]);
    }
    if let Some(checks) = check["checks"].as_array_mut() {
        checks.push(json!({"kind": "file", "label": "工作树回读", "required": true, "ok": false, "detail": error}));
    }
}

/// The `deliveryCheck` field of the receipt, once the check object carries every key the contract
/// requires. For now the receipt has no such field.
#[allow(unused_variables)]
pub fn receipt_field(check: &Value) -> Option<Value> {
    None
}

#[cfg(test)]
#[path = "delivery_check_tests.rs"]
mod tests;
