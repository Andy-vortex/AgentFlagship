// The reader of the stubs' logs (src/json-lines.mjs), on logs that are still being written.
import assert from 'node:assert/strict';
import { appendFileSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it, type TestContext } from 'node:test';
import { completeLines, readCompleteLines, readJsonLines } from '../src/json-lines.mjs';

function logFile(t: TestContext): string {
  const root = mkdtempSync(path.join(os.tmpdir(), 'af-json-lines-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return path.join(root, 'stub-calls.log');
}

describe('a JSON lines log that may still be written', () => {
  it('has no entries before it is there, and none while it is empty', t => {
    const file = logFile(t);
    assert.deepEqual(readJsonLines(file), []);
    writeFileSync(file, '');
    assert.deepEqual(readJsonLines(file), []);
  });

  it('gives a line seen in part, up to byte 8192 of the file, only once it is whole', t => {
    const file = logFile(t);
    const first = { n: 1, text: 'x'.repeat(8000) };
    const second = Buffer.from(JSON.stringify({ n: 2, text: 'y'.repeat(300) }) + '\n');
    writeFileSync(file, JSON.stringify(first) + '\n');
    const cut = 8192 - Buffer.byteLength(JSON.stringify(first) + '\n');
    assert.ok(cut > 0 && cut < second.length);
    appendFileSync(file, second.subarray(0, cut));
    assert.deepEqual(readJsonLines(file), [first]);
    appendFileSync(file, second.subarray(cut));
    assert.deepEqual(readJsonLines<{ n: number }>(file).map(l => l.n), [1, 2]);
  });

  it('waits for the rest wherever the line is cut, in the middle of a character too', t => {
    const file = logFile(t);
    const entry = { text: '半👨‍👩‍👧é', next: 1 };
    const line = Buffer.from(JSON.stringify(entry) + '\n');
    for (let cut = 0; cut < line.length; cut++) {
      writeFileSync(file, '{"n":0}\n');
      appendFileSync(file, line.subarray(0, cut));
      assert.deepEqual(readJsonLines(file), [{ n: 0 }], `cut at byte ${cut}`);
      appendFileSync(file, line.subarray(cut));
      assert.deepEqual(readJsonLines(file), [{ n: 0 }, entry], `cut at byte ${cut}, then written on`);
    }
  });

  it('leaves out an end without a line feed even when it reads as JSON', t => {
    const file = logFile(t);
    writeFileSync(file, '{"n":1}\n{"n":2}');
    assert.deepEqual(readJsonLines(file), [{ n: 1 }]);
    assert.deepEqual(completeLines('12'), []);
  });

  it('takes several lines at once, with either line end, and skips blank ones', t => {
    const file = logFile(t);
    writeFileSync(file, '\n{"n":1}\r\n\r\n{"n":2}\n\n{"n":3}\r\n{"n":4}\r');
    assert.deepEqual(readCompleteLines(file), ['{"n":1}', '{"n":2}', '{"n":3}']);
    assert.deepEqual(readJsonLines(file), [{ n: 1 }, { n: 2 }, { n: 3 }]);
  });

  it('fails on a complete line that is no JSON', t => {
    const file = logFile(t);
    writeFileSync(file, '{"n":1}\n{"n":\n{"n":3}\n');
    assert.throws(() => readJsonLines(file), SyntaxError);
  });
});
