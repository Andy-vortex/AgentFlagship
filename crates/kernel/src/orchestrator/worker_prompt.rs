//! The context blocks of a worker's prompt (`buildWorkerPromptWithRepoMap` and the block parts of
//! `buildWorkerPromptParts`, ops-prompts.ts): the compact project blueprint and the prerequisite
//! skills in the stable prefix; the delivery checklist, the session memory, the task's context
//! pack (or a repository map focused on the task) and the attachment list after it.

use serde_json::Value;

use super::ACTIVE_THREAD_STATUSES;
use super::complexity::Level;
use super::memory::{self, BlockOptions};
use super::skill_use::{self, Role};
use super::text::js_head;
use crate::code_index;
use crate::repo;
use crate::server::Shared;

/// `MAX_WORKER_BLUEPRINT_CHARS`.
const MAX_BLUEPRINT_CHARS: usize = 700;

#[derive(Debug, Clone, Default)]
pub struct Blocks {
    pub prerequisite_hint: String,
    pub blueprint: String,
    pub delivery_hint: String,
    pub memory: String,
    pub context: String,
    pub attachments: String,
}

/// What the run knows about the thread's task.
pub struct Inputs<'a> {
    pub thread: &'a Value,
    pub level: Level,
    pub workspace: &'a str,
    /// `currentThreadGoal`.
    pub goal: &'a str,
    /// `currentThreadPrerequisitesDisabled`.
    pub prerequisites_disabled: bool,
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// `formatBlueprintPromptBlock(bp, true)`.
pub fn compact_blueprint(bp: &Value) -> String {
    let manager = s(bp, "packageManager");
    let stack = strings(&bp["techStack"]);
    let mut lines = vec![format!(
        "技术栈: {manager}{}",
        if stack.is_empty() { String::new() } else { format!(" ({})", stack[..stack.len().min(8)].join(", ")) }
    )];
    let runner = if manager == "pnpm" { "pnpm" } else { "npm run" };
    let commands: Vec<String> = ["typecheck", "build", "test", "lint"]
        .into_iter()
        .filter(|k| bp["scripts"][*k].as_str().is_some_and(|c| !c.is_empty()))
        .map(|k| format!("{runner} {k}"))
        .collect();
    if !commands.is_empty() {
        lines.push(format!("校验命令: {}", commands.join(" | ")));
    }
    let conventions = strings(&bp["conventions"]);
    if !conventions.is_empty() {
        let first: Vec<&str> = conventions.iter().take(3).map(|c| js_head(c, 100)).collect();
        lines.push(format!("工程红线: {}", first.join("；")));
    }
    format!("[项目架构蓝图 (精简)]\n{}", js_head(&lines.join("\n"), MAX_BLUEPRINT_CHARS))
}

