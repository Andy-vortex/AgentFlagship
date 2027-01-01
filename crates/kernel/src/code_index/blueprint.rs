//! The project blueprint (project-blueprint.ts): package manager, tech stack, standard scripts,
//! module map and pinned conventions, built without any model call and cached by a fingerprint of
//! the manifests, the index and the conventions.

use std::path::Path;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::store;
use super::{ulen, uprefix};
use crate::error::ApiResult;
use crate::server::Shared;

const MAX_BLUEPRINT_CHARS: usize = 2200;
const PRIORITY_SCRIPT_KEYS: [&str; 7] = ["typecheck", "build", "test", "lint", "dev", "start", "check"];
const TECH: [(&str, &str); 13] = [
    ("typescript", "TypeScript"),
    ("react", "React"),
    ("next", "Next.js"),
    ("vue", "Vue"),
    ("vite", "Vite"),
    ("hono", "Hono"),
    ("express", "Express"),
    ("three", "Three.js"),
    ("tailwindcss", "TailwindCSS"),
    ("zustand", "Zustand"),
    ("vitest", "Vitest"),
    ("jest", "Jest"),
    ("@modelcontextprotocol/sdk", "MCP SDK"),
];
const MANIFESTS: [&str; 7] = ["package.json", "pnpm-workspace.yaml", "tsconfig.json", "pyproject.toml", "go.mod", "Cargo.toml", "Makefile"];

/// Manifests are small; a larger file is read as missing.
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;

fn read_json(path: &Path) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()
}

/// `safeMtimeKey`: `name:mtimeMs:size`, or empty when missing.
fn mtime_key(path: &Path) -> String {
    let Ok(meta) = std::fs::metadata(path) else { return String::new() };
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{name}:{mtime}:{}", meta.len())
}

fn package_manager(root: &Path) -> &'static str {
    let has = |name: &str| root.join(name).exists();
    if has("pnpm-lock.yaml") || has("pnpm-workspace.yaml") {
        "pnpm"
    } else if has("bun.lockb") || has("bun.lock") {
        "bun"
    } else if has("yarn.lock") {
        "yarn"
    } else if has("package-lock.json") || has("package.json") {
        "npm"
    } else if has("pyproject.toml") {
        "uv/pip"
    } else if has("go.mod") {
        "go"
    } else if has("Cargo.toml") {
        "cargo"
    } else {
        "unknown"
    }
}

struct SubPackage {
    rel_dir: String,
    pkg: Value,
    mtime_key: String,
}

fn sub_packages(root: &Path) -> Vec<SubPackage> {
    let mut out = Vec::new();
    for parent in ["packages", "apps"] {
        let Ok(read) = std::fs::read_dir(root.join(parent)) else { continue };
        let mut entries: Vec<(String, bool)> = read
            .filter_map(Result::ok)
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().is_ok_and(|t| t.is_dir())))
            .collect();
        entries.sort_by(|a, b| crate::util::locale_order(&a.0, &b.0));
        for (name, is_dir) in entries {
            if !is_dir {
                continue;
            }
            let path = root.join(parent).join(&name).join("package.json");
            let Some(pkg) = read_json(&path).filter(|p| !p.is_null()) else { continue };
            out.push(SubPackage { rel_dir: format!("{parent}/{name}"), pkg, mtime_key: mtime_key(&path) });
        }
    }
    out
}

