import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = (name: string) => readFileSync(new URL(`../src/components/${name}.tsx`, import.meta.url), 'utf8');

// Git that gave no answer is not "not merged": every place that says where a result stands has words of its own.
test('a delivery git did not answer about is told as not known, never as not merged', () => {
  const card = source('DeliveryBoard');
  assert.match(card, /TARGET_UNKNOWN: \['没能核对目标','[^']*不知道这次的成果有没有合入[^']*'\]/);
  assert.match(card, /none:'未合入',unknown:'不确定'\}\[d\.integration\]/);
  assert.doesNotMatch(card.match(/const replan = .*/)![0], /TARGET_UNKNOWN/);
  assert.match(source('Flow2DView'), /d\.integration === 'unknown' \? '没能核对有没有合入'/);
  assert.match(source('RunningWorkLine'), /receipt\.integration === 'unknown' \? '改动做好了，但没能核对有没有合进代码'/);
  const board = source('ProjectWorkbench');
  assert.match(board, /item\.unknown \? '没能核对有没有合入' : '待合入'/);
  assert.match(board, /\$\{unsure\} 没能核对/);
});
