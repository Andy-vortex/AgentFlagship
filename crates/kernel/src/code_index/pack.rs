//! The task context pack (context-pack.ts): the target files' symbol skeleton, the exported
//! signatures they import one hop up, the files that import them one hop down, and the files a
//! parallel worker must not touch, fitted to a character budget and saved when not empty.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use super::store::{self, SymbolRec, View};
use super::{ulen, uprefix};
use crate::error::ApiResult;
use crate::server::Shared;

const DEFAULT_MAX_CHARS: f64 = 3800.0;

pub struct PackInput {
    pub session_id: String,
    pub thread_id: Option<String>,
    pub workspace: String,
    pub task_title: String,
    pub execution_spec: String,
    pub target_files: Vec<String>,
    pub sibling_files: Vec<String>,
    pub max_chars: Option<f64>,
}

/// `normalizeRelList`: trimmed, `./` dropped, de-duplicated, and a path unknown to the index
/// replaced by the one known file it is a suffix of.
fn normalize_list(paths: &[String], known: &[String]) -> Vec<String> {
    let known_set: HashSet<&str> = known.iter().map(String::as_str).collect();
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in paths {
        let norm = raw.trim().replace('\\', "/");
        let norm = norm.strip_prefix("./").unwrap_or(&norm).to_string();
        if norm.is_empty() || seen.contains(&norm) {
            continue;
        }
        if !known.is_empty() && !known_set.contains(norm.as_str()) {
            let matches: Vec<&String> = known.iter().filter(|k| **k == norm || k.ends_with(&format!("/{norm}"))).collect();
            if matches.len() == 1 {
                if seen.insert(matches[0].clone()) {
                    out.push(matches[0].clone());
                }
                continue;
            }
        }
        seen.insert(norm.clone());
        out.push(norm);
    }
    out
}

/// `extractFilePathsFromText`: source paths named in the task text that the index knows.
fn paths_in_text(text: &str, known: &[String]) -> Vec<String> {
    static PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:\./)?(?:[A-Za-z0-9_.-]+/)*[A-Za-z0-9_.-]+\.(?:ts|tsx|mts|cts|js|jsx|mjs|cjs|py|go|rs|java)").expect("path pattern")
    });
    if text.is_empty() || known.is_empty() {
        return Vec::new();
    }
    let known_set: HashSet<&str> = known.iter().map(String::as_str).collect();
    let mut out: Vec<String> = Vec::new();
    for m in PATH.find_iter(text) {
        let norm = m.as_str().strip_prefix("./").unwrap_or(m.as_str());
        if known_set.contains(norm) && !out.iter().any(|o| o == norm) {
            out.push(norm.to_string());
        } else if !norm.contains('/') {
            let by_base: Vec<&String> = known.iter().filter(|f| f.ends_with(&format!("/{norm}"))).collect();
            if by_base.len() == 1 && !out.contains(by_base[0]) {
                out.push(by_base[0].clone());
            }
        }
    }
    out
}

/// Words of the task text to look symbols up by: `[A-Za-z_][A-Za-z0-9_]{2,}|[\u4e00-\u9fa5]{2,}`.
fn task_words(text: &str) -> Vec<String> {
    static WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]{2,}|[\x{4e00}-\x{9fa5}]{2,}").expect("word pattern"));
    let mut out: Vec<String> = Vec::new();
    for m in WORD.find_iter(text) {
        if !out.iter().any(|o| o == m.as_str()) {
            out.push(m.as_str().to_string());
        }
    }
    out.truncate(4);
    out
}

fn cut(sig: &str, max: usize) -> String {
    if ulen(sig) > max { format!("{}...", uprefix(sig, max - 3)) } else { sig.to_string() }
}

fn push_unique(list: &mut Vec<String>, items: &[String]) {
    for n in items {
        if !list.contains(n) {
            list.push(n.clone());
        }
    }
}