fn js_truthy_str(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

fn is_entry(rel: &str) -> bool {
    let lower = rel.to_lowercase();
    ["index", "main", "server", "database", "orchestrator"]
        .iter()
        .any(|stem| ["ts", "tsx", "js", "jsx"].iter().any(|ext| lower.ends_with(&format!("{stem}.{ext}"))))
}

/// `getOrBuildBlueprint` with the orchestrator's answer around it.
pub async fn get_or_build(state: &Shared, root: &str, force: bool) -> ApiResult<Value> {
    let _reading = crate::local::work::reading_mirror_in(state, Path::new(root), crate::local::work::ReaderKind::CodeIndex)
        .await
        .map_err(|e| crate::error::ApiError::conflict(e, Some("LOCAL_PROJECT_IN_USE")))?;
    super::ensure_fresh(state, root).await?;
    let ws = root.to_string();
    let bp = state.db.call(move |conn| build(conn, &ws, force)).await?;
    Ok(json!({"workspacePath": bp["workspacePath"], "techStack": bp["techStack"], "packageManager": bp["packageManager"],
        "scripts": bp["scripts"], "moduleMap": bp["moduleMap"], "conventions": bp["conventions"],
        "blueprintMarkdown": bp["blueprintMarkdown"], "updatedAt": bp["updatedAt"]}))
}

fn build(conn: &mut rusqlite::Connection, ws: &str, force: bool) -> ApiResult<Value> {
    let root = Path::new(ws);
    let view = store::View::open(conn, ws)?;
    let stats = store::stats(&view)?;
    let conventions: Vec<Value> = crate::repo::list_memories(view.conn(), Some(ws))?
        .into_iter()
        .filter(|m| m["pinned"].as_bool() == Some(true) || m["category"] == "architecture" || m["category"] == "pitfall")
        .take(6)
        .collect();
    let subs = sub_packages(root);
    let fp_source = json!({
        "manifests": MANIFESTS.iter().map(|m| mtime_key(&root.join(m))).collect::<Vec<_>>(),
        "subPkgs": subs.iter().map(|s| format!("{}:{}", s.rel_dir, s.mtime_key)).collect::<Vec<_>>(),
        "files": stats["fileCount"],
        "lastIndexed": stats["lastIndexedAt"],
        "conventions": conventions.iter().map(|m| format!("{}:{}", m["id"].as_str().unwrap_or_default(), m["updatedAt"])).collect::<Vec<_>>(),
    });
    let fingerprint = crate::util::hex(&Sha256::digest(fp_source.to_string().as_bytes()))[..24].to_string();
    if !force
        && let Some(cached) = store::get_blueprint(view.conn(), ws)?
        && cached["sourceFingerprint"] == fingerprint.as_str()
        && cached["blueprintMarkdown"].as_str().is_some_and(|m| !m.is_empty())
    {
        return Ok(cached);
    }
    let manager = package_manager(root);
    let root_pkg = read_json(&root.join("package.json"));
    let mut deps: Vec<String> = Vec::new();
    let mut collect = |pkg: &Value| {
        for field in ["dependencies", "devDependencies"] {
            if let Some(map) = pkg[field].as_object() {
                deps.extend(map.keys().cloned());
            }
        }
    };
    if let Some(pkg) = &root_pkg {
        collect(pkg);
    }
    for s in &subs {
        collect(&s.pkg);
    }
    let mut tech: Vec<&str> = TECH.iter().filter(|(pkg, _)| deps.iter().any(|d| d == pkg)).map(|(_, label)| *label).collect();
    for (file, label) in [("pyproject.toml", "Python"), ("go.mod", "Go"), ("Cargo.toml", "Rust")] {
        if root.join(file).exists() {
            tech.push(label);
        }
    }
    if tech.is_empty() && root.join("tsconfig.json").exists() {
        tech.push("TypeScript");
    }

    let mut scripts: Map<String, Value> = Map::new();
    if let Some(root_scripts) = root_pkg.as_ref().and_then(|p| p["scripts"].as_object()) {
        for key in PRIORITY_SCRIPT_KEYS {
            if let Some(v) = root_scripts.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) {
                scripts.insert(key.into(), json!(v));
            }
        }
        for (key, val) in root_scripts {
            if scripts.len() >= 8 {
                break;
            }
            if let Some(v) = val.as_str().map(str::trim).filter(|v| !v.is_empty())
                && !scripts.get(key).and_then(Value::as_str).is_some_and(|s| !s.is_empty())
            {
                scripts.insert(key.clone(), json!(v));
            }
        }
    }
    for s in &subs {
        for key in ["build", "typecheck", "test", "lint"] {
            let Some(sub) = js_truthy_str(&s.pkg["scripts"][key]) else { continue };
            if scripts.get(key).and_then(Value::as_str).is_some_and(|v| !v.is_empty()) {
                continue;
            }
            let label = js_truthy_str(&s.pkg["name"]).map_or(s.rel_dir.clone(), str::to_string);
            scripts.insert(format!("{label}:{key}"), json!(sub));
        }
    }

    let files = store::list_files(&view)?;
    let degrees = store::in_degrees(&view)?;
    let mut modules: Vec<(String, Vec<(String, i64)>)> = Vec::new();
    for f in &files {
        let parts: Vec<&str> = f.rel_path.split('/').collect();
        let key = if parts.len() >= 2 && (parts[0] == "packages" || parts[0] == "apps") {
            format!("{}/{}", parts[0], parts[1])
        } else if parts.len() >= 2 {
            parts[0].to_string()
        } else {
            "(root)".to_string()
        };
        let score = degrees.get(&f.rel_path).copied().unwrap_or(0) * 5 + f.exports_count * 2 + if is_entry(&f.rel_path) { 10 } else { 0 };
        match modules.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push((f.rel_path.clone(), score)),
            None => modules.push((key, vec![(f.rel_path.clone(), score)])),
        }
    }
    let mut module_map: Vec<(String, usize, Vec<String>)> = modules
        .into_iter()
        .map(|(name, mut items)| {
            items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| crate::util::locale_order(&a.0, &b.0)));
            let count = items.len();
            (name, count, items.into_iter().take(2).map(|i| i.0).collect())
        })
        .collect();
    module_map.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| crate::util::locale_order(&a.0, &b.0)));
    module_map.truncate(10);
    let conventions: Vec<String> =
        conventions.iter().map(|m| m["ruleSummary"].as_str().unwrap_or_default().trim().to_string()).filter(|c| !c.is_empty()).collect();

    let base = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut lines = vec![format!("- **工作区**: {base} ({} 代码文件 / {} 符号)", stats["fileCount"], stats["symbolCount"])];
    let tech_text = if tech.is_empty() { String::new() } else { format!(" | {}", tech.join(" · ")) };
    lines.push(format!("- **包管理 & 技术栈**: {manager}{tech_text}"));
    if !scripts.is_empty() {
        let prefix = match manager {
            "pnpm" => "pnpm",
            "yarn" => "yarn",
            _ => "npm run",
        };
        let cmds: Vec<String> = scripts
            .iter()
            .take(6)
            .map(|(k, v)| {
                let name = if k.contains(':') { k.clone() } else { format!("{prefix} {k}") };
                format!("`{name}` ({})", uprefix(v.as_str().unwrap_or_default(), 48))
            })
            .collect();
        lines.push(format!("- **标准脚本**: {}", cmds.join("；")));
    }
    if !module_map.is_empty() {
        lines.push("- **模块分布**:".into());
        for (name, count, entries) in &module_map {
            lines.push(format!("  - `{name}` ({count} files): 入口 {}", entries.join(", ")));
        }
    }
    if !conventions.is_empty() {
        lines.push("- **工程约束与避坑**:".into());
        for c in &conventions {
            lines.push(format!("  - {}", uprefix(c, 160)));
        }
    }
    let mut markdown = lines.join("\n");
    if ulen(&markdown) > MAX_BLUEPRINT_CHARS {
        markdown = format!("{}...", uprefix(&markdown, MAX_BLUEPRINT_CHARS - 3).trim_end());
    }
    let record = json!({
        "workspacePath": ws,
        "techStack": tech,
        "packageManager": manager,
        "scripts": scripts,
        "moduleMap": module_map.iter().map(|(name, count, entries)| json!({"name": name, "fileCount": count, "entries": entries})).collect::<Vec<_>>(),
        "conventions": conventions,
        "blueprintMarkdown": markdown,
        "sourceFingerprint": fingerprint,
        "updatedAt": crate::util::now_ms(),
    });
    // The look ends first: SQLite refuses to turn it into a write once another process has written.
    drop(view);
    store::save_blueprint(conn, &record)?;
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_files_match_the_typescript_pattern() {
        assert!(is_entry("src/Server.TS"));
        assert!(is_entry("a/orchestrator.jsx"));
        assert!(!is_entry("a/server.mjs"));
        assert!(!is_entry("a/app.ts"));
    }

    #[test]
    fn package_manager_follows_lock_files() {
        let dir = crate::util::test_dir("blueprint-pm");
        assert_eq!(package_manager(&dir), "unknown");
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        assert_eq!(package_manager(&dir), "cargo");
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        assert_eq!(package_manager(&dir), "npm");
        std::fs::write(dir.join("yarn.lock"), "").unwrap();
        assert_eq!(package_manager(&dir), "yarn");
        std::fs::write(dir.join("pnpm-workspace.yaml"), "").unwrap();
        assert_eq!(package_manager(&dir), "pnpm");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
