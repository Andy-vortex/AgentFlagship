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
  assert.match(source('RunningWorkLine'), /receipt\?\.integration === 'unknown' \? '改动做好了，但没能核对有没有合进代码'/);
  const board = source('ProjectWorkbench');
  assert.match(board, /item\.unknown \? '没能核对有没有合入' : '待合入'/);
  assert.match(board, /\$\{unsure\} 没能核对/);
});

// Half a merge is no draft: nobody may be told to save or commit it.
test('a merge that may be half done is never told with advice to save or commit', () => {
  const card = source('DeliveryBoard');
  const half = card.match(/const HALF_MERGED: \[string,string\] = \['([^']*)','([^']*)'\]/)!;
  assert.match(half[2], /先不要提交，也不要当成草稿保存/);
  assert.match(card, /const summaryOf = .*d\.mergeLeft && \['AWAITING_MERGE','TARGET_UNKNOWN','TARGET_CHANGED'\].*\? HALF_MERGED : copy\[d\.reason\]/);
  assert.equal(card.match(/copy\[/g)!.length, 1, 'a summary beside summaryOf');
  const warns = new RegExp(source('ExecutionFeedbackCard').match(/\/(未合入[^/]*)\/\.test\(message\.content\)/)![1]);
  for (const told of ['没有合入。git 没有及时回应', '没能确认有没有合入', '合入做到一半停下了', '本轮已取消，未合入。']) assert.match(told, warns);
  assert.doesNotMatch('主控验收通过，已合入目标工作区。', warns);
});
