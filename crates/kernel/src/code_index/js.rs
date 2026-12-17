//! Top-level declarations of TypeScript and JavaScript files (`parseTypeScriptOrJsFile` of
//! indexer/repo-indexer.ts) read with a small scanner instead of the TypeScript compiler: the same
//! statement kinds, names, signatures, line ranges, export flags and doc summaries, and the same
//! import, re-export and `require` edges. It reads declarations, not a full syntax tree, so
//! unusual code (an arrow function as a return type, a `<` comparison in a parameter default) can
//! give a shorter signature than the compiler would; the index stays usable either way.

use super::lex::{Kind, Token, line_of, line_starts, tokenize};
use super::{Edge, Symbol, compact};

const MEMBER_MODIFIERS: [&str; 10] =
    ["public", "private", "protected", "static", "readonly", "abstract", "override", "declare", "async", "accessor"];
const OPERAND_KEYWORDS: [&str; 12] =
    ["in", "instanceof", "typeof", "new", "void", "delete", "await", "yield", "return", "throw", "case", "extends"];
const TYPE_PREFIX: [&str; 9] = ["keyof", "typeof", "readonly", "infer", "extends", "is", "asserts", "new", "unique"];

pub struct Parsed {
    pub symbols: Vec<Symbol>,
    pub edges: Vec<Edge>,
}

/// The declarations of a source file; `jsx` reads JSX elements (`.tsx` and JavaScript files).
pub fn parse(src: &str, jsx: bool) -> Parsed {
    let mut p = P { src, t: tokenize(src, jsx), lines: line_starts(src), out: Parsed { symbols: Vec::new(), edges: Vec::new() } };
    let n = p.t.len();
    p.statements(0, n, false);
    p.out
}

struct P<'a> {
    src: &'a str,
    t: Vec<Token>,
    lines: Vec<usize>,
    out: Parsed,
}

/// A function or arrow function found at a token.
struct Func {
    is_async: bool,
    params: Option<(usize, usize)>,
    single_param: Option<usize>,
    ret: Option<(usize, usize)>,
    /// Last token of the body.
    end: usize,
}

