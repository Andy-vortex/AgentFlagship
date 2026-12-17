//! A small lexer for TypeScript and JavaScript source, enough to find top-level declarations:
//! identifiers, punctuation, string, template, number and regular expression literals, with the
//! comments left out and a flag for a line break before each token. `>` and `<` are always single
//! tokens (as the TypeScript scanner first reads them), so generic brackets can be counted.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ident,
    Punct,
    Str,
    Template,
    Num,
    Regex,
}

#[derive(Debug, Clone, Copy)]
pub struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
    /// A line break sits between the previous token and this one.
    pub nl_before: bool,
}

/// Keywords after which a `/` starts a regular expression rather than a division.
const REGEX_AFTER: [&str; 17] = [
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
    "extends",
    "=>",
    "export",
];

const COMBINED: [&str; 24] = [
    "...", "===", "!==", "**=", "&&=", "||=", "??=", "=>", "==", "!=", "?.", "??", "&&", "||", "++", "--", "**", "+=", "-=", "*=", "%=",
    "&=", "|=", "^=",
];

fn ident_start(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphabetic() || c == '\\'
}

fn ident_part(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphanumeric() || c == '\u{200c}' || c == '\u{200d}'
}

pub fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    tokens: Vec<Token>,
    nl: bool,
    /// JSX elements are read as one string-like token (`.tsx` and JavaScript files).
    jsx: bool,
}

