import assert from 'node:assert/strict';
import test from 'node:test';
import { invisibleCommandCharacters, revealInvisibleCommandCharacters } from '../src/index.js';

// Characters that change what is shown without changing what runs (or the reverse).
const HIDDEN = ['\u202E', '\u2066', '\u2069', '\u200B', '\u200D', '\uFEFF', '\u00AD', '\u0000', '\u001B', '\r', '\n',
  '\u0085', '\u00A0', '\u2028', '\u3000', '\uDB40\uDC01', '\uD800', '\u070F', '\u2800', '\uD80D\uDC30', '\uD834\uDD59'];

test('invisible characters are found and shown as escapes; ordinary text is left alone', () => {
  assert.deepEqual(invisibleCommandCharacters('node check.cjs\t--flag "引号" é ✓ 😀'), []);
  assert.equal(revealInvisibleCommandCharacters('node check.cjs\t✓'), 'node check.cjs\t✓');
  assert.deepEqual(invisibleCommandCharacters('echo safe\u202E\u2066 && rm -rf x\u2069\u202E'), ['\\u202E', '\\u2066', '\\u2069']);
  assert.equal(revealInvisibleCommandCharacters('a\u202Eb\u200Bc\uDB40\uDC01d'), 'a\\u202Eb\\u200Bc\\u{E0001}d');
  for (const ch of HIDDEN) assert.equal(invisibleCommandCharacters(`x${ch}y`).length, 1, JSON.stringify(ch));
});
