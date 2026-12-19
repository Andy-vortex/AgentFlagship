//! `extractAiderResponse` of cli-output-cleaner.ts: Aider's banner, token and cost lines and its
//! SEARCH/REPLACE edit blocks are dropped; what is left goes through the common noise filter.

use std::sync::LazyLock;

use regex::Regex;

use crate::orchestrator::cleaner::filter_noise;
use crate::orchestrator::text::{js_trim, js_trim_end, re, strip_model_thinking_tags};

static MARKERS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:Aider v[0-9]|Main model:|Weak model:|Git repo:|Repo-map:|Tokens:\s*[0-9,.]+.*Cost:)"));
static EDIT_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<<<<<<< SEARCH.*?>>>>>>> REPLACE"));
static CHROME: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(?:Aider v[0-9]|Main model:|Weak model:|Git repo:|Repo-map:|Added\s+.+\s+to the chat|Applied edit to|Commit\s+[0-9a-f]{7}|Tokens:\s*[0-9,.]+.*Cost:|Use /help|https://aider\.chat)",
    )
});

/// The answer in Aider's output (already without terminal codes), if it looks like Aider output.
pub fn extract(clean: &str) -> Option<String> {
    let marked = clean.split('\n').any(|l| MARKERS.is_match(js_trim(l)));
    if !marked && !clean.contains("<<<<<<< SEARCH") {
        return None;
    }
    let without_edits = EDIT_BLOCK.replace_all(clean, "");
    let kept: Vec<&str> = without_edits.split('\n').filter(|l| !CHROME.is_match(js_trim(l))).map(js_trim_end).collect();
    let text = strip_model_thinking_tags(&filter_noise(&kept.join("\n")));
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_edits_and_cost_lines_are_dropped() {
        let log = "Aider v0.80.0\nMain model: gpt-x with diff edit format\nWeak model: mini\nGit repo: .git with 3 files\n\
                   Repo-map: using 1024 tokens\nUse /help <text> for help\nhttps://aider.chat/HISTORY.html\nAdded src/a.ts to the chat.\n\n\
                   我会修改 src/a.ts。\n\nsrc/a.ts\n```\n<<<<<<< SEARCH\nold\n=======\nnew\n>>>>>>> REPLACE\n```\n\n\
                   Applied edit to src/a.ts\nCommit 1a2b3c4 feat: update\nTokens: 2.1k sent, 120 received. Cost: $0.01 message.\n\n已完成修改。  \n";
        assert_eq!(extract(log).as_deref(), Some("我会修改 src/a.ts。\n\nsrc/a.ts\n```\n\n```\n\n已完成修改。"));
    }

    #[test]
    fn an_edit_block_alone_is_enough_and_other_output_is_not_aider() {
        assert_eq!(extract("说明\n<<<<<<< SEARCH\na\n=======\nb\n>>>>>>> REPLACE\n结束").as_deref(), Some("说明\n\n结束"));
        assert_eq!(extract("普通输出\n没有标记"), None);
        assert_eq!(extract("aider v1\n[AgentOffice] 启动\n<think>想</think>"), None);
        assert_eq!(extract("AIDER V2\n回答").as_deref(), Some("回答"));
    }
}
