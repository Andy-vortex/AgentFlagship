//! The delivery check of `verifyTaskDelivery` (delivery-verifier.ts): what a request asks to
//! receive (text, links, images, HTML/SVG, files) and whether the answer and the changed files
//! deliver it, with files the answer names looked up on disk. A worker's receipt carries the
//! result as `deliveryCheck` (`check_task`); the supervisor's direct answer uses it to fall back to
//! planning when the request needs a real file (`check_answer`). Paths are checked by their real
//! location: a file reached through a linked folder that leads out of the root, or through a
//! Windows alias of a credential file, does not count (the TypeScript kernel only checks the words
//! of the path).

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::receipt::ReceiptInput;
use super::text::{js_len, js_trim, re};
use crate::workspace_files::{check_real, has_alias_syntax, is_sensitive};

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
static CHROME: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\[(?:AgentOffice[^\]]*|进程退出[^\]]*|超时保护|成本路由)\]|\[降级启动\][^\n]*"));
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

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Link => "link",
            Kind::Image => "image",
            Kind::HtmlSvg => "html_svg",
            Kind::File => "file",
        }
    }

    fn named(name: &str) -> Option<Kind> {
        [Kind::Text, Kind::Link, Kind::Image, Kind::HtmlSvg, Kind::File].into_iter().find(|k| k.as_str() == name)
    }
}

/// `resolveSafeExistingAsset`: the first search root holding `rel` as a non-empty regular file,
/// not a link, whose real location is inside the root's real location; its path below the root
/// and its size. Refused: a path that leaves the root by its words, a credential file, and a name
/// that only reaches a file through Windows' aliases: a `:` (an alternate data stream such as
/// `.env::$DATA`), a segment ending in a dot or a space, or an 8.3 short name (`ENV~1`) of a
/// credential file. (The TypeScript kernel checks only the words of the path.)
fn existing_asset(rel: &str, roots: &[PathBuf]) -> Option<(String, u64)> {
    let trimmed = js_trim(rel);
    let clean = trimmed.strip_prefix("./").unwrap_or(trimmed).replace('\\', "/");
    if clean.is_empty()
        || clean.starts_with('/')
        || Path::new(&clean).is_absolute()
        || clean.split('/').any(|p| p == "..")
        || is_sensitive(&clean)
        || has_alias_syntax(&clean)
    {
        return None;
    }
    let parts: Vec<&str> = clean.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() {
        return None;
    }
    roots.iter().find_map(|root| {
        let real_root = std::fs::canonicalize(root).ok()?;
        let target = parts.iter().fold(root.to_path_buf(), |p, part| p.join(part));
        let meta = std::fs::symlink_metadata(&target).ok()?;
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 {
            return None;
        }
        let real = std::fs::canonicalize(&target).ok()?;
        check_real(&real_root, &real).ok()?;
        Some((parts.join("/"), meta.len()))
    })
}

/// `cleanExtractedUrl`: the URL as the URL parser writes it, or `None` for a placeholder, an
/// elided or a hostless one.
fn clean_url(raw: &str) -> Option<String> {
    let url = URL_TAIL.replace(js_trim(raw), "").into_owned();
    if !URL_SHAPE.is_match(&url) || url.contains("...") || PLACEHOLDER_HOST.is_match(&url) {
        return None;
    }
    let parsed = url::Url::parse(&url).ok()?;
    let host = parsed.host_str().unwrap_or_default();
    if host.is_empty() || (!host.contains('.') && host != "localhost") {
        return None;
    }
    Some(parsed.to_string())
}

pub(super) fn substantive(output: &str) -> bool {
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

/// What `verifyTaskDelivery` is given; an empty string stands for a missing one.
pub struct Request<'a> {
    pub title: &'a str,
    pub spec: &'a str,
    pub goal: &'a str,
    pub targets: &'a [String],
    pub output: &'a str,
    /// The attempt's changed files (`FileDiffEntry`: path, additions, status, diff).
    pub files: &'a [Value],
    /// Where files the answer names are looked for (`executionPath`, `workspacePath`).
    pub roots: Vec<PathBuf>,
}

fn normalized(path: &str) -> String {
    let p = path.replace('\\', "/");
    p.strip_prefix("./").map(str::to_string).unwrap_or(p)
}

fn asset_kind(path: &str) -> Kind {
    if IMAGE_EXT.is_match(path) {
        Kind::Image
    } else if SVG_EXT.is_match(path) || HTML_EXT.is_match(path) {
        Kind::HtmlSvg
    } else {
        Kind::File
    }
}