impl P<'_> {
    fn s(&self, i: usize) -> &str {
        self.t.get(i).map_or("", |t| &self.src[t.start..t.end])
    }
    fn is(&self, i: usize, text: &str) -> bool {
        self.s(i) == text
    }
    fn kind(&self, i: usize) -> Option<Kind> {
        self.t.get(i).map(|t| t.kind)
    }
    fn ident(&self, i: usize) -> bool {
        self.kind(i) == Some(Kind::Ident)
    }
    fn nl(&self, i: usize) -> bool {
        self.t.get(i).is_some_and(|t| t.nl_before)
    }
    /// Source text from token `a` to token `b`, both included.
    fn text(&self, a: usize, b: usize) -> &str {
        match (self.t.get(a), self.t.get(b)) {
            (Some(x), Some(y)) if b >= a => &self.src[x.start..y.end],
            _ => "",
        }
    }
    fn line(&self, pos: usize) -> i64 {
        line_of(&self.lines, pos) as i64
    }

    /// The matching closing bracket of the group opened at `i` (the last token when unbalanced).
    fn close(&self, i: usize) -> usize {
        let mut depth = 0usize;
        for j in i..self.t.len() {
            match self.s(j) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return j;
                    }
                }
                _ => {}
            }
        }
        self.t.len().saturating_sub(1)
    }

    /// The `>` closing the `<` at `i`, skipping bracket groups; `i` itself when none is found.
    fn angle_close(&self, i: usize) -> usize {
        let mut depth = 0usize;
        let mut j = i;
        while j < self.t.len() {
            match self.s(j) {
                "<" => depth += 1,
                ">" => {
                    depth -= 1;
                    if depth == 0 {
                        return j;
                    }
                }
                "(" | "[" | "{" => {
                    j = self.close(j);
                }
                ";" | ")" | "]" | "}" => return i,
                _ => {}
            }
            j += 1;
        }
        i
    }

    fn operand_end(&self, i: usize) -> bool {
        match self.kind(i) {
            Some(Kind::Ident) => !OPERAND_KEYWORDS.contains(&self.s(i)),
            Some(Kind::Punct) => matches!(self.s(i), ")" | "]" | "}" | "++" | "--" | ">"),
            Some(_) => true,
            None => false,
        }
    }

    /// Whether a token at the start of a line continues the statement above it.
    fn continues(&self, i: usize) -> bool {
        match self.kind(i) {
            Some(Kind::Punct) => !matches!(self.s(i), "{" | "}" | ";" | "@" | "!" | "~" | "++" | "--" | ")" | "]" | "#"),
            Some(Kind::Template) => true,
            Some(Kind::Ident) => matches!(self.s(i), "as" | "satisfies" | "instanceof" | "in" | "extends" | "is"),
            _ => false,
        }
    }

    /// The last token of an expression or statement from `i`: a `;` at depth 0 (included), a
    /// closing bracket that is not ours, an automatic semicolon at a line break, or a `,` when
    /// `comma` is set. `i` - 1 when the statement is empty.
    fn scan(&self, i: usize, comma: bool) -> usize {
        let mut j = i;
        while j < self.t.len() {
            if j > i && self.nl(j) && self.operand_end(j - 1) && !self.continues(j) {
                return j - 1;
            }
            match self.s(j) {
                ";" => return j,
                "," if comma => return j.wrapping_sub(1),
                ")" | "]" | "}" => return j.wrapping_sub(1),
                "(" | "[" | "{" => j = self.close(j),
                _ => {}
            }
            j += 1;
        }
        self.t.len().wrapping_sub(1)
    }

    /// The last token of a type starting at `i`. A `{` after a complete type ends it (a function
    /// body); with `arrow`, a `=>` at depth 0 ends it too (an arrow function's body).
    fn type_end(&self, i: usize, arrow: bool) -> usize {
        let (mut j, mut angle, mut expect) = (i, 0usize, true);
        let mut last = i.wrapping_sub(1);
        while j < self.t.len() {
            if angle == 0 && j > i && self.nl(j) && !expect && !self.continues(j) {
                break;
            }
            let word = self.s(j);
            match word {
                "(" | "[" => {
                    j = self.close(j);
                    expect = false;
                }
                "{" if expect || angle > 0 => {
                    j = self.close(j);
                    expect = false;
                }
                "{" => break,
                "<" => {
                    angle += 1;
                    expect = true;
                }
                ">" if angle == 0 => break,
                ">" => {
                    angle -= 1;
                    expect = false;
                }
                ";" | "}" | ")" | "]" => break,
                "," | "=" if angle == 0 => break,
                "=>" if angle == 0 && arrow => break,
                _ => {
                    expect = match self.kind(j) {
                        Some(Kind::Ident) => TYPE_PREFIX.contains(&word),
                        Some(Kind::Punct) => !matches!(word, ")" | "]" | "}" | ">"),
                        _ => false,
                    };
                }
            }
            last = j;
            j += 1;
        }
        last
    }

    fn skip_decorator(&self, i: usize) -> usize {
        let mut j = i + 1;
        if self.is(j, "(") {
            return self.close(j) + 1;
        }
        while self.ident(j) {
            j += 1;
            if self.is(j, ".") && self.ident(j + 1) {
                j += 1;
            } else {
                break;
            }
        }
        if self.is(j, "(") { self.close(j) + 1 } else { j }
    }

    /// Splits `[a, b)` at commas at depth 0 (brackets and generic angles), dropping empty parts.
    fn split(&self, a: usize, b: usize) -> Vec<(usize, usize)> {
        let (mut parts, mut start, mut angle, mut j) = (Vec::new(), a, 0usize, a);
        while j < b {
            match self.s(j) {
                "(" | "[" | "{" => j = self.close(j),
                "<" => angle += 1,
                ">" => angle = angle.saturating_sub(1),
                "," if angle == 0 => {
                    if j > start {
                        parts.push((start, j - 1));
                    }
                    start = j + 1;
                }
                _ => {}
            }
            j += 1;
        }
        if b > start {
            parts.push((start, b - 1));
        }
        parts
    }

    /// `formatParamsSignature` for the parameter list between the brackets at `open` and `close`.
    fn params(&self, open: usize, close: usize) -> String {
        let mut out = Vec::new();
        for (a, b) in self.split(open + 1, close) {
            let mut j = a;
            while self.is(j, "@") && j <= b {
                j = self.skip_decorator(j);
            }
            while j < b
                && self.ident(j)
                && ["public", "private", "protected", "readonly", "override"].contains(&self.s(j))
                && !matches!(self.s(j + 1), "?" | ":" | "=" | ",")
            {
                j += 1;
            }
            let dots = if self.is(j, "...") {
                j += 1;
                "..."
            } else {
                ""
            };
            let name_end = if matches!(self.s(j), "{" | "[") { self.close(j) } else { j };
            let name = self.text(j, name_end.min(b));
            let mut k = name_end + 1;
            let q = if k <= b && self.is(k, "?") {
                k += 1;
                "?"
            } else {
                ""
            };
            let ty = if k <= b && self.is(k, ":") {
                let end = self.type_end(k + 1, false).min(b);
                format!(": {}", self.text(k + 1, end))
            } else {
                String::new()
            };
            out.push(format!("{dots}{name}{q}{ty}"));
        }
        out.join(", ")
    }

    fn type_params(&self, open: usize) -> String {
        let close = self.angle_close(open);
        let parts: Vec<&str> = self.split(open + 1, close).into_iter().map(|(a, b)| self.text(a, b)).collect();
        format!("<{}>", parts.join(", "))
    }

    /// `extractLeadingDocSummary` for a node whose first token is `start`.
    fn doc(&self, start: usize) -> String {
        let full = if start == 0 { 0 } else { self.t[start - 1].end };
        doc_summary(&self.src[full..self.t[start].start])
    }

    fn push(
        &mut self,
        (name, qualified): (&str, String),
        kind: &'static str,
        signature: &str,
        (start, end): (usize, usize),
        exported: bool,
        doc: bool,
    ) {
        if name.trim().is_empty() {
            return;
        }
        let doc = if doc { self.doc(start) } else { String::new() };
        let end_pos = self.t.get(end).map_or(self.src.len(), |t| t.end);
        self.out.symbols.push(Symbol {
            name: name.to_string(),
            qualified_name: qualified,
            kind: kind.to_string(),
            signature: compact(signature, super::MAX_SIGNATURE_CHARS),
            start_line: self.line(self.t[start].start),
            end_line: self.line(end_pos),
            exported,
            doc_summary: doc,
        });
    }

    fn edge(&mut self, spec: usize, names: Vec<String>, kind: &'static str) {
        let value = unquote(self.s(spec));
        if !value.trim().is_empty() {
            self.out.edges.push(Edge { specifier: value.trim().to_string(), names, kind });
        }
    }

    // -----------------------------------------------------------------------------------------
    // Statements

    fn statements(&mut self, mut i: usize, end: usize, inner: bool) {
        while i < end {
            if self.is(i, ";") {
                i += 1;
                continue;
            }
            let next = self.statement(i, inner);
            i = next.max(i + 1);
        }
    }

    /// One statement from `s`; the index after it.
    fn statement(&mut self, s: usize, inner: bool) -> usize {
        let mut i = s;
        while self.is(i, "@") {
            i = self.skip_decorator(i);
        }
        let (mut exported, mut is_async, mut declare) = (false, false, false);
        loop {
            match self.s(i) {
                "export" if !inner && self.ident(i) => {
                    if matches!(self.s(i + 1), "{" | "*") || (self.is(i + 1, "type") && matches!(self.s(i + 2), "{" | "*")) {
                        return self.export_from(i);
                    }
                    if matches!(self.s(i + 1), "=" | "as" | "import") {
                        return self.scan(i, false) + 1;
                    }
                    exported = true;
                    i += 1;
                }
                "default" if exported => i += 1,
                "declare" if !inner && self.ident(i + 1) && !self.nl(i + 1) => {
                    declare = true;
                    i += 1;
                }
                "abstract" if self.is(i + 1, "class") => i += 1,
                "async" if self.is(i + 1, "function") && !self.nl(i + 1) => {
                    is_async = true;
                    i += 1;
                }
                _ => break,
            }
        }
        let word = if self.ident(i) { self.s(i).to_string() } else { String::new() };
        match word.as_str() {
            "function" => return self.function(s, i, exported, is_async),
            "class" => return self.class(s, i, exported),
            // Inside an IIFE only functions, classes and member assignments count.
            "const" | "var" | "let" if inner && (self.ident(i + 1) || matches!(self.s(i + 1), "{" | "[")) => {
                return self.scan(i, false).wrapping_add(1);
            }
            _ if inner => {}
            "import" if !matches!(self.s(i + 1), "(" | ".") && !exported => return self.import(i),
            "interface" if self.ident(i + 1) => return self.interface(s, i, exported),
            "type" if self.ident(i + 1) && matches!(self.s(i + 2), "=" | "<") => return self.type_alias(s, i, exported),
            "enum" => return self.enumeration(s, i, exported),
            "const" if self.is(i + 1, "enum") => return self.enumeration(s, i + 1, exported),
            "namespace" | "module" if self.ident(i + 1) && !self.nl(i + 1) => return self.namespace(s, i, exported),
            "global" if declare && self.is(i + 1, "{") => return self.namespace(s, i - 1, exported),
            "const" | "var" => return self.variables(s, i, exported),
            "let" if self.ident(i + 1) || matches!(self.s(i + 1), "{" | "[") => return self.variables(s, i, exported),
            _ => {}
        }
        let last = self.scan(i, false);
        if !exported && !declare && last != usize::MAX && last >= s {
            self.expression(s, last, inner);
        }
        last.wrapping_add(1)
    }

    /// A function at `i` (`async`? `function` `*`? name? or an arrow function).
    fn func_at(&self, i: usize, comma: bool) -> Option<Func> {
        let mut j = i;
        let mut is_async = false;
        if self.is(j, "async")
            && !self.nl(j + 1)
            && (matches!(self.s(j + 1), "function" | "(" | "<") || (self.ident(j + 1) && self.is(j + 2, "=>")))
        {
            is_async = true;
            j += 1;
        }
        if self.is(j, "function") {
            j += 1;
            if self.is(j, "*") {
                j += 1;
            }
            if self.ident(j) {
                j += 1;
            }
            if self.is(j, "<") {
                j = self.angle_close(j) + 1;
            }
            if !self.is(j, "(") {
                return None;
            }
            let close = self.close(j);
            let mut k = close + 1;
            let mut ret = None;
            if self.is(k, ":") {
                let end = self.type_end(k + 1, false);
                ret = Some((k + 1, end));
                k = end + 1;
            }
            if !self.is(k, "{") {
                return None;
            }
            return Some(Func { is_async, params: Some((j, close)), single_param: None, ret, end: self.close(k) });
        }
        let (params, single, mut k) = if self.ident(j) && self.is(j + 1, "=>") {
            (None, Some(j), j + 1)
        } else {
            if self.is(j, "<") {
                j = self.angle_close(j) + 1;
            }
            if !self.is(j, "(") {
                return None;
            }
            (Some((j, self.close(j))), None, self.close(j) + 1)
        };
        let mut ret = None;
        if self.is(k, ":") {
            let end = self.type_end(k + 1, true);
            ret = Some((k + 1, end));
            k = end + 1;
        }
        if !self.is(k, "=>") || self.nl(k) {
            return None;
        }
        let end = if self.is(k + 1, "{") {
            self.close(k + 1)
        } else {
            let end = self.scan(k + 1, comma);
            if self.is(end, ";") { end - 1 } else { end }
        };
        Some(Func { is_async, params, single_param: single, ret, end })
    }

    fn func_params(&self, f: &Func) -> String {
        match (f.params, f.single_param) {
            (Some((a, b)), _) => self.params(a, b),
            (None, Some(p)) => self.s(p).to_string(),
            _ => String::new(),
        }
    }

    fn ret(&self, ret: Option<(usize, usize)>) -> String {
        ret.map(|(a, b)| format!(": {}", self.text(a, b))).unwrap_or_default()
    }

    /// A function declaration: name, type parameters, parameters, return type, then a body or
    /// the end of an overload.
    fn function(&mut self, s: usize, i: usize, exported: bool, is_async: bool) -> usize {
        let mut j = i + 1;
        if self.is(j, "*") {
            j += 1;
        }
        let name = self.ident(j).then_some(j);
        if name.is_some() {
            j += 1;
        }
        let type_params = if self.is(j, "<") {
            let tp = self.type_params(j);
            j = self.angle_close(j) + 1;
            tp
        } else {
            String::new()
        };
        if !self.is(j, "(") {
            return self.scan(j, false).wrapping_add(1).max(j);
        }
        let close = self.close(j);
        let params = self.params(j, close);
        let mut k = close + 1;
        let mut ret = None;
        if self.is(k, ":") {
            let end = self.type_end(k + 1, false);
            ret = Some((k + 1, end));
            k = end + 1;
        }
        let end = if self.is(k, "{") {
            self.close(k)
        } else if self.is(k, ";") {
            k
        } else {
            k - 1
        };
        if let Some(name) = name {
            let name = self.s(name).to_string();
            let prefix = format!("{}{}function ", if exported { "export " } else { "" }, if is_async { "async " } else { "" });
            let sig = format!("{prefix}{name}{type_params}({params}){}", self.ret(ret));
            self.push((&name, name.clone()), "function", &sig, (s, end), exported, true);
        }
        end + 1
    }
}

