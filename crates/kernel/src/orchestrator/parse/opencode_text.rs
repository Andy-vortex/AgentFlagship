//! `extractOpenCodeTextFallback` of cli-output-cleaner.ts: OpenCode's text output (no `--format
//! json`). Kernel banners, the echoed prompt, model lines and the `## Objective` compaction dump
//! are dropped; after the last shell command the command's own output is skipped up to the first
//! sentence that reads like the answer.

use std::sync::LazyLock;

use regex::Regex;

use crate::orchestrator::text::{fold_blank_lines, js_len, js_trim, js_trim_end, re, strip_model_thinking_tags};

static MODEL_HEAD: LazyLock<Regex> = LazyLock::new(|| re(r"^>\s+[A-Za-z0-9_.-]+\s+·\s+[A-Za-z0-9_./:-]+"));
static MODEL_LINE: LazyLock<Regex> = LazyLock::new(|| re(r"^>\s+[A-Za-z0-9_.-]+\s+·\s+[A-Za-z0-9_./:-]+$"));
static ECHO_END: LazyLock<Regex> = LazyLock::new(|| re(r"^>\s+[A-Za-z0-9_.-]+\s+·\s+"));
static COMPACTION_NOTE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:Ran |Investigating |Cannot |Repo |Working tree|No source)"));
static COMMAND_OUTPUT: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:total\s+[0-9]+|drwx|[-l]rwx|[0-9a-f]{7}\s+|commit\s+[0-9a-f]+|diff --git|index\s+[0-9a-f]+|@@\s|===|---|\+\+\+)")
});
static PATH_LIKE: LazyLock<Regex> = LazyLock::new(|| re(r"^(?:/[A-Za-z0-9_.\-\x{4e00}-\x{9fa5}]+){2,}"));
static SOURCE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^(?:def |class |import |from |return |if |for |while |try:|except |const |let |function |export |\{|\}|\)|[A-Z_]{3,}\s*=)")
});
static INDENTED: LazyLock<Regex> = LazyLock::new(|| re(r"^\s{4,}"));
static CHINESE_START: LazyLock<Regex> = LazyLock::new(|| re(r"^[\x{4e00}-\x{9fa5}]"));
static BOLD_START: LazyLock<Regex> = LazyLock::new(|| re(r"^\*\*[\x{4e00}-\x{9fa5}A-Za-z]"));
static ENGLISH_START: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(?:I |The |All |No |Yes,|Done|Summary|Here|This |There |Found )"));

const BANNERS: &[&str] = &[
    "[AgentOffice]",
    "[AgentFlagship]",
    "[成本路由]",
    "[思考调度]",
    "[进程退出 code=",
    "[超时保护]",
    super::super::degraded::MARK,
    "工作目录:",
    "尝试轮次:",
];

/// `isLikelyCommandOutputLine` (for a trimmed line).
fn command_output(t: &str) -> bool {
    t.is_empty() || COMMAND_OUTPUT.is_match(t) || PATH_LIKE.is_match(t) || SOURCE_LINE.is_match(t) || INDENTED.is_match(t)
}

/// The answer in OpenCode's text output (already without terminal codes), if it looks like one.
pub fn extract(clean: &str) -> Option<String> {
    let raw_lines: Vec<&str> = clean.split('\n').collect();
    let opencode = raw_lines.iter().any(|l| {
        let t = js_trim(l);
        MODEL_HEAD.is_match(t)
            || t.starts_with("[AgentOffice] 启动执行成员: OpenCode")
            || t.starts_with("[AgentFlagship] 启动执行成员: OpenCode")
    });
    if !opencode {
        return None;
    }
    let mut stripped: Vec<&str> = Vec::new();
    let (mut skipping_echo, mut skipping_compaction) = (false, false);
    let mut last_shell: Option<usize> = None;
    for raw in raw_lines {
        let line = js_trim_end(raw);
        let trimmed = js_trim(line);
        if skipping_echo {
            if ECHO_END.is_match(trimmed) {
                skipping_echo = false;
            }
            continue;
        }
        if trimmed.starts_with("$ ") && trimmed.contains("opencode") && trimmed.contains("[推理模式:") {
            skipping_echo = true;
            continue;
        }
        if BANNERS.iter().any(|b| trimmed.starts_with(b)) || MODEL_LINE.is_match(trimmed) {
            continue;
        }
        if trimmed == "## Objective" {
            skipping_compaction = true;
            continue;
        }
        if skipping_compaction {
            if trimmed.starts_with("$ ")
                || (js_len(trimmed) >= 20
                    && !trimmed.starts_with('#')
                    && !trimmed.starts_with('-')
                    && !trimmed.starts_with('*')
                    && !COMPACTION_NOTE.is_match(trimmed))
            {
                skipping_compaction = false;
            } else {
                continue;
            }
        }
        if trimmed.starts_with("$ ") {
            last_shell = Some(stripped.len());
        }
        stripped.push(line);
    }
    let mut candidate: Vec<&str> = match last_shell {
        Some(i) => stripped[i + 1..].to_vec(),
        None => stripped,
    };
    if last_shell.is_some() {
        let start = candidate.iter().position(|l| {
            let t = js_trim(l);
            !t.is_empty() && !command_output(t) && (CHINESE_START.is_match(t) || BOLD_START.is_match(t) || ENGLISH_START.is_match(t))
        });
        candidate = match start {
            Some(i) => candidate[i..].to_vec(),
            None => candidate.into_iter().filter(|l| !command_output(js_trim(l))).collect(),
        };
    }
    let text = strip_model_thinking_tags(js_trim(&fold_blank_lines(&candidate.join("\n"))));
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_an_opencode_log() {
        assert_eq!(extract("普通输出\n第二行"), None);
    }

    #[test]
    fn banners_model_line_and_echoed_prompt_are_dropped() {
        let log = "[AgentOffice] 启动执行成员: OpenCode (CLI)\n工作目录: /w\n尝试轮次: 1/3\n\
                   $ opencode run [推理模式: 中等] 很长的提示\n提示第二行\n> build · gpt-x\n\n已经完成修改。\n<think>x</think>";
        assert_eq!(extract(log).as_deref(), Some("已经完成修改。"));
    }

    #[test]
    fn the_compaction_dump_is_skipped() {
        let log = "> build · m/x\n## Objective\n- 目标\n## Work State\nRan the tests with a long description here\n\
                   This line is long enough to end the dump.\n结论在此。";
        assert_eq!(extract(log).as_deref(), Some("This line is long enough to end the dump.\n结论在此。"));
        let log = "> build · m/x\n## Objective\n- a\n$ ls\nsrc\n总结：完成。";
        assert_eq!(extract(log).as_deref(), Some("总结：完成。"));
    }

    #[test]
    fn command_output_after_the_last_shell_line_is_skipped() {
        let log = "> build · m/x\n先说明\n$ git status\n$ cat src/a.ts\nconst a = 1;\nexport default a;\n/usr/local/bin\n\nHere is the summary.\n- 要点";
        assert_eq!(extract(log).as_deref(), Some("Here is the summary.\n- 要点"));
        // No sentence after the command: only the lines that are not command output stay.
        let log = "> build · m/x\n$ ls -la\ntotal 8\ndrwxr-xr-x a\nsrc\nexport x\n";
        assert_eq!(extract(log).as_deref(), Some("src"));
        assert_eq!(extract("> build · m/x\n$ ls\n"), None);
    }
}
