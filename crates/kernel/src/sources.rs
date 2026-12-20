//! Other tools' config files that need the user's consent before the kernel opens them
//! (packages/kernel/src/scanner/external-sources.ts). This stage reads none of them; it only lists
//! them and stores the user's choice.

use std::path::Path;

use serde_json::{Map, Value, json};

struct Entry {
    id: &'static str,
    name: &'static str,
    rel: &'static [&'static [&'static str]],
    includes_secrets: bool,
    reads: &'static str,
}

// The file is read whole and the fields picked from it, so the text says so (external-sources.ts).
const MODEL_ONLY: &str = "读入整个文件，只取用当前使用的模型名称；其他内容不保存、不发送";
const MODEL_AND_URL: &str = "读入整个文件，只取用当前使用的模型名称和接口地址；其他内容不保存、不发送";
const MODEL_URL_CONTEXT: &str = "读入整个文件，只取用当前使用的模型名称、接口地址和上下文长度；其他内容不保存、不发送";

const CATALOG: &[Entry] = &[
    Entry { id: "claude", name: "Claude Code", rel: &[&[".claude", "settings.json"]], includes_secrets: false, reads: MODEL_URL_CONTEXT },
    Entry { id: "codex", name: "Codex CLI", rel: &[&[".codex", "config.toml"]], includes_secrets: false, reads: MODEL_AND_URL },
    Entry {
        id: "opencode",
        name: "OpenCode",
        rel: &[&[".config", "opencode", "opencode.json"], &[".config", "opencode", "config.json"]],
        includes_secrets: true,
        reads: "取当前使用的模型名称、接口地址，以及其中保存的 Magpie 访问密钥（用来连接本机的 Magpie）",
    },
    Entry { id: "aider", name: "Aider", rel: &[&[".aider.conf.yml"]], includes_secrets: false, reads: MODEL_AND_URL },
    Entry {
        id: "antigravity",
        name: "Antigravity CLI",
        rel: &[&[".gemini", "antigravity-cli", "settings.json"], &[".gemini", "antigravity-cli", "magpie-settings.json"]],
        includes_secrets: false,
        reads: MODEL_AND_URL,
    },
    Entry {
        id: "grok",
        name: "Grok CLI",
        rel: &[&[".grok", "config.toml"], &[".grok", "settings.json"]],
        includes_secrets: false,
        reads: MODEL_URL_CONTEXT,
    },
    Entry { id: "cursor", name: "Cursor CLI", rel: &[&[".cursor", "cli-config.json"]], includes_secrets: false, reads: MODEL_ONLY },
    Entry { id: "codebuddy", name: "CodeBuddy", rel: &[&[".codebuddy", "settings.json"]], includes_secrets: false, reads: MODEL_ONLY },
    Entry { id: "gemini", name: "Gemini CLI", rel: &[&[".gemini", "settings.json"]], includes_secrets: false, reads: MODEL_ONLY },
    Entry { id: "qwen", name: "Qwen Code", rel: &[&[".qwen", "settings.json"]], includes_secrets: false, reads: MODEL_ONLY },
    Entry { id: "copilot", name: "Copilot CLI", rel: &[&[".copilot", "config.json"]], includes_secrets: false, reads: MODEL_ONLY },
    Entry { id: "kimi", name: "Kimi CLI", rel: &[&[".kimi", "config.toml"]], includes_secrets: false, reads: MODEL_ONLY },
    Entry {
        id: "cc-switch",
        name: "CC Switch",
        rel: &[&[".cc-switch", "cc-switch.db"]],
        includes_secrets: true,
        reads: "取各渠道的名称、接口地址和模型名；只有在你点“导入”时，才会取出该渠道保存的密钥，存进本应用",
    },
];

pub fn is_source_id(id: &str) -> bool {
    CATALOG.iter().any(|e| e.id == id)
}

/// `describeExternalSources`: every source with its absolute paths and consent state.
pub fn describe(home: &Path, grants: &[(String, i64)]) -> Vec<Value> {
    CATALOG
        .iter()
        .map(|entry| {
            let granted_at = grants.iter().find(|(id, _)| id == entry.id).map(|(_, at)| *at);
            let paths: Vec<String> = entry
                .rel
                .iter()
                .map(|parts| parts.iter().fold(home.to_path_buf(), |path, part| path.join(part)).to_string_lossy().into_owned())
                .collect();
            let mut info = Map::new();
            info.insert("id".into(), json!(entry.id));
            info.insert("name".into(), json!(entry.name));
            info.insert("includesSecrets".into(), json!(entry.includes_secrets));
            info.insert("reads".into(), json!(entry.reads));
            info.insert("paths".into(), json!(paths));
            info.insert("granted".into(), json!(granted_at.is_some()));
            if let Some(at) = granted_at {
                info.insert("grantedAt".into(), json!(at));
            }
            Value::Object(info)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_thirteen_sources_with_paths_under_home() {
        let home = Path::new("home");
        let list = describe(home, &[("codex".into(), 5)]);
        assert_eq!(list.len(), 13);
        let codex = list.iter().find(|s| s["id"] == "codex").unwrap();
        assert_eq!(codex["granted"], true);
        assert_eq!(codex["grantedAt"], 5);
        assert_eq!(codex["paths"][0], home.join(".codex").join("config.toml").to_string_lossy().as_ref());
        assert!(list.iter().filter(|s| s["id"] != "codex").all(|s| s["granted"] == false && s.get("grantedAt").is_none()));
        assert!(is_source_id("cc-switch") && !is_source_id("nope"));
    }

    #[test]
    fn source_descriptions_state_whole_file_reads_honestly() {
        let list = describe(Path::new("home"), &[]);
        assert_eq!(list.len(), 13);
        for source in &list {
            let id = source["id"].as_str().expect("source id");
            let reads = source["reads"].as_str().expect("source reads");
            assert!(!reads.contains("不读取"), "{id}: {reads}");
            if !reads.starts_with('取') {
                assert!(reads.starts_with("读入整个文件，只取用"), "{id}: {reads}");
            }
        }
    }

    // TS: external-source-consent.test.ts — consent routes list every source as not agreed, and grant and withdraw per source
    #[test]
    fn describe_preserves_catalog_order_and_marks_ccswitch_secrets() {
        let list = describe(Path::new("home"), &[]);
        let ids: Vec<&str> = list.iter().map(|s| s["id"].as_str().unwrap()).collect();
        let expected: Vec<&str> = CATALOG.iter().map(|e| e.id).collect();
        assert_eq!(ids, expected, "describe order must match CATALOG order");
        assert!(list.iter().all(|s| s["granted"] == false));

        let cc = list.iter().find(|s| s["id"] == "cc-switch").unwrap();
        assert_eq!(cc["includesSecrets"], true);
        assert!(cc["reads"].as_str().unwrap().contains("导入"), "cc-switch reads: {}", cc["reads"]);
    }
}
