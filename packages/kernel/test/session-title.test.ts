import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { checkSessionTitle, sessionTitleOf, trimSessionTitle } from '../src/session-title.js';

// One table for both kernels: the Rust kernel's test reads the same file (include_str!).
const CASES = fileURLToPath(new URL('../../../crates/kernel/src/repo/session_title_cases.json', import.meta.url));
type Case = { name: string; input: string; title?: string; error?: string };

describe('session title rule', () => {
  it('follows the cases shared with the Rust kernel', () => {
    const cases = JSON.parse(readFileSync(CASES, 'utf8')) as Case[];
    assert.ok(cases.length >= 30);
    for (const c of cases) {
      const expected = c.title !== undefined ? { ok: true, title: c.title } : { ok: false, error: c.error };
      assert.deepEqual(checkSessionTitle(c.input), expected, c.name);
    }
  });

  it('trims exactly what String.prototype.trim trims', () => {
    for (let c = 0; c <= 0x10ffff; c++) {
      if (c >= 0xd800 && c <= 0xdfff) continue;
      const padded = String.fromCodePoint(c) + 'x' + String.fromCodePoint(c);
      assert.equal(trimSessionTitle(padded), padded.trim(), `U+${c.toString(16).toUpperCase()}`);
    }
    assert.equal(trimSessionTitle('\uFEFFx\uFEFF'), 'x');
    assert.equal(trimSessionTitle('\u0085x\u0085'), '\u0085x\u0085');
    assert.equal(trimSessionTitle('\u180Ex'), '\u180Ex');
  });

  it('reads the title of a request body', () => {
    assert.deepEqual(sessionTitleOf(undefined, false), { ok: true, title: undefined });
    assert.deepEqual(sessionTitleOf(null, true), { ok: true, title: undefined });
    assert.deepEqual(sessionTitleOf(5, false), { ok: false, error: '会话参数无效' });
    // On create, a title that trims to nothing is the default title; on update it is refused.
    assert.deepEqual(sessionTitleOf('  ', true), { ok: true, title: undefined });
    assert.deepEqual(sessionTitleOf('', true), { ok: true, title: undefined });
    assert.deepEqual(sessionTitleOf('  ', false), { ok: false, error: '会话标题不能为空' });
    assert.deepEqual(sessionTitleOf(' 新 ', true), { ok: true, title: '新' });
    assert.deepEqual(sessionTitleOf('a\nb', true), { ok: false, error: '会话标题不能包含换行、制表符等控制字符' });
  });
});