/// `buildAndPersistContextPack`.
pub async fn build(state: &Shared, input: PackInput) -> ApiResult<Value> {
    let root = super::normalize_root(&input.workspace);
    super::ensure_fresh(state, &root).await?;
    let max_chars = match input.max_chars {
        Some(x) if x.is_finite() => x,
        _ => DEFAULT_MAX_CHARS,
    };
    let max_chars = x_clamp(max_chars);
    let ws = root.clone();
    let files = state.db.call(move |conn| store::list_files(&View::open(conn, &ws)?)).await?;
    let known: Vec<String> = files.iter().map(|f| f.rel_path.clone()).collect();

    let mut targets = normalize_list(&input.target_files, &known);
    if targets.is_empty() {
        targets = paths_in_text(&format!("{}\n{}", input.task_title, input.execution_spec), &known);
    }
    if targets.is_empty() && !input.task_title.trim().is_empty() {
        let text = format!("{} {}", input.task_title, uprefix(&input.execution_spec, 200));
        let mut hits: Vec<String> = Vec::new();
        'words: for word in task_words(&text) {
            let ws = root.clone();
            let found = state.db.call(move |conn| store::search(&View::open(conn, &ws)?, &word, None, None, 5.0)).await?;
            for s in found {
                if !hits.contains(&s.rel_path) {
                    hits.push(s.rel_path);
                }
                if hits.len() >= 3 {
                    break 'words;
                }
            }
        }
        hits.truncate(3);
        targets = hits;
    }
    let target_set: HashSet<String> = targets.iter().cloned().collect();
    let forbidden: Vec<String> = normalize_list(&input.sibling_files, &known).into_iter().filter(|f| !target_set.contains(f)).collect();
    let known_set: HashSet<&str> = known.iter().map(String::as_str).collect();
    let indexed: Vec<String> = targets.iter().filter(|f| known_set.contains(f.as_str())).cloned().collect();

    let (ws, idx, tset) = (root.clone(), indexed.clone(), target_set.clone());
    type Gathered = (Vec<SymbolRec>, Vec<(String, Vec<String>)>, Vec<SymbolRec>, Vec<(String, Vec<String>)>);
    let (target_syms, deps, dep_syms, callers): Gathered = state
        .db
        .call(move |conn| {
            let view = View::open(conn, &ws)?;
            let target_syms = store::symbols_by_files(&view, &idx)?;
            let mut deps: Vec<(String, Vec<String>)> = Vec::new();
            for e in store::edges_by(&view, "source_rel_path", &idx)? {
                let Some(resolved) = e.resolved.filter(|r| !tset.contains(r)) else { continue };
                match deps.iter_mut().find(|(k, _)| *k == resolved) {
                    Some((_, names)) => push_unique(names, &e.names),
                    None => {
                        let mut names = Vec::new();
                        push_unique(&mut names, &e.names);
                        deps.push((resolved, names));
                    }
                }
            }
            deps.truncate(6);
            let dep_files: Vec<String> = deps.iter().map(|d| d.0.clone()).collect();
            let dep_syms = store::symbols_by_files(&view, &dep_files)?.into_iter().filter(|s| s.sym.exported).collect();
            let mut callers: Vec<(String, Vec<String>)> = Vec::new();
            for e in store::edges_by(&view, "resolved_rel_path", &idx)? {
                if tset.contains(&e.source) {
                    continue;
                }
                match callers.iter_mut().find(|(k, _)| *k == e.source) {
                    Some((_, names)) => push_unique(names, &e.names),
                    None => {
                        let mut names = Vec::new();
                        push_unique(&mut names, &e.names);
                        callers.push((e.source.clone(), names));
                    }
                }
            }
            callers.truncate(8);
            Ok((target_syms, deps, dep_syms, callers))
        })
        .await?;

    let mut target_section = String::new();
    if !targets.is_empty() {
        let mut lines = vec![format!("[任务精准上下文包 (Context Pack · {} 目标文件)]", targets.len())];
        for tf in targets.iter().take(6) {
            let syms: Vec<&SymbolRec> = target_syms.iter().filter(|s| &s.rel_path == tf).collect();
            let meta = files.iter().find(|f| &f.rel_path == tf).map(|f| format!(" ({}L)", f.line_count)).unwrap_or_default();
            lines.push(format!("### {tf}{meta}"));
            if syms.is_empty() {
                lines.push("  - （新文件或非 AST 索引文件）".into());
                continue;
            }
            for s in syms.iter().take(10) {
                lines.push(format!("  - L{}-{} {}", s.sym.start_line, s.sym.end_line, cut(&s.sym.signature, 110)));
            }
            if syms.len() > 10 {
                lines.push(format!("  - ... (+{} 个符号，可用 read_symbol_body 按需查看)", syms.len() - 10));
            }
        }
        target_section = lines.join("\n");
    }

    let mut dep_section = String::new();
    if !deps.is_empty() {
        let mut lines = vec!["### 1-Hop 上游依赖接口契约（仅导出签名，勿重复全量读入）".to_string()];
        for (df, used) in deps.iter().take(5) {
            let exported: Vec<&SymbolRec> = dep_syms.iter().filter(|s| &s.rel_path == df).collect();
            let uses = |s: &SymbolRec| {
                used.contains(&s.sym.name) || used.iter().any(|u| Some(u.as_str()) == s.sym.qualified_name.split('.').next())
            };
            let prioritized: Vec<&SymbolRec> = if !used.is_empty() && !used.iter().any(|u| u == "*") {
                exported.iter().filter(|s| uses(s)).chain(exported.iter().filter(|s| !uses(s))).copied().collect()
            } else {
                exported.clone()
            };
            let picked = &prioritized[..prioritized.len().min(3)];
            lines.push(format!("- {df}:"));
            if picked.is_empty() {
                let names = if used.is_empty() { "side-effect".to_string() } else { used.join(", ") };
                lines.push(format!("  · (imported: {names})"));
                continue;
            }
            for s in picked {
                lines.push(format!("  · L{} {}", s.sym.start_line, cut(&s.sym.signature, 100)));
            }
            if exported.len() > picked.len() {
                lines.push(format!("  · ... (+{} 个导出符号)", exported.len() - picked.len()));
            }
        }
        dep_section = lines.join("\n");
    }

    let mut caller_section = String::new();
    if !callers.is_empty() {
        let mut lines = vec!["### 1-Hop 下游调用方影响面（修改导出签名时需同步兼容）".to_string()];
        for (path, names) in callers.iter().take(6) {
            let list: Vec<&str> = names.iter().map(String::as_str).filter(|n| !n.is_empty()).take(5).collect();
            let tail = if list.is_empty() { String::new() } else { format!(" ← ({})", list.join(", ")) };
            lines.push(format!("- {path}{tail}"));
        }
        caller_section = lines.join("\n");
    }

    let mut forbidden_block = String::new();
    if !forbidden.is_empty() {
        let mut lines =
            vec!["[并行防冲突禁改边界]".to_string(), "以下文件正由同批次其他并行子 Agent 负责修改，请勿改动这些文件：".to_string()];
        lines.extend(forbidden.iter().take(12).map(|f| format!("- {f}")));
        forbidden_block = lines.join("\n");
    }

    let text = assemble(&target_section, &dep_section, &caller_section, &forbidden_block, max_chars);
    let dependency_files: Vec<String> = deps.iter().map(|d| d.0.clone()).collect();
    let record = json!({
        "id": format!("pack_{}", crate::util::uuid_prefix(12)),
        "sessionId": input.session_id,
        "threadId": input.thread_id,
        "workspacePath": root,
        "taskTitle": input.task_title,
        "targetFiles": targets,
        "forbiddenFiles": forbidden,
        "dependencyFiles": dependency_files,
        "packText": text,
        "estimatedTokens": if text.is_empty() { 0 } else { crate::orchestrator::text::estimate_tokens(&text) },
        "createdAt": crate::util::now_ms(),
    });
    if !text.is_empty() {
        let saved = record.clone();
        state.db.call(move |conn| store::save_context_pack(conn, &saved)).await?;
    }
    Ok(json!({"record": record, "text": text}))
}

