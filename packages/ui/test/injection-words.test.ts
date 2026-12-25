// What is said about a line for a member goes by how every time it was sent ended (src/components/injectionWords.ts): all
// histories of up to three times.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { describeFailure, kernelHttpError } from '../src/api/errors.ts';
import { injectionWords, type Outcome } from '../src/components/injectionWords.ts';

const refused = (code: string, error: string) => describeFailure('inject', kernelHttpError(409, { error, code }, ''));
const NOT = [
  refused('THREAD_ENDED', '成员已经结束，这条没有送到'),
  refused('THREAD_NOT_RECEIVING', '成员的输入通道已经关闭'),
  refused('THREAD_INPUT_TOO_LATE', '本地服务太忙，10 秒内没轮到这条，没有送'),
];
const UNKNOWN = [null, refused('THREAD_INPUT_PENDING', '前面还有一条正在写'), refused('THREAD_INPUT_UNCONFIRMED', '成员随即结束了，不确定有没有读到这条')];
const outcomes: Record<Outcome['result'], Outcome[]> = {
  arrived: [false, true].map((earlierRun) => ({ result: 'arrived', error: null, earlierRun })),
  not: NOT.map((error) => ({ result: 'not', error })),
  unknown: UNKNOWN.map((error) => ({ result: 'unknown', error })),
};
const RESULTS = ['arrived', 'not', 'unknown'] as const;
const histories = (length: number): Outcome['result'][][] => (length === 0 ? [[]] : histories(length - 1).flatMap((h) => RESULTS.map((r) => [...h, r])));
/** The same history with each way that every time in it can have ended. */
const filled = (history: Outcome['result'][]): Outcome[][] => history.reduce<Outcome[][]>((all, r) => all.flatMap((h) => outcomes[r].map((o) => [...h, o])), [[]]);
/** 「没有送到」 as a statement, not as half of 「有没有送到」. */
const saysItIsNotThere = (words: string) => /没有?送到|没送/.test(words.replaceAll('有没有送到', ''));

test('every history of up to three times: never "not there" while one is open, always "there" once one arrived', () => {
  const all = [1, 2, 3].flatMap(histories);
  assert.equal(all.length, 39);
  let told = 0;
  for (const history of all) for (const past of filled(history)) for (const late of [false, true]) for (const newer of [false, true]) {
    const { tone, headline, hint, offer } = injectionWords('改一下', past, { late, newer });
    const why = `${history.join(' ')}: ${headline} | ${hint}`;
    told += 1;
    assert.equal(tone, history.at(-1), why);
    if (history.includes('arrived')) {
      assert.match(headline, /已经送到|也送到了|已经交到成员手里/, why);
      assert.equal(saysItIsNotThere(headline + hint), false, why);
    } else if (history.includes('unknown')) {
      assert.match(headline, /还不知道「改一下」有没有送到|不确定有没有读到「改一下」/, why);
      assert.equal(saysItIsNotThere(headline + hint), false, why);
      assert.doesNotMatch(headline, /已经送到|已经交到/, why);
      assert.equal(offer !== null, true, why);
    } else {
      assert.match(headline, /没有送/, why);
      assert.doesNotMatch(headline, /不知道|不确定|已经送到/, why);
    }
    // What the last time came to is said in the same sentence.
    if (history.at(-1) === 'not' && history.some((r) => r !== 'not')) assert.match(headline, /这一?次没有送（.+）/, why);
  }
  assert.equal(told > 39 * 4, true);
});

test('the run that got it is over: said so, and only a new line is offered', () => {
  const got: Outcome = { result: 'arrived', error: null, earlierRun: true };
  assert.deepEqual(injectionWords('改一下', [got]), {
    tone: 'arrived', headline: '「改一下」在成员上一次运行时已经送到；想让它现在再收到，请重新发送（会作为新的一句）。', hint: '', offer: 'anew',
  });
  assert.match(injectionWords('改一下', [got, outcomes.not[0]]).headline, /^「改一下」在成员上一次运行时已经送到了；/);
  assert.equal(injectionWords('改一下', [outcomes.unknown[2]]).offer, 'anew');
  assert.equal(injectionWords('改一下', [outcomes.unknown[0]]).offer, 'again');
});
