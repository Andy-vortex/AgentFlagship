//! Python, Go, Rust and Java files (`parseGenericLanguageFile` of indexer/repo-indexer.ts): one
//! line at a time with the same patterns, and block ends estimated by braces or indentation.

use std::sync::LazyLock;

use regex::Regex;

use super::{Edge, Symbol, compact, split_lines};

static PY_IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:from\s+([0-9A-Za-z_.]+)\s+import\s+(.+)|import\s+([0-9A-Za-z_.,\s]+))").unwrap());
static PY_CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^class\s+([A-Za-z_][0-9A-Za-z_]*)").unwrap());
static PY_DEF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*)(?:async\s+)?def\s+([A-Za-z_][0-9A-Za-z_]*)\s*\(([^)]*)\)").unwrap());
static GO_FUNC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^func\s+(?:\(([^)]+)\)\s*)?([A-Za-z_][0-9A-Za-z_]*)\s*\(").unwrap());
static GO_TYPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^type\s+([A-Za-z_][0-9A-Za-z_]*)\s+(struct|interface)").unwrap());
static RS_FN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_][0-9A-Za-z_]*)").unwrap());
static RS_TYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:pub(?:\([^)]*\))?\s+)?(struct|enum|trait)\s+([A-Za-z_][0-9A-Za-z_]*)").unwrap());
static JAVA_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:public\s+|protected\s+|private\s+)?(?:abstract\s+|final\s+)?(class|interface|enum)\s+([A-Za-z_][0-9A-Za-z_]*)")
        .unwrap()
});
static AS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+as\s+").unwrap());

/// `estimateBlockEndLine`.
fn block_end(lines: &[&str], start: usize) -> i64 {
    let (mut depth, mut seen) = (0i64, false);
    let limit = lines.len().min(start + 250);
    for (i, line) in lines.iter().enumerate().take(limit).skip(start) {
        for ch in line.chars() {
            if ch == '{' {
                depth += 1;
                seen = true;
            } else if ch == '}' {
                depth -= 1;
            }
        }
        if seen && depth <= 0 {
            return i as i64 + 1;
        }
    }
    lines.len().min(start + 1) as i64
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// `estimatePythonEndLine`.
fn python_end(lines: &[&str], start: usize) -> i64 {
    let base = indent(lines.get(start).copied().unwrap_or_default());
    let mut end = start;
    let limit = lines.len().min(start + 250);
    for (i, raw) in lines.iter().enumerate().take(limit).skip(start + 1) {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if indent(raw) <= base {
            break;
        }
        end = i;
    }
    end as i64 + 1
}

fn starts_upper(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

pub fn parse(content: &str, language: &str) -> (Vec<Symbol>, Vec<Edge>) {
    let lines = split_lines(content);
    let mut symbols = Vec::new();
    let mut edges = Vec::new();
    let mut push = |name: &str, kind: &str, signature: &str, start: usize, end: i64, exported: bool| {
        symbols.push(Symbol {
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: kind.to_string(),
            signature: compact(signature, super::MAX_SIGNATURE_CHARS),
            start_line: start as i64 + 1,
            end_line: end,
            exported,
            doc_summary: String::new(),
        });
    };
    let strip_brace = |t: &str| t.strip_suffix('{').unwrap_or(t).trim().to_string();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match language {
            "python" => {
                if let Some(m) = PY_IMPORT.captures(trimmed) {
                    let spec = m.get(1).or(m.get(3)).map_or("", |m| m.as_str());
                    let spec = spec.split(',').next().unwrap_or_default().trim().to_string();
                    let names = m.get(2).map_or_else(Vec::new, |names| {
                        names
                            .as_str()
                            .split(',')
                            .map(|s| AS.split(s.trim()).next().unwrap_or_default().to_string())
                            .filter(|s| !s.is_empty())
                            .collect()
                    });
                    edges.push(Edge { specifier: spec, names, kind: "import" });
                    continue;
                }
                let without_colon = trimmed.strip_suffix(':').unwrap_or(trimmed);
                if let Some(m) = PY_CLASS.captures(line) {
                    push(&m[1], "class", without_colon, i, python_end(&lines, i), true);
                    continue;
                }
                if let Some(m) = PY_DEF.captures(line)
                    && m[1].chars().count() <= 4
                {
                    let name = &m[2];
                    let kind = if m[1].is_empty() { "function" } else { "method" };
                    push(name, kind, without_colon, i, python_end(&lines, i), !name.starts_with('_'));
                }
            }
            "go" => {
                if let Some(m) = GO_FUNC.captures(line) {
                    let kind = if m.get(1).is_some() { "method" } else { "function" };
                    push(&m[2], kind, &strip_brace(trimmed), i, block_end(&lines, i), starts_upper(&m[2]));
                    continue;
                }
                if let Some(m) = GO_TYPE.captures(line) {
                    push(&m[1], &m[2], &strip_brace(trimmed), i, block_end(&lines, i), starts_upper(&m[1]));
                }
            }
            "rust" => {
                if let Some(m) = RS_FN.captures(trimmed) {
                    push(&m[1], "function", &strip_brace(trimmed), i, block_end(&lines, i), trimmed.starts_with("pub"));
                    continue;
                }
                if let Some(m) = RS_TYPE.captures(trimmed) {
                    push(&m[2], &m[1], &strip_brace(trimmed), i, block_end(&lines, i), trimmed.starts_with("pub"));
                }
            }
            "java" => {
                if let Some(m) = JAVA_TYPE.captures(trimmed) {
                    push(&m[2], &m[1], &strip_brace(trimmed), i, block_end(&lines, i), trimmed.contains("public "));
                }
            }
            _ => {}
        }
    }
    (symbols, edges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_imports_classes_and_defs() {
        let (symbols, edges) = parse(
            "from a.b import c, d as e\nimport os, sys\nclass Foo:\n    def _bar(self, x):\n        pass\n\ndef go():\n    return 1\n",
            "python",
        );
        assert_eq!(edges[0].specifier, "a.b");
        assert_eq!(edges[0].names, ["c", "d"]);
        assert_eq!(edges[1].specifier, "os");
        assert!(edges[1].names.is_empty());
        let got: Vec<(&str, &str, i64, i64, bool)> =
            symbols.iter().map(|s| (s.name.as_str(), s.kind.as_str(), s.start_line, s.end_line, s.exported)).collect();
        assert_eq!(got, [("Foo", "class", 3, 5, true), ("_bar", "method", 4, 5, false), ("go", "function", 7, 8, true)]);
        assert_eq!(symbols[0].signature, "class Foo");
    }

    #[test]
    fn go_rust_and_java_blocks() {
        let (go, _) = parse("func (s *S) Run(x int) {\n  if x {\n  }\n}\ntype t struct {\n}\n", "go");
        assert_eq!((go[0].name.as_str(), go[0].kind.as_str(), go[0].end_line, go[0].exported), ("Run", "method", 4, true));
        assert_eq!((go[1].kind.as_str(), go[1].exported), ("struct", false));
        let (rs, _) = parse("pub(crate) async fn run() {\n}\n  enum E { A }\n", "rust");
        assert_eq!(rs[0].signature, "pub(crate) async fn run()");
        assert_eq!((rs[1].name.as_str(), rs[1].end_line, rs[1].exported), ("E", 3, false));
        let (java, _) = parse("public final class A {\n}\n", "java");
        assert_eq!((java[0].kind.as_str(), java[0].exported), ("class", true));
    }
}