fn x_clamp(x: f64) -> i64 {
    x.floor().clamp(800.0, 12_000.0) as i64
}

/// Fits the four sections to the budget, keeping room for the last two (`appendBounded`).
fn assemble(target: &str, dep: &str, caller: &str, forbidden: &str, max_chars: i64) -> String {
    let len = |s: &str| ulen(s) as i64;
    let reserved = if caller.is_empty() { 0 } else { (len(caller) + 2).min(700) }
        + if forbidden.is_empty() { 0 } else { (len(forbidden) + 2).min(700) };
    let front = (max_chars - reserved).max(400);
    let mut parts: Vec<String> = Vec::new();
    let mut used: i64 = 0;
    let append = |sec: &str, limit: i64, parts: &mut Vec<String>, used: &mut i64| {
        if sec.trim().is_empty() {
            return;
        }
        let sep = if parts.is_empty() { 0 } else { 2 };
        let avail = limit - *used - sep;
        if avail <= 80 {
            return;
        }
        if len(sec) <= avail {
            parts.push(sec.to_string());
            *used += sep + len(sec);
        } else {
            parts.push(format!("{}...", uprefix(sec, (avail - 3) as usize).trim_end()));
            *used += sep + avail;
        }
    };
    if !target.is_empty() {
        let target_max = if dep.is_empty() { front } else { len(target).min((front as f64 * 0.52).floor() as i64) };
        let limit = used + target_max + if parts.is_empty() { 0 } else { 2 };
        append(target, limit, &mut parts, &mut used);
    }
    if !dep.is_empty() {
        append(dep, front, &mut parts, &mut used);
    }
    if !caller.is_empty() {
        let limit = if forbidden.is_empty() { max_chars } else { max_chars - (len(forbidden) + 2).min(700) };
        append(caller, limit, &mut parts, &mut used);
    }
    if !forbidden.is_empty() {
        append(forbidden, max_chars, &mut parts, &mut used);
    }
    let text = parts.join("\n\n");
    if len(&text) > max_chars { format!("{}...", uprefix(&text, (max_chars - 3) as usize).trim_end()) } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn lists_resolve_unique_suffixes() {
        let known = s(&["src/a.ts", "src/b/a.ts", "src/c.ts"]);
        assert_eq!(normalize_list(&s(&["./src/c.ts", "c.ts", " src/c.ts "]), &known), s(&["src/c.ts"]));
        assert_eq!(normalize_list(&s(&["a.ts", "new.ts"]), &known), s(&["a.ts", "new.ts"]));
        assert_eq!(normalize_list(&s(&["b/a.ts"]), &known), s(&["src/b/a.ts"]));
    }

    #[test]
    fn paths_are_found_in_task_text() {
        let known = s(&["packages/x/src/server.ts", "lib/util.py"]);
        assert_eq!(paths_in_text("改 ./packages/x/src/server.ts 和 util.py", &known), s(&["packages/x/src/server.ts", "lib/util.py"]));
        assert!(paths_in_text("nothing", &known).is_empty());
    }

    #[test]
    fn words_come_from_title_and_spec() {
        assert_eq!(task_words("修复 登录流程 in AuthService ok foo_bar baz qux"), s(&["修复", "登录流程", "AuthService", "foo_bar"]));
    }

    #[test]
    fn budget_keeps_every_section() {
        let target = format!("T{}", "x".repeat(5000));
        let text = assemble(&target, "D".repeat(300).as_str(), "C".repeat(200).as_str(), "F".repeat(100).as_str(), 3800);
        assert!(ulen(&text) <= 3800);
        assert!(text.contains("DDD") && text.contains("CCC") && text.contains("FFF"));
    }
}