pub async fn build(state: &Shared, input: Inputs<'_>) -> Blocks {
    let thread = input.thread;
    let spec = s(thread, "executionSpec");
    let title = s(thread, "title");
    let session_id = s(thread, "sessionId");
    let thread_id = s(thread, "id");
    let targets = strings(&thread["targetFiles"]);
    let mut blocks = Blocks::default();

    let inject = !input.workspace.is_empty()
        && (input.level != Level::Low || !targets.is_empty())
        && !spec.contains("[任务精准上下文包")
        && !spec.contains("[代码库结构骨架图");
    if inject {
        let root = code_index::normalize_root(input.workspace);
        if let Ok(bp) = code_index::blueprint::get_or_build(state, &root, false).await {
            blocks.blueprint = compact_blueprint(&bp);
        }
        let (sid, tid) = (session_id.to_string(), thread_id.to_string());
        let siblings: Vec<String> = state
            .db
            .call(move |conn| repo::list_threads(conn, &sid))
            .await
            .unwrap_or_default()
            .iter()
            .filter(|t| t["id"] != tid.as_str() && ACTIVE_THREAD_STATUSES.contains(&s(t, "status")))
            .flat_map(|t| strings(&t["targetFiles"]))
            .collect();
        let pack = code_index::pack::build(
            state,
            code_index::pack::PackInput {
                session_id: session_id.to_string(),
                thread_id: Some(thread_id.to_string()),
                workspace: input.workspace.to_string(),
                task_title: title.to_string(),
                execution_spec: spec.to_string(),
                target_files: targets.clone(),
                sibling_files: siblings,
                max_chars: Some(3400.0),
            },
        )
        .await;
        blocks.context = match pack.ok().and_then(|p| p["text"].as_str().map(str::to_string)).filter(|t| !t.is_empty()) {
            Some(text) => text,
            None => {
                let opts = code_index::query::MapOptions {
                    focus_dir: None,
                    query: Some(format!("{title}\n{}", targets.join(" "))),
                    max_chars: 2400.0,
                    max_files: 18.0,
                    target_files: targets.clone(),
                };
                code_index::query::context_block(state, &root, opts).await
            }
        };
    }

    if input.level != Level::Low && !input.prerequisites_disabled && !spec.contains("[前置工程纪律:") && !input.workspace.is_empty() {
        let skills = skill_use::project_skills(state, input.workspace).await;
        let prerequisites = skill_use::prerequisites(&skills, Role::Worker);
        skill_use::record_use(state, session_id, input.workspace, &prerequisites).await;
        blocks.prerequisite_hint = skill_use::worker_prerequisite_hint(&prerequisites);
    }

    let has_memory = spec.contains("[当前会话任务台账]") || spec.contains("[最近对话记忆") || spec.contains("[关联历史记录原文召回");
    if !has_memory {
        let query = [input.goal, title, js_head(spec, 300)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n");
        let agent = s(thread, "agentId");
        let options =
            BlockOptions { exclude_thread_id: Some(thread_id), target_agent_id: Some(agent), query: Some(&query), ..Default::default() };
        blocks.memory = memory::session_block(state, session_id, memory::Role::Worker, options).await;
    }

    let kinds = super::delivery_check::task_kinds(title, input.goal, spec, &targets);
    blocks.delivery_hint = super::delivery_check::requirement_hint(&kinds);
    let attachments = thread["attachments"].as_array().cloned().unwrap_or_default();
    blocks.attachments = super::mention::attachments_for_cli(&attachments);
    blocks
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_worker_blueprint_is_compact() {
        let bp = json!({
            "packageManager": "pnpm",
            "techStack": ["TypeScript", "React"],
            "scripts": {"test": "vitest", "build": "tsc", "dev": "vite"},
            "conventions": ["不要提交密钥", "x".repeat(150)]
        });
        assert_eq!(
            compact_blueprint(&bp),
            format!(
                "[项目架构蓝图 (精简)]\n技术栈: pnpm (TypeScript, React)\n校验命令: pnpm build | pnpm test\n工程红线: 不要提交密钥；{}",
                "x".repeat(100)
            )
        );
        let bare = json!({"packageManager": "npm", "techStack": [], "scripts": {}, "conventions": []});
        assert_eq!(compact_blueprint(&bare), "[项目架构蓝图 (精简)]\n技术栈: npm");
    }

    #[test]
    fn delivery_hints_follow_the_typescript_kernel() {
        use super::super::delivery_check::{Kind, requirement_hint, task_kinds};
        let kinds = task_kinds("写入 a.html", "", "", &["a.html".to_string()]);
        assert_eq!(kinds, vec![Kind::Text, Kind::HtmlSvg, Kind::File]);
        assert_eq!(
            requirement_hint(&kinds),
            "[交付落地验收要求]\n完成后系统将自动核验以下交付项：\n- 若输出 HTML/SVG，需确保标签完整闭合（包含 </html> 或 </svg>）并尽量落地对应文件\n- 必须将目标文件/代码改动真实写入工作区磁盘，不能只停留在口头方案"
        );
        assert_eq!(requirement_hint(&task_kinds("解释一下", "这段代码是什么意思", "", &[])), "");
    }
}