impl Lexer<'_> {
    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }
    fn peek_at(&self, offset: usize) -> Option<char> {
        self.src[self.pos..].chars().nth(offset)
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }
    fn text(&self, t: &Token) -> &str {
        &self.src[t.start..t.end]
    }

    fn regex_allowed(&self) -> bool {
        let Some(prev) = self.tokens.last() else { return true };
        match prev.kind {
            Kind::Num | Kind::Str | Kind::Template | Kind::Regex => false,
            Kind::Ident => REGEX_AFTER.contains(&self.text(prev)),
            Kind::Punct => !matches!(self.text(prev), ")" | "]" | "++" | "--"),
        }
    }

    fn push(&mut self, kind: Kind, start: usize) {
        self.tokens.push(Token { kind, start, end: self.pos, nl_before: self.nl });
        self.nl = false;
    }

    /// Skips whitespace and comments; false at the end of input.
    fn trivia(&mut self) -> bool {
        while let Some(c) = self.peek() {
            if is_line_break(c) {
                self.nl = true;
                self.bump();
            } else if c.is_whitespace() || c == '\u{feff}' {
                self.bump();
            } else if c == '/' && self.peek_at(1) == Some('/') {
                while self.peek().is_some_and(|c| !is_line_break(c)) {
                    self.bump();
                }
            } else if c == '/' && self.peek_at(1) == Some('*') {
                self.pos += 2;
                match self.src[self.pos..].find("*/") {
                    Some(end) => {
                        if self.src[self.pos..self.pos + end].chars().any(is_line_break) {
                            self.nl = true;
                        }
                        self.pos += end + 2;
                    }
                    None => self.pos = self.src.len(),
                }
            } else {
                return true;
            }
        }
        false
    }

    fn string(&mut self, quote: char) {
        self.bump();
        while let Some(c) = self.bump() {
            if c == '\\' {
                self.bump();
            } else if c == quote || is_line_break(c) {
                break;
            }
        }
    }

    /// A template literal, with its `${ ... }` parts skipped as nested source.
    fn template(&mut self) {
        self.bump();
        while let Some(c) = self.bump() {
            match c {
                '\\' => {
                    self.bump();
                }
                '`' => return,
                '$' if self.peek() == Some('{') => {
                    self.bump();
                    self.substitution();
                }
                _ => {}
            }
        }
    }

    /// A `${...}` substitution: strings, templates, comments and regular expressions inside it
    /// are skipped whole, so their braces do not count. A `/` starts a regular expression after
    /// an operator or opening bracket (or at the start).
    fn substitution(&mut self) {
        let mut depth = 1usize;
        let mut last: Option<char> = None;
        while let Some(c) = self.peek() {
            if !c.is_whitespace() && !(c == '/' && matches!(self.peek_at(1), Some('/' | '*'))) {
                let operand_end = last.is_some_and(|l| l.is_alphanumeric() || matches!(l, ')' | ']' | '_' | '$' | '\'' | '"' | '`'));
                if self.jsx && c == '<' && !operand_end && self.peek_at(1).is_some_and(|n| ident_start(n) || n == '>') && self.jsx_element()
                {
                    last = Some('"');
                    continue;
                }
                if c == '/' && !operand_end {
                    if !self.regex() {
                        self.bump();
                    }
                    last = Some('"');
                    continue;
                }
                last = Some(c);
            }
            match c {
                '\'' | '"' => self.string(c),
                '`' => self.template(),
                '/' if self.peek_at(1) == Some('/') || self.peek_at(1) == Some('*') => {
                    let nl = self.nl;
                    self.trivia();
                    self.nl = nl;
                }
                '{' => {
                    depth += 1;
                    self.bump();
                }
                '}' => {
                    self.bump();
                    depth -= 1;
                    if depth == 0 {
                        return;
                    }
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// A regular expression literal; false (and nothing consumed) when the line ends first.
    fn regex(&mut self) -> bool {
        let start = self.pos;
        self.bump();
        let mut class = false;
        loop {
            match self.bump() {
                None => break,
                Some(c) if is_line_break(c) => break,
                Some('\\') => {
                    self.bump();
                }
                Some('[') => class = true,
                Some(']') => class = false,
                Some('/') if !class => {
                    while self.peek().is_some_and(ident_part) {
                        self.bump();
                    }
                    return true;
                }
                Some(_) => {}
            }
        }
        self.pos = start;
        false
    }

    /// A JSX element or fragment from its `<`, with attribute and child expressions skipped
    /// whole; false (and nothing read) when it does not close, such as a generic `<T,>`.
    fn jsx_element(&mut self) -> bool {
        let start = self.pos;
        self.bump();
        while self.peek().is_some_and(|c| ident_part(c) || matches!(c, '.' | ':' | '-')) {
            self.bump();
        }
        loop {
            while self.peek().is_some_and(char::is_whitespace) {
                self.bump();
            }
            match self.peek() {
                Some('/') if self.peek_at(1) == Some('>') => {
                    self.pos += 2;
                    return true;
                }
                Some('>') => {
                    self.bump();
                    break;
                }
                Some('{') => {
                    self.bump();
                    self.substitution();
                }
                Some(q @ ('"' | '\'')) => self.string(q),
                Some('=') => {
                    self.bump();
                }
                Some(c) if ident_start(c) => {
                    while self.peek().is_some_and(|c| ident_part(c) || matches!(c, '-' | ':')) {
                        self.bump();
                    }
                }
                _ => {
                    self.pos = start;
                    return false;
                }
            }
        }
        loop {
            match self.peek() {
                None => {
                    self.pos = start;
                    return false;
                }
                Some('{') => {
                    self.bump();
                    self.substitution();
                }
                Some('<') if self.peek_at(1) == Some('/') => {
                    while let Some(c) = self.bump() {
                        if c == '>' {
                            return true;
                        }
                    }
                    self.pos = start;
                    return false;
                }
                Some('<') => {
                    if !self.jsx_element() {
                        self.bump();
                    }
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    fn run(mut self) -> Vec<Token> {
        if self.src.starts_with("#!") {
            while self.peek().is_some_and(|c| !is_line_break(c)) {
                self.bump();
            }
        }
        while self.trivia() {
            let start = self.pos;
            let c = self.peek().unwrap_or_default();
            if ident_start(c) || (c == '#' && self.peek_at(1).is_some_and(ident_start)) {
                self.bump();
                while let Some(c) = self.peek() {
                    if ident_part(c) {
                        self.bump();
                    } else if c == '\\' {
                        self.bump();
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.push(Kind::Ident, start);
            } else if c.is_ascii_digit() || (c == '.' && self.peek_at(1).is_some_and(|d| d.is_ascii_digit())) {
                self.bump();
                while let Some(c) = self.peek() {
                    let exponent = matches!(c, '+' | '-')
                        && matches!(self.src[..self.pos].chars().last(), Some('e' | 'E'))
                        && !self.src[start..self.pos].starts_with("0x");
                    if c.is_ascii_alphanumeric() || c == '_' || c == '.' || exponent {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.push(Kind::Num, start);
            } else if c == '\'' || c == '"' {
                self.string(c);
                self.push(Kind::Str, start);
            } else if c == '`' {
                self.template();
                self.push(Kind::Template, start);
            } else if c == '/' && self.regex_allowed() && self.regex() {
                self.push(Kind::Regex, start);
            } else if self.jsx
                && c == '<'
                && self.regex_allowed()
                && self.peek_at(1).is_some_and(|n| ident_start(n) || n == '>')
                && self.jsx_element()
            {
                self.push(Kind::Str, start);
            } else {
                let rest = &self.src[self.pos..];
                let combined = COMBINED
                    .iter()
                    .find(|op| rest.starts_with(**op) && !(**op == "?." && rest[2..].starts_with(|d: char| d.is_ascii_digit())));
                match combined {
                    Some(op) => self.pos += op.len(),
                    None => {
                        self.bump();
                    }
                }
                self.push(Kind::Punct, start);
            }
        }
        self.tokens
    }
}

pub fn tokenize(src: &str, jsx: bool) -> Vec<Token> {
    Lexer { src, pos: 0, tokens: Vec::new(), nl: false, jsx }.run()
}

/// Start offsets of every line, with `\r\n`, `\n`, `\r`, U+2028 and U+2029 as breaks.
pub fn line_starts(src: &str) -> Vec<usize> {
    let mut starts = vec![0];
    let mut chars = src.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\r' && chars.peek().is_some_and(|(_, n)| *n == '\n') {
            continue;
        }
        if is_line_break(c) {
            starts.push(i + c.len_utf8());
        }
    }
    starts
}

/// 1-based line of a byte offset.
pub fn line_of(starts: &[usize], pos: usize) -> usize {
    starts.partition_point(|s| *s <= pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(src: &str) -> Vec<String> {
        tokenize(src, false).iter().map(|t| src[t.start..t.end].to_string()).collect()
    }

    #[test]
    fn comments_strings_templates_and_regexes_are_single_tokens() {
        assert_eq!(texts("a /* } */ // {\n'x}' `a${ {b:`c`} }d`; /re}/g.x"), ["a", "'x}'", "`a${ {b:`c`} }d`", ";", "/re}/g", ".", "x"]);
        assert_eq!(texts("x = a / b / c"), ["x", "=", "a", "/", "b", "/", "c"]);
        assert_eq!(texts("Array<Array<T>>= =>"), ["Array", "<", "Array", "<", "T", ">", ">", "=", "=>"]);
        assert_eq!(texts("a?.b ?? c?.5:1"), ["a", "?.", "b", "??", "c", "?", ".5", ":", "1"]);
        assert_eq!(texts("#!/usr/bin/env node\n#priv 1e-5 0x1E-1"), ["#priv", "1e-5", "0x1E", "-", "1"]);
    }

    #[test]
    fn line_breaks_are_flagged_and_counted() {
        let src = "a\r\nb /*\n*/ c\rd\u{2028}e";
        let toks = tokenize(src, false);
        let flags: Vec<bool> = toks.iter().map(|t| t.nl_before).collect();
        assert_eq!(flags, [false, true, true, true, true]);
        let starts = line_starts(src);
        assert_eq!(toks.iter().map(|t| line_of(&starts, t.start)).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
    }
}
