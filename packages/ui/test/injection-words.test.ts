// What is said about a line for a member, and what its button and Enter do, goes by how every time it was sent ended and
// under which number (src/components/injectionWords.ts): all histories of up to three times, under all numbers.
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
const UNKNOWN = [null, refused('THREAD_INPUT_PENDING', '前面还有一条正在写'), refused('THREAD_INPUT_WRITING', '写入还没结束'), refused('THREAD_INPUT_UNCONFIRMED', '成员随即结束了，不确定有没有读到这条')];
type Ended = Omit<Outcome, 'id' | 'line'>;
const outcomes: Record<Outcome['result'], Ended[]> = {
  arrived: [false, true].map((earlierRun) => ({ result: 'arrived', error: null, earlierRun })),
  not: NOT.map((error) => ({ result: 'not', error })),
  unknown: UNKNOWN.map((error) => ({ result: 'unknown', error })),
};
const RESULTS = ['arrived', 'not', 'unknown'] as const;
const histories = (length: number): Outcome['result'][][] => (length === 0 ? [[]] : histories(length - 1).flatMap((h) => RESULTS.map((r) => [...h, r])));
/** The same history with each way that every time in it can have ended. */
const filled = (history: Outcome['result'][]): Ended[][] => history.reduce<Ended[][]>((all, r) => all.flatMap((h) => outcomes[r].map((o) => [...h, o])), [[]]);
/** Each time under the number before it, or under a new one: all ways to do that. */
const numbered = (past: Ended[]): Outcome[][] => past.reduce<Outcome[][]>((all, o, id) => all.flatMap((h) => {
  const last = h.at(-1);
  return [...(last ? [last.line] : []), `n${id}`].map((line) => [...h, { ...o, id, line }]);
}), [[]]);
const alone = (...past: Ended[]): Outcome[] => past.map((o, id) => ({ ...o, id, line: `n${id}` }));
const under = (past: Outcome[]) => past.filter((o) => o.line === past.at(-1)!.line);
/** 「没有送到」 as a statement, not as half of 「有没有送到」. */
const saysItIsNotThere = (words: string) => /没有?送到|没送/.test(words.replaceAll('有没有送到', ''));

test('every history of up to three times: never "not there" while one is open, always "there" once one arrived', () => {
  const all = [1, 2, 3].flatMap(histories);
  assert.equal(all.length, 39);
  let told = 0;
  for (const history of all) for (const past of filled(history).flatMap(numbered)) for (const late of [false, true]) for (const newer of [false, true]) {
    const { tone, headline, hint, offer } = injectionWords('改一下', past, { late, newer });
    const why = `${history.join(' ')}: ${headline} | ${hint}`;
    told += 1;
    // Once a number arrived, no later time under it can change that.
    assert.equal(tone, under(past).some((o) => o.result === 'arrived') ? 'arrived' : history.at(-1), why);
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
    if (tone === 'not' && history.some((r) => r !== 'not')) assert.match(headline, /这一?次没有送（.+）/, why);
  }
  assert.equal(told > 39 * 4, true);
});

test('the run that got it is over: said so, and only a new line is offered', () => {
  const got: Ended = { result: 'arrived', error: null, earlierRun: true };
  assert.deepEqual(injectionWords('改一下', alone(got)), {
    tone: 'arrived', headline: '「改一下」在成员上一次运行时已经送到；想让它现在再收到，可以作为新的一句发送。', hint: '', offer: { how: 'anew' }, enter: null,
  });
  assert.match(injectionWords('改一下', alone(got, outcomes.not[0])).headline, /^「改一下」在成员上一次运行时已经送到了；/);
  assert.equal(injectionWords('改一下', alone(outcomes.unknown[3])).offer?.how, 'anew');
  assert.equal(injectionWords('改一下', alone(outcomes.unknown[0])).offer?.how, 'again');
});

test('what may be done comes with the words: "not a second time" only with the number that nobody knows about', () => {
  for (const history of [1, 2, 3].flatMap(histories)) for (const past of filled(history).flatMap(numbered)) {
    const { headline, hint, offer, enter } = injectionWords('改一下', past);
    const why = `${past.map((o) => `${o.line} ${o.result}`).join(', ')}: ${headline} | ${hint}`;
    const now = under(past);
    const unread = now.some((o) => o.error?.raw.includes('THREAD_INPUT_UNCONFIRMED'));
    const [open, there] = [now.some((o) => o.result === 'unknown'), now.some((o) => o.result === 'arrived')];
    if (hint.includes('放心原样再发')) {
      assert.deepEqual([offer, enter], [{ how: 'again', line: past.at(-1)!.line }, null], why);
      assert.deepEqual([open, there, unread], [true, false, false], why);
      // Under another number they may be there already: then "not a second time" would not be true.
      const elsewhere = past.some((o) => o.line !== past.at(-1)!.line && o.result !== 'not');
      assert.match(hint, elsewhere ? /不会因此多收到一遍/ : /不会收到第二遍/, why);
    }
    if (open && !there && !unread) assert.equal(offer?.how, 'again', why);
    if ((there && now.findLast((o) => o.result === 'arrived')!.earlierRun) || (unread && !there)) assert.equal(offer?.how, 'anew', why);
    // By Enter a line goes out only under the number that nothing came of; never under a new one.
    assert.deepEqual(enter, open || there ? null : { how: 'again', line: past.at(-1)!.line }, why);
  }
});

test('an earlier number that is told last does not become the one that the words have now', () => {
  const [first, second] = [{ ...outcomes.arrived[0], id: 0, line: 'n0' }, { ...outcomes.not[0], id: 1, line: 'n1' }];
  assert.deepEqual(injectionWords('改一下', [second, first]).enter, { how: 'again', line: 'n1' });
});
