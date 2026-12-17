//! Expected values were produced by the TypeScript indexer (the TypeScript compiler API) on the
//! same sources, so these tests pin the two kernels to one answer.

use super::*;

fn rows(src: &str, jsx: bool) -> (Vec<String>, Vec<String>) {
    let parsed = parse(src, jsx);
    let symbols = parsed
        .symbols
        .iter()
        .map(|s| {
            format!(
                "{}|{}|{}|{}|{}-{}|{}|{}",
                s.name, s.qualified_name, s.kind, s.signature, s.start_line, s.end_line, s.exported, s.doc_summary
            )
        })
        .collect();
    let edges = parsed.edges.iter().map(|e| format!("{}|{}|{}", e.specifier, e.names.join(","), e.kind)).collect();
    (symbols, edges)
}

#[test]
fn typescript_declarations() {
    let src = r#"import fs, { readFileSync as rf } from 'node:fs';
import * as path from 'node:path';
export { x } from './x.js';
export * from './y';
const lib = require('./lib');

/** Builds the thing. More text. */
export async function build<T>(input: T, opts?: { force?: boolean }): Promise<Record<string, T>> {
  const re = `${input}`.replace(/[}{]/g, '"');
  return {};
}

// Keeps state.
export class Store extends Base<string> implements Api {
  private count = 0;
  constructor(private readonly db: Db) { super(); }
  get size(): number { return this.count; }
  async load(id: string): Promise<void> {}
}

export interface Options { a: string; b?: number; c(): void }
export type Pair<A> = [A, A];
export enum Color { Red, Green }
export const ROUTES = (k: Kernel): Record<string, string> => ({ a: '/a' });
const MAX_SIZE = 10, other = 2;
let Thing = function (T) { T.a = 1; return T; }({});
"#;
    let (symbols, edges) = rows(src, false);
    assert_eq!(
        symbols,
        vec![
            "build|build|function|export async function build<T>(input: T, opts?: { force?: boolean }): Promise<Record<string, T>>|8-11|true|Builds the thing. More text.",
            "Store|Store|class|export class Store extends Base<string> implements Api|14-19|true|Keeps state.",
            "constructor|Store.constructor|method|Store.constructor(db: Db)|16-16|true|",
            "size|Store.size|method|get Store.size(): number|17-17|true|",
            "load|Store.load|method|async Store.load(id: string): Promise<void>|18-18|true|",
            "Options|Options|interface|export interface Options { a, b, c }|21-21|true|",
            "Pair|Pair|type|export type Pair = [A, A]|22-22|true|",
            "Color|Color|enum|export enum Color { Red, Green }|23-23|true|",
            "ROUTES|ROUTES|function|export const ROUTES = (k: Kernel): Record<string, string> => ...|24-24|true|",
            "MAX_SIZE|MAX_SIZE|const|const MAX_SIZE = 10|25-25|false|"
        ]
    );
    assert_eq!(
        edges,
        vec!["node:fs|fs,rf|import", "node:path|*|import", "./x.js|x|reexport", "./y|*|reexport", "./lib|lib|require"] as Vec<&str>
    );
}

#[test]
fn jsx_elements_are_skipped_whole() {
    let src = r#"export function Card({ item }: { item: Item }) {
  return <div className="card">It's {item.name} / {item.on ? <b>on</b> : 'off'}</div>;
}
export const List = () => (
  <>
    {rows.map((r) => <Card key={r.id} item={r} />)}
  </>
);
function helper(x: number) { return x < 2; }
"#;
    let (symbols, edges) = rows(src, true);
    assert_eq!(
        symbols,
        vec![
            "Card|Card|function|export function Card({ item }: { item: Item })|1-3|true|",
            "List|List|function|export const List = () => ...|4-8|true|",
            "helper|helper|function|function helper(x: number)|9-9|false|"
        ]
    );
    assert_eq!(edges, vec![] as Vec<&str>);
}

#[test]
fn iife_bodies_and_member_assignments() {
    let src = r#"(function () {
  const clamp = (v) => v;
  function inner(a) { return a; }
  Scene.prototype.render = function (dt) { return dt; };
})();
module.exports.go = function go(a, b) {};
"#;
    let (symbols, edges) = rows(src, true);
    assert_eq!(
        symbols,
        vec![
            "inner|inner|function|function inner(a)|3-3|false|",
            "render|Scene.render|method|Scene.render(dt)|4-4|false|",
            "go|module.exports.go|method|module.exports.go(a, b)|6-6|false|"
        ]
    );
    assert_eq!(edges, vec![] as Vec<&str>);
}
