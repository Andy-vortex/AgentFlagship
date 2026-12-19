//! Parsers of CLI output beyond Claude's stream (cli-output-cleaner.ts): OpenCode's NDJSON
//! (`OpenCodeJsonStreamParser`), the generic stream-json of the other structured CLIs
//! (`GenericStreamJsonParser`), Codex's live sections (`CodexLiveStreamParser`), and the offline
//! extractors of Aider output (`extractAiderResponse`) and OpenCode text logs
//! (`extractOpenCodeTextFallback`).
//!
//! [`Stream`] puts the live parsers (Claude's included, `claude_stream.rs`) behind one interface,
//! chosen by CLI id the way `tryRunCliPlanner` and `executeCliWorker` choose them.

pub mod aider;
pub mod codex_live;
pub mod generic_stream;
pub mod opencode;
pub mod opencode_text;

use serde_json::Value;

use super::claude_stream::ClaudeStreamParser;
pub use super::usage::ParsedTokens;
use codex_live::CodexLiveParser;
use generic_stream::GenericStreamParser;
use opencode::OpenCodeParser;

/// `STREAM_JSON_CLI_IDS` of orchestration-support.ts: the CLIs read with the generic parser.
pub const STREAM_JSON_CLI_IDS: [&str; 8] = ["antigravity", "grok", "cursor", "codebuddy", "gemini", "qwen", "kimi", "copilot"];

/// What one piece of output adds (`OpenCodeFeedResult`).
#[derive(Debug, Default, PartialEq)]
pub struct Feed {
    /// Text for the live terminal (`terminalText`).
    pub terminal: String,
    /// New answer text (`assistantDelta`).
    pub delta: String,
    /// A new answer turn began after a tool call (`resetAssistant`).
    pub reset: bool,
    /// Token figures this piece reported (`tokens`).
    pub tokens: Option<ParsedTokens>,
}

/// `text.replace(/\n/g, '\r\n')`.
pub(crate) fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// `typeof x === 'number' ? x : 0` for a token count.
pub(crate) fn num(value: &Value) -> i64 {
    value.as_f64().map(|f| f as i64).unwrap_or(0)
}

/// `typeof x === 'number' ? x : undefined` for a token count.
pub(crate) fn opt_num(value: &Value) -> Option<i64> {
    value.as_f64().map(|f| f as i64)
}

/// `typeof x === 'string' ? x : undefined`.
pub(crate) fn opt_str(value: &Value) -> Option<&str> {
    value.as_str()
}