/// One `DeliveryCheckItem`: kind, label, required, ok, count, detail.
type Item = (Kind, &'static str, bool, bool, Option<usize>, String);

/// `verifyTaskDelivery`: the `DeliveryVerificationResult` of an answer and its changed files.
pub fn verify(r: &Request) -> Value {
    let expected = task_kinds(r.title, r.goal, r.spec, r.targets);
    let output = js_trim(r.output);
    let find = |rel: &str| existing_asset(rel, &r.roots);
    let written: Vec<&Value> = r.files.iter().filter(|f| f["status"] != "deleted").collect();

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
    // (path, size): at most 12, the size filled in when a later sighting has it.
    let mut assets: Vec<(String, Option<u64>)> = Vec::new();
    let add = |path: String, size: Option<u64>, assets: &mut Vec<(String, Option<u64>)>| {
        if let Some(found) = assets.iter_mut().find(|a| a.0 == path) {
            if size.is_some_and(|s| s > 0) && found.1.is_none_or(|s| s == 0) {
                found.1 = size;
            }
        } else if assets.len() < 12 {
            assets.push((path, size));
        }
    };
    for file in &written {
        let path = file["path"].as_str().unwrap_or_default();
        let clean = normalized(js_trim(path));
        if clean.is_empty() || is_sensitive(&clean) {
            continue;
        }
        if let Some((found, size)) = find(&clean) {
            add(found, Some(size), &mut assets);
        } else if file["additions"].as_f64().is_some_and(|n| n > 0.0) || !js_trim(file["diff"].as_str().unwrap_or_default()).is_empty() {
            add(clean, None, &mut assets);
        }
    }
    for target in r.targets {
        if let Some((found, size)) = find(target) {
            add(found, Some(size), &mut assets);
        }
    }
    let mut candidates: Vec<String> = Vec::new();
    for c in ASSET_PATH.captures_iter(output) {
        let whole = c.get(1).expect("group");
        let next = output[whole.end()..].chars().next();
        let ends = next.is_none_or(|ch| ch.is_whitespace() || "`'\"),:;。，！？】".contains(ch));
        let path = js_trim(whole.as_str());
        if ends && !path.is_empty() && !path.contains("://") && !candidates.iter().any(|p| p == path) {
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
        let in_diff = written.iter().any(|f| normalized(f["path"].as_str().unwrap_or_default()) == normalized(&claimed));
        if find(&claimed).is_none() && !in_diff {
            missing_claimed.push(claimed);
        }
    }
    for path in &candidates {
        if let Some((found, size)) = find(path) {
            add(found, Some(size), &mut assets);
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
            } else if let Some((found, size)) = find(src) {
                add(found, Some(size), &mut assets);
                inline_images += 1;
            } else if record_broken {
                broken.push(src.to_string());
            }
        }
    }
    let landed_images = assets.iter().filter(|a| asset_kind(&a.0) == Kind::Image || SVG_EXT.is_match(&a.0)).count();
    let landed_pages = assets.iter().filter(|a| asset_kind(&a.0) == Kind::HtmlSvg).count();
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

    let mut checks: Vec<Item> = Vec::new();
    let text_ok = if written.is_empty() { substantive(output) } else { true };
    let detail = if text_ok {
        format!("有效输出 {} 字符", js_len(output))
    } else if output.is_empty() {
        "未检测到任何有效输出文本".into()
    } else {
        "输出内容过短或仅为空白占位，未形成实质回答".into()
    };
    checks.push((Kind::Text, "文本回答", true, text_ok, None, detail));
    let wants = |k: Kind| expected.contains(&k);
    if wants(Kind::Link) || !links.is_empty() {
        let ok = !links.is_empty();
        let detail = if ok {
            format!("已包含 {} 个有效 http(s) 链接", links.len())
        } else {
            "任务要求提供链接/网址，但回复中未检测到任何有效的 http(s):// URL".into()
        };
        checks.push((Kind::Link, "链接", wants(Kind::Link), ok, Some(links.len()), detail));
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
        checks.push((Kind::Image, "图片", wants(Kind::Image), ok, Some(total_images), detail));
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
        checks.push((Kind::HtmlSvg, "HTML / SVG", wants(Kind::HtmlSvg), page_ok, Some(count), detail));
    }
    let file_count = written.len().max(assets.len());
    if wants(Kind::File) || file_count > 0 || !missing_claimed.is_empty() {
        let ok = file_count > 0 && missing_claimed.is_empty();
        let detail = if ok {
            format!("已在磁盘核实 {file_count} 个落地文件")
        } else if !missing_claimed.is_empty() {
            format!("文本声称已保存文件（{}），但磁盘与 Diff 中均未找到真实文件", missing_claimed.join(", "))
        } else {
            "任务要求创建或修改工作区文件/代码，但未检测到任何磁盘文件改动".into()
        };
        checks.push((Kind::File, "文件落地", wants(Kind::File), ok, Some(file_count), detail));
    }
    let failed: Vec<&Item> = checks.iter().filter(|c| c.2 && !c.3).collect();
    let tokens: Vec<String> = checks
        .iter()
        .filter(|c| c.2 || c.3)
        .map(|c| {
            let count = c.4.filter(|n| *n > 0).map(|n| format!("({n})")).unwrap_or_default();
            format!("{}{count} {}", c.1, if c.3 { "✓" } else { "✕" })
        })
        .collect();
    let passed = failed.is_empty();
    let missing: Vec<&str> = failed.iter().map(|c| c.1).collect();
    let summary = if passed {
        if tokens.is_empty() { "文本回答 ✓".into() } else { tokens.join(" · ") }
    } else {
        let tail = if tokens.is_empty() { String::new() } else { format!("（{}）", tokens.join(" · ")) };
        format!("缺少或未通过交付项：{}{tail}", missing.join("、"))
    };
    let items: Vec<Value> = checks
        .iter()
        .map(|(kind, label, required, ok, count, detail)| {
            let mut item = json!({"kind": kind.as_str(), "label": label, "required": required, "ok": ok});
            if let Some(n) = count {
                item["count"] = json!(n);
            }
            item["detail"] = json!(detail);
            item
        })
        .collect();
    let landed: Vec<Value> = assets
        .iter()
        .map(|(path, size)| {
            let mut a = json!({"path": path, "kind": asset_kind(path).as_str()});
            if let Some(size) = size {
                a["sizeBytes"] = json!(size);
            }
            a
        })
        .collect();
    let mut result = json!({
        "passed": passed,
        "expectedKinds": expected.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "checks": items,
        "missingLabels": missing,
        "links": links,
        "landedAssets": landed,
        "summary": summary,
    });
    if !passed {
        let lines: Vec<String> = failed.iter().map(|c| format!("- 【{}未落地】{}", c.1, c.5)).collect();
        result["reworkReason"] =
            json!(format!("交付落地核验未通过：\n{}\n请补齐上述缺失交付项并确保真实写入或完整输出后再结束。", lines.join("\n")));
    }
    result
}

/// `verifyTaskDelivery({ userGoal, outputExcerpt, files: [], workspacePath })`.
pub fn check_answer(goal: &str, answer: &str, workspace: &str) -> Outcome {
    let roots = if workspace.is_empty() { vec![] } else { vec![PathBuf::from(workspace)] };
    let result = verify(&Request { title: "", spec: "", goal, targets: &[], output: answer, files: &[], roots });
    Outcome {
        passed: result["passed"] == true,
        expected: result["expectedKinds"].as_array().into_iter().flatten().filter_map(|k| k.as_str().and_then(Kind::named)).collect(),
        summary: result["summary"].as_str().unwrap_or_default().to_string(),
    }
}

/// The delivery check of a worker's receipt (`verifyTaskDelivery` as ops-receipts.ts calls it),
/// as the `deliveryCheck` object. A read-only task (`verify`, or an empty write scope) has no
/// target files; the user's goal counts only for a task without a write scope.
pub async fn check_task(input: &ReceiptInput<'_>, files: &[Value], excerpt: &str) -> Value {
    let (task, thread) = (input.task, input.thread);
    let assigned = task.is_object();
    let read_only = assigned && (task["role"] == "verify" || task["writeScope"].as_array().is_some_and(Vec::is_empty));
    let spec = task["executionSpec"].as_str().or_else(|| thread["executionSpec"].as_str()).unwrap_or_default();
    let goal = if read_only || !task["writeScope"].is_null() { "" } else { input.goal };
    let targets: Vec<String> = if read_only {
        vec![]
    } else {
        thread["targetFiles"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
    };
    let roots = input.ctx.map(|c| vec![c.execution_path.clone()]).unwrap_or_default();
    let request =
        Request { title: thread["title"].as_str().unwrap_or_default(), spec, goal, targets: &targets, output: excerpt, files, roots };
    verify(&request)
}

/// A failed read-back fails the check (ops-receipts.ts): `强制回读：` and the error become the
/// summary, and the item `工作树回读` is added.
pub fn add_readback_failure(check: &mut Value, error: &str) {
    // The path the file is found under is another one: by a link, or as its name was changed in the case alone,
    // which Git does not see unless it is told.
    let more = if error.ends_with("不是工作树内的普通文件") {
        "：在成员的工作副本里，这个名字现在对应的是一个链接，或者是只改了大小写的另一个名字。只改大小写的改名收不进来，请保持原来的名字"
    } else {
        ""
    };
    // `a.` is looked for as `a`, which is not there or is another file.
    let name = [" 无法回读，请确认文件在本次工作树内且可读取", " 不是工作树内的普通文件"].iter().find_map(|end| error.strip_suffix(end));
    let error = &name.and_then(crate::local::names::not_taken).unwrap_or_else(|| format!("{error}{more}"));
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

/// The `deliveryCheck` field of the receipt: the check object, once it carries every key the
/// contract requires (`DeliveryVerificationResult`).
pub fn receipt_field(check: &Value) -> Option<Value> {
    const REQUIRED: [&str; 7] = ["passed", "expectedKinds", "checks", "missingLabels", "links", "landedAssets", "summary"];
    REQUIRED.iter().all(|k| !check[k].is_null()).then(|| check.clone())
}

#[cfg(test)]
#[path = "delivery_check_tests.rs"]
mod tests;
