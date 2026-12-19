//! The syntax check of JavaScript and TypeScript deliveries: the `ts.createSourceFile` step of
//! `invalid` in readback.ts, which reports the first parse diagnostic as `:line:column`.
//!
//! The parser is oxc (pinned in Cargo.toml). It is held to the TypeScript parser's verdicts:
//! - JavaScript (`.js`, `.jsx`, `.mjs`, `.cjs`) may hold JSX, as in the TypeScript kernel. A file
//!   that fails as JavaScript is parsed again as TSX and only fails when that fails too: the
//!   TypeScript parser accepts type annotations in JavaScript files (they are reported later, by
//!   the checker). A Flow file (`@flow`) is not judged.
//! - Every file is a script or a module by its own content, and `return` at the top level is
//!   accepted: the TypeScript parser reports neither.
//! - Regular expression bodies are not parsed.
//! - The position is the one TypeScript gives where the two parsers differ in a way that moves
//!   it to another line: the end of an unterminated string or comment, the opening tag of an
//!   unclosed JSX element, the backslash of a bad escape.
//!
//! The message has no TypeScript error code. oxc also rejects some code the TypeScript parser
//! leaves to its checker (an assignment to a call, `const` without a value, a setter with a
//! default value): such code fails to run or to compile, so the check stays.
//!
//! A recursive parser needs stack in proportion to the nesting of the text (about 1.5 KiB per
//! level at most, measured on oxc 0.126 release builds). The parse runs on its own thread with a
//! fixed stack, and a text longer than [`MAX_BYTES`] is not checked, so no text can exhaust it.

use oxc_allocator::Allocator;
use oxc_diagnostics::Severity;
use oxc_parser::{ParseOptions, Parser};
use oxc_span::SourceType;

/// The longest text that is checked, in bytes: every nesting level costs at least one byte.
pub const MAX_BYTES: usize = 192 * 1024;
const STACK_BYTES: usize = 512 * 1024 * 1024;

/// Whether `name` is a JavaScript or TypeScript file (`/\.[cm]?[jt]sx?$/i`).
pub fn is_code(name: &str) -> bool {
    matches!(extension(name).as_str(), "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts")
}

fn extension(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default()
}

/// `:line:column 语法错误，请核对该位置的字符、转义与括号` for the first syntax error of a JavaScript
/// or TypeScript file; `None` for a clean file, another kind of file, or a text too long to check.
pub fn check(name: &str, text: &str) -> Option<String> {
    if !is_code(name) || text.len() > MAX_BYTES {
        return None;
    }
    let (name, text) = (name.to_string(), text.to_string());
    let worker = std::thread::Builder::new().name("js-syntax".into()).stack_size(STACK_BYTES).spawn(move || {
        let offset = first_error(&name, &text)?;
        let (line, column) = line_column(&text, offset);
        Some(format!(":{line}:{column} 语法错误，请核对该位置的字符、转义与括号"))
    });
    worker.ok()?.join().ok().flatten()
}

/// One error oxc reported: its message and the spans of its labels (byte offset, length).
struct Found {
    message: String,
    labels: Vec<(usize, usize)>,
}

fn parse(text: &str, source_type: SourceType) -> Vec<Found> {
    let allocator = Allocator::default();
    // Built without the `regular_expression` feature: regular expression bodies are not parsed.
    let options = ParseOptions { allow_return_outside_function: true, ..ParseOptions::default() };
    let parsed = Parser::new(&allocator, text, source_type).with_options(options).parse();
    parsed
        .errors
        .iter()
        .filter(|e| e.severity == Severity::Error)
        .map(|e| Found { message: e.message.to_string(), labels: e.labels.iter().flatten().map(|l| (l.offset(), l.len())).collect() })
        .collect()
}

/// The byte offset of the first error, as the TypeScript parser would place it.
fn first_error(name: &str, text: &str) -> Option<usize> {
    let ext = extension(name);
    let errors = match ext.as_str() {
        "js" | "jsx" | "mjs" | "cjs" => {
            let errors = parse(text, SourceType::jsx().with_unambiguous(true));
            if errors.is_empty() || errors.iter().any(|e| e.message == "Flow is not supported") {
                return None;
            }
            if parse(text, SourceType::tsx().with_unambiguous(true)).is_empty() {
                return None;
            }
            errors
        }
        "ts" | "mts" | "cts" | "tsx" => {
            let base = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
            let declaration = base.ends_with(".d.ts") || base.ends_with(".d.mts") || base.ends_with(".d.cts");
            let source_type = if ext == "tsx" { SourceType::tsx() } else { SourceType::ts() };
            parse(text, source_type.with_typescript_definition(declaration).with_unambiguous(true))
        }
        _ => return None,
    };
    errors.iter().map(|e| position(text, e)).min()
}

fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn position(text: &str, error: &Found) -> usize {
    let Some(&(start, len)) = error.labels.first() else { return 0 };
    let start = start.min(text.len());
    match error.message.as_str() {
        // TypeScript points past the text: at the line break that ends the literal, or at the end.
        "Unterminated string" | "Unterminated multiline comment" => {
            let mut end = (start + len).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            match text[..end].chars().next_back() {
                Some(c) if is_line_break(c) && end > start => end - c.len_utf8(),
                _ => end,
            }
        }
        // TypeScript names the element that is not closed, oxc the closing tag that does not match.
        m if m.starts_with("Expected corresponding JSX closing tag") => error.labels.last().map_or(start, |l| l.0.min(text.len())),
        "Invalid Unicode escape sequence" if start > 0 && text.as_bytes()[start - 1] == b'\\' => start - 1,
        _ => start,
    }
}

/// `getLineAndCharacterOfPosition`, one-based: lines end at `\r\n`, `\n`, `\r`, U+2028 and U+2029,
/// and columns count UTF-16 code units.
pub fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let (mut line, mut line_start) = (1, 0);
    for (i, c) in text[..offset].char_indices() {
        // `\r\n` ends one line, at the `\n`; an offset between the two is still on that line.
        if c == '\r' && text.as_bytes().get(i + 1) == Some(&b'\n') {
            continue;
        }
        if is_line_break(c) {
            line += 1;
            line_start = i + c.len_utf8();
        }
    }
    (line, text[line_start..offset].encode_utf16().count() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Code the TypeScript parser (5.9) takes without a parse diagnostic.
    const VALID: &[(&str, &str)] = &[
        ("a.jsx", r#"const App = () => <div className="x">Don't stop "quoted" text</div>;"#),
        (
            "b.tsx",
            "export function List<T,>({ items }: { items: T[] }) {\n  return <ul>{items.map((i, n) => <li key={n}>{String(i)}</li>)}</ul>;\n}",
        ),
        (
            "c.tsx",
            "declare const rest: object;\nconst Foo = (p: object) => null;\nconst x = <>{/* comment */}<Foo bar={{ a: 1 }} {...rest} /></>;",
        ),
        ("d.js", "export default () => <p>it's {1 + 2} &gt; 2</p>;"),
        ("e.js", "const r = /[/'\"`]+/g;\nconst s = 'a/b'.split(/\\//);"),
        ("f.js", "function f(x) {\n  return /^\\d+$/.test(x) ? x : typeof x;\n}"),
        ("g.js", "const a = 10 / 2 / 5;\nconst b = (a) / 2;\nconst c = [1][0] / 1;"),
        ("h.js", "let s = '';\nif (/x/.test(s)) s = s.replace(/x/g, '/');"),
        ("i.js", "const t = `a ${`b ${`c ${1 + 1}`}`} d`;"),
        ("j.js", "const t = `${ {a: 1}.a } and ${ (() => { return '}'; })() }`;"),
        ("k.js", "const p = String.raw`C:\\path\\n${'x'}`;"),
        ("l.ts", "function id<T extends { a: string }>(x: T): T { return x; }\nconst y = id<{ a: string }>({ a: '1' });"),
        ("m.ts", "type Tpl = `prefix-${string}`;\nconst v: Tpl = 'prefix-a';"),
        ("n.ts", "enum E { A = 1, B = A << 2 }\ndeclare module 'm' {\n  export const x: number;\n}"),
        ("o.ts", "const n = <number>(<unknown>'1');"),
        ("p.ts", "const cfg = { a: 1 } satisfies Record<string, number>;\nconst z = cfg as unknown as string;"),
        (
            "q.ts",
            "declare const Component: any, Input: any;\n@Component({})\nclass A {\n  @Input() name!: string;\n  #priv = 1;\n  static {}\n}",
        ),
        ("r.js", "let a, c, d, e, x, y, z;\nconst v = a?.b?.[c]?.(d) ?? e;\nx ||= 1; y &&= 2; z ??= 3;"),
        ("s.js", "const big = 1_000_000n;\nconst hex = 0xFF_FF;\nconst f = .5e-3;"),
        ("t.js", "const 名字 = '你好\\u{1F600}😀';\nconst ŝ = \"λ\";"),
        ("u.mjs", "#!/usr/bin/env node\nconsole.log(1);"),
        ("v.js", "// don't 'break' \"this\"\n/* it's ` fine */ const q = 1;"),
        ("w.jsx", "const e = <a title=\"line1\nline2\" href='x'>&amp; &copy;</a>;"),
        ("x.js", "const re = /[\\]/'\"]/;\nconst re2 = /a\\/b/i;"),
        ("y.js", "async function* g(other, y) {\n  yield* other();\n  for await (const x of y) await x;\n}"),
        ("z.js", "class C {\n  get x() { return 1; }\n  set x(v) {}\n  #m() {}\n  static #s = 2;\n}"),
        ("aa.js", "const o = { a: 1 };\nconst d = o.a / 2 / (3);"),
        ("ab.js", "function f() {}\n/abc/.test('abc');"),
        ("ac.js", "if (true) /a/.exec('a');"),
        ("ad.js", "const s = 'line1 \\\nline2';"),
        ("ae.cjs", "module.exports = 1;\nif (process.env.X) return;"),
        (
            "af.ts",
            "abstract class S { abstract f(): void; }\nfunction o(a: string): void;\nfunction o(a: number): void;\nfunction o(a: any) {}",
        ),
        ("ag.tsx", "declare function Select<T>(p: { value: T }): null;\nconst s = <Select<string> value=\"a\" />;"),
        ("ah.jsx", "const c = <div>{cond ? <span>{'}'}</span> : null}{list.map(x => (<i key={x}>{x}</i>))}</div>;"),
        ("ai.mjs", "import data from './d.json' with { type: 'json' };\nexport { data };"),
        ("aj.js", "outer: for (let i = 0, j = 10; i < j; i++, j--) {\n  if (i) continue outer;\n}"),
        ("ak.js", "const r = /\\p{L}+/gu;\nconst s = /a.b/s;"),
        ("al.js", "const x = (1 + 2) / 3 / (4);"),
        ("am.ts", "type F<T> = T extends `${infer H}.${infer R}` ? [H, ...F<R>] : [T];"),
        ("an.jsx", "const p = <p>Path: C:/dir/file \"x\" isn't // a comment</p>;"),
        ("ao.ts", "const f = <T,>(x: T) => x;\nconst g = async <T>(x: T): Promise<T> => x;"),
        ("ap.js", "const s = \"a\u{2028}b\";"),
        ("aq.js", "const a = 1;\r\nconst b = `x\r\ny`;\r\n"),
        ("ar.ts", "interface I { (x: number): string; new (x: string): I; readonly [k: string]: unknown }\nexport type { I };"),
        ("as.js", "function f(x: number): string { return String(x); }"),
        ("at.tsx", "const y = <T,>(v: T) => <b>{String(v)}</b>;\nexport default y;"),
        ("au.mts", "export const s = 1 as const;\nexport default await Promise.resolve(s);"),
        ("av.js", "var a = 1, b = 2, g = 3;\nvar c = a / b / g, d = a++ / 2;"),
        ("aw.js", "```js\nconst a = 1;\n```"),
        ("ax.d.ts", "export declare function f(): void;\nexport const x: number;"),
        ("ay.JS", "export const upper = <i>{1}</i>;"),
        ("az.js", "var o = {};\nwith (o) { }"),
    ];

    /// Broken code and the line the TypeScript parser (5.9) reports.
    const BROKEN: &[(&str, &str, usize)] = &[
        ("a.cjs", "const a = 1;\\nconst b = 2;\\nmodule.exports = { a, b };", 1),
        ("b.js", "const s = 'abc;\nconst t = 1;", 1),
        ("c.js", "const x = 1;\nconst t = `abc ${x};", 2),
        ("d.js", "const y = 1;\n/* never closed\nconst x = 1;", 3),
        ("e.js", "function f() {\n  return 1;\n", 3),
        ("f.js", "const x = (1 + 2));", 1),
        ("g.js", "const a = [1, 2);", 1),
        ("h.js", "const a = 1;\n\u{1}", 2),
        ("i.tsx", "const x = <div><span></div>;", 1),
        ("j.ts", "const x: = 1;", 1),
        ("k.js", "const r = /abc;\nconst y = 1;", 1),
        ("l.mjs", "export default {\n  a: 1,\n", 3),
        ("n.js", "const class = 1;", 1),
        ("o.ts", "function f(x: number) {\n  return x +;\n}", 2),
        ("p.js", "const s = \"abc';", 1),
        ("q.jsx", "const a = <div>\n  <p>text\n</div>;", 2),
        ("r.ts", "const a = 1;\nconst b = 2 \\ 3;", 2),
        ("s.js", "const obj = { a: 1, b: 2;\n", 1),
        ("t.ts", "const t = 'a\\'b;\nexport {};", 1),
        ("u.ts", "type T = { a: string;\nexport {};", 2),
        ("v.mts", "export const s = 1 as const\nexport default (s;", 2),
        ("w.js", "const s = 'a';\r\nconst t = 'b;\r\nconst u = 1;", 2),
    ];

    #[test]
    fn valid_code_passes() {
        assert!(VALID.len() >= 50);
        for (name, code) in VALID {
            assert_eq!(check(name, code), None, "{name}: {code}");
        }
    }

    #[test]
    fn broken_code_fails_on_the_line_typescript_reports() {
        for (name, code, line) in BROKEN {
            let found = check(name, code).unwrap_or_else(|| panic!("{name} passed: {code}"));
            assert!(found.starts_with(&format!(":{line}:")), "{name}: {found}");
            assert!(found.ends_with(" 语法错误，请核对该位置的字符、转义与括号"), "{found}");
        }
    }

    #[test]
    fn columns_follow_the_typescript_parser() {
        // (file, code, TypeScript's line and column)
        for (name, code, at) in [
            ("a.cjs", "const a = 1;\\nconst b = 2;", ":1:13 "),
            ("b.js", "const s = 'abc;\nconst t = 1;", ":1:16 "),
            ("p.js", "const s = \"abc';", ":1:17 "),
            ("c.js", "const x = 1;\nconst t = `abc ${x};", ":2:21 "),
            ("d.js", "const y = 1;\n/* never closed\nconst x = 1;", ":3:13 "),
            ("i.tsx", "const x = <div><span></div>;", ":1:17 "),
            ("j.ts", "const x: = 1;", ":1:10 "),
            ("t.js", "const 名 = '😀';\nconst b = (1;", ":2:13 "),
        ] {
            let found = check(name, code).unwrap();
            assert!(found.starts_with(at), "{name}: {found}");
        }
    }

    #[test]
    fn only_code_files_within_the_size_limit_are_checked() {
        for name in ["a.json", "a.md", "a.txt", "a.jsonc", "a.js.map", "Makefile"] {
            assert!(!is_code(name), "{name}");
            assert_eq!(check(name, "const ("), None);
        }
        for name in ["a.js", "a.JSX", "dir/a.mjs", "a.cjs", "a.ts", "a.tsx", "a.mts", "a.cts", "a.d.ts"] {
            assert!(is_code(name), "{name}");
        }
        let long = format!("const a = (;\n{}", "// padding\n".repeat(MAX_BYTES / 11 + 1));
        assert!(long.len() > MAX_BYTES);
        assert_eq!(check("big.js", &long), None);
        let fits = &long[..MAX_BYTES];
        assert!(check("fits.js", fits).is_some());
    }

    #[test]
    fn deep_nesting_within_the_limit_does_not_exhaust_the_stack() {
        for code in [format!("x = {}1{};", "(".repeat(3000), ")".repeat(3000)), format!("x = {}", "[".repeat(3000))] {
            let _ = check("deep.js", &code);
        }
        assert!(check("open.js", &format!("x = {}", "[".repeat(3000))).is_some());
    }

    #[test]
    fn a_flow_file_is_not_judged() {
        assert_eq!(check("f.js", "// @flow\nfunction f(a?: number = 1, b: *) {}"), None);
    }

    #[test]
    fn lines_and_columns_count_like_typescript() {
        assert_eq!(line_column("a\r\nb", 3), (2, 1));
        assert_eq!(line_column("a\rb\nc\u{2028}d", 8), (4, 1));
        assert_eq!(line_column("😀x", 4), (1, 3));
        assert_eq!(line_column("ab", 9), (1, 3));
        assert_eq!(line_column("a\r\nb", 2), (1, 3));
    }
}