/// `typeof x === 'object'` for a JSON value that is not null (arrays are objects in JavaScript).
pub(crate) fn is_js_object(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

/// The live parser of one CLI's output.
pub enum Stream {
    Claude(Box<ClaudeStreamParser>),
    OpenCode(Box<OpenCodeParser>),
    Generic(Box<GenericStreamParser>),
    Codex(Box<CodexLiveParser>),
}

impl Stream {
    /// The parser `executeCliWorker` and `tryRunCliPlanner` use for this CLI, if any.
    pub fn for_agent(id: &str) -> Option<Stream> {
        match id {
            "claude" => Some(Stream::Claude(Box::default())),
            "opencode" => Some(Stream::OpenCode(Box::default())),
            "codex" => Some(Stream::Codex(Box::default())),
            _ if STREAM_JSON_CLI_IDS.contains(&id) => Some(Stream::Generic(Box::default())),
            _ => None,
        }
    }

    /// A structured parser: its terminal text replaces the raw output and its final text is the
    /// answer (`structuredParser` of ops-workers.ts). Codex's raw output is shown as it is.
    pub fn structured(&self) -> bool {
        !matches!(self, Stream::Codex(_))
    }

    pub fn feed(&mut self, raw: &str) -> Feed {
        match self {
            Stream::Claude(p) => claude_feed(p.feed(raw)),
            Stream::OpenCode(p) => p.feed(raw),
            Stream::Generic(p) => p.feed(raw),
            Stream::Codex(p) => p.feed(raw),
        }
    }

    pub fn flush(&mut self) -> Feed {
        match self {
            Stream::Claude(p) => claude_feed(p.flush()),
            Stream::OpenCode(p) => p.flush(),
            Stream::Generic(p) => p.flush(),
            Stream::Codex(p) => p.flush(),
        }
    }

    /// `getFinalAssistantText`.
    pub fn final_text(&self) -> String {
        match self {
            Stream::Claude(p) => p.final_text(),
            Stream::OpenCode(p) => p.final_text(),
            Stream::Generic(p) => p.final_text(),
            Stream::Codex(p) => p.final_text(),
        }
    }

    /// `getAggregatedTokens` (Codex reports none).
    pub fn aggregated(&self) -> Option<ParsedTokens> {
        match self {
            Stream::Claude(p) => {
                p.tokens().map(|t| ParsedTokens { input: Some(t.input), output: Some(t.output), total: Some(t.input + t.output) })
            }
            Stream::OpenCode(p) => p.aggregated(),
            Stream::Generic(p) => p.aggregated(),
            Stream::Codex(_) => None,
        }
    }

    /// `hasStructuredEvents` (Codex has none).
    pub fn saw_events(&self) -> bool {
        match self {
            Stream::Claude(p) => p.saw_events(),
            Stream::OpenCode(p) => p.saw_events(),
            Stream::Generic(p) => p.saw_events(),
            Stream::Codex(_) => false,
        }
    }
}

/// Claude's figures as the other parsers give them: `recordUsage` reports the total as well.
fn claude_feed(feed: super::claude_stream::Feed) -> Feed {
    Feed {
        terminal: feed.terminal,
        delta: feed.delta,
        reset: feed.reset,
        tokens: feed.tokens.map(|t| ParsedTokens { input: Some(t.input), output: Some(t.output), total: Some(t.input + t.output) }),
    }
}

/// The terminal text a structured CLI's raw output renders to (what the TypeScript kernel keeps in
/// the thread log); `None` for a CLI without a structured parser, or output without any event.
pub fn render(agent_id: &str, raw: &str) -> Option<String> {
    let mut parser = Stream::for_agent(agent_id).filter(Stream::structured)?;
    let mut text = parser.feed(raw).terminal;
    text.push_str(&parser.flush().terminal);
    parser.saw_events().then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_cli_gets_the_parser_the_typescript_kernel_picks() {
        assert!(matches!(Stream::for_agent("claude"), Some(Stream::Claude(_))));
        assert!(matches!(Stream::for_agent("opencode"), Some(Stream::OpenCode(_))));
        assert!(matches!(Stream::for_agent("codex"), Some(Stream::Codex(_))));
        for id in STREAM_JSON_CLI_IDS {
            assert!(matches!(Stream::for_agent(id), Some(Stream::Generic(_))), "{id}");
        }
        for id in ["aider", "goose", "amp", "", "Claude"] {
            assert!(Stream::for_agent(id).is_none(), "{id}");
        }
        assert!(!Stream::for_agent("codex").unwrap().structured());
        assert!(Stream::for_agent("grok").unwrap().structured());
    }

    #[test]
    fn claude_figures_carry_the_total() {
        let mut parser = Stream::for_agent("claude").unwrap();
        let feed = parser.feed("{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"好\",\"usage\":{\"input_tokens\":3,\"output_tokens\":4}}\n");
        assert_eq!(feed.tokens, Some(ParsedTokens { input: Some(3), output: Some(4), total: Some(7) }));
        assert_eq!(parser.aggregated(), feed.tokens);
        assert_eq!(parser.final_text(), "好");
    }

    #[test]
    fn rendering_keeps_terminal_text_only_for_structured_output() {
        let raw = "[AgentOffice] 启动\n{\"type\":\"text\",\"data\":\"答\"}\n{\"type\":\"end\"}\n";
        assert_eq!(render("grok", raw).as_deref(), Some("[AgentOffice] 启动\r\n答\r\n"));
        assert_eq!(render("grok", "plain text only\n"), None);
        assert_eq!(render("codex", raw), None);
        assert_eq!(render("aider", raw), None);
    }
}