/// `/^[A-Z][A-Z0-9_]{2,}$/`.
fn constant_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && name.len() >= 3
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The value of a string literal token (its quotes removed, simple escapes resolved).
fn unquote(token: &str) -> std::borrow::Cow<'_, str> {
    let inner = token.strip_prefix(['\'', '"']).and_then(|t| t.strip_suffix(['\'', '"'])).unwrap_or(token);
    if !inner.contains('\\') {
        return std::borrow::Cow::Borrowed(inner);
    }
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// `extractLeadingDocSummary` over the trivia before a node.
pub fn doc_summary(trivia: &str) -> String {
    if let Some(start) = trivia.find("/**")
        && let Some(len) = trivia[start + 3..].find("*/")
    {
        let body = &trivia[start + 3..start + 3 + len];
        let first = body
            .split('\n')
            .map(|line| {
                let line = line.strip_suffix('\r').unwrap_or(line);
                let rest = line.trim_start();
                let rest = rest.strip_prefix('*').map(|r| r.strip_prefix(char::is_whitespace).unwrap_or(r)).unwrap_or(line);
                rest.trim().to_string()
            })
            .find(|l| !l.is_empty() && !l.starts_with('@'));
        if let Some(first) = first {
            return compact(&first, 120);
        }
    }
    let last = trivia.split('\n').map(str::trim).rfind(|l| l.starts_with("//"));
    if let Some(last) = last {
        let text = last[2..].trim();
        if !text.is_empty() && !text.starts_with("eslint-") && !text.starts_with("@ts-") {
            return compact(text, 120);
        }
    }
    String::new()
}

#[path = "js_decl.rs"]
mod decl;

#[cfg(test)]
#[path = "js_tests.rs"]
mod tests;
