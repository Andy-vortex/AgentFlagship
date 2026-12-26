// What is said about a line for a member, and what its button and Enter do, goes by how every time it was sent ended and
// under which number, and by the run of the member that each number is for: all histories of up to three times, under all
// numbers, for the run at work or an earlier one, and with nobody at work (src/components/injectionWords.ts).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { describeFailure, ERROR_COPY, kernelHttpError } from '../src/api/errors.ts';
import { injectionWords as wordsOf, type Outcome } from '../src/components/injectionWords.ts';

/** With the run at work as the kernel has told it: null for nobody. */
const injectionWords = (text: string, past: readonly Outcome[], run: string | null, more = {}) => wordsOf(text, past, { sure: true, run }, more);

const refused = (code: string, error: string) => describeFailure('inject', kernelHttpError(409, { error, code }, ''));
const NOT = [
  refused('THREAD_ENDED', '成员已经结束，这条没有送到'),
  refused('THREAD_NOT_RECEIVING', '成员的输入通道已经关闭'),
  refused('THREAD_INPUT_TOO_LATE', '本地服务太忙，10 秒内没轮到这条，没有送'),
  refused('THREAD_RUN_CHANGED', '成员已经换了一次运行，这一次没有打字'),
];
const UNKNOWN = [null, refused('THREAD_INPUT_PENDING', '前面还有一条正在写'), refused('THREAD_INPUT_WRITING', '写入还没结束'), refused('THREAD_INPUT_UNCONFIRMED', '成员随即结束了，不确定有没有读到这条')];
type Ended = Omit<Outcome, 'id' | 'line' | 'run'>;
/** The run at work, and one before it. */
const [NOW, BEFORE] = ['r2', 'r1'];
const outcomes: Record<Outcome['result'], Ended[]> = {
  arrived: [{ result: 'arrived', error: null }],
  not: NOT.map((error) => ({ result: 'not', error })),
  unknown: UNKNOWN.map((error) => ({ result: 'unknown', error })),
};
const RESULTS = ['arrived', 'not', 'unknown'] as const;
const histories = (length: number): Outcome['result'][][] => (length === 0 ? [[]] : histories(length - 1).flatMap((h) => RESULTS.map((r) => [...h, r])));
/** The same history with each way that every time in it can have ended. */
const filled = (history: Outcome['result'][]): Ended[][] => history.reduce<Ended[][]>((all, r) => all.flatMap((h) => outcomes[r].map((o) => [...h, o])), [[]]);
/** Each time under the number before it, or under a new one for one of the runs: all ways to do that. */
const numbered = (past: Ended[]): Outcome[][] => past.reduce<Outcome[][]>((all, o, id) => all.flatMap((h) => {
  const last = h.at(-1);
  return [...(last ? [last] : []), { line: `n${id}`, run: BEFORE }, { line: `n${id}`, run: NOW }].map(({ line, run }) => [...h, { ...o, id, line, run }]);
}), [[]]);
const alone = (run: string, ...past: Ended[]): Outcome[] => past.map((o, id) => ({ ...o, id, line: `n${id}`, run }));
const under = (past: Outcome[]) => past.filter((o) => o.line === past.at(-1)!.line);
/** 「没有送到」 as a statement, not as half of 「有没有送到」. */
const saysItIsNotThere = (words: string) => /没有?送到|没送/.test(words.replaceAll('有没有送到', ''));

test('every history of up to three times: never "not there" while one is open, always "there" once one arrived', () => {
  const all = [1, 2, 3].flatMap(histories);
  assert.equal(all.length, 39);
  let told = 0;
  for (const history of all) for (const past of filled(history).flatMap(numbered)) for (const now of [NOW, null]) for (const late of [false, true]) for (const newer of [false, true]) {
    const { tone, headline, hint, offer } = injectionWords('改一下', past, now, { late, newer });
    const why = `${history.join(' ')}: ${headline} | ${hint}`;
    told += 1;
    // Once a number arrived, no later time under it can change that.
    assert.equal(tone, under(past).some((o) => o.result === 'arrived') ? 'arrived' : history.at(-1), why);
    if (history.includes('arrived')) {
      assert.match(headline, /已经送到|也送到了|已经交到成员手里/, why);
      assert.equal(saysItIsNotThere(headline + hint), false, why);
    } else if (history.includes('unknown')) {
      if (/已经换了一次运行/.test(headline)) assert.ok(past.some((o) => o.run !== now || o.error?.raw.includes('RUN_CHANGED')), why);
      assert.match(headline, /还不知道「改一下」有没有送到|不确定有没有读到「改一下」/, why);
      assert.equal(saysItIsNotThere(headline + hint), false, why);
      assert.doesNotMatch(headline, /已经送到|已经交到/, why);
      assert.equal(offer !== null, true, why);
    } else {
      assert.match(headline, /没有(送|打字)/, why);
      assert.doesNotMatch(headline, /不知道|不确定|已经送到/, why);
    }
    // What the last time came to is said in the same sentence.
    if (tone === 'not' && history.some((r) => r !== 'not')) assert.match(headline, /这一?次没有送（.+）/, why);
  }
  assert.equal(told > 39 * 4, true);
});

test('it is there: only what the run at work has is called there, and only a new line reaches another one', () => {
  const got: Ended = { result: 'arrived', error: null };
  const words = (now: string | null) => injectionWords('改一下', alone(BEFORE, got), now);
  assert.equal(words(BEFORE).headline, '刚才那条「改一下」已经交到成员手里了，不用重发。');
  assert.deepEqual(words(NOW), {
    tone: 'arrived', headline: '「改一下」在成员之前一次运行时已经送到；从这个页面还没有发到现在这次运行，别处有没有发过这里看不到；要发给它，可以作为新的一句发送。', hint: '', offer: { how: 'anew' }, enter: null,
  });
  assert.match(words(null).headline, /^「改一下」在成员之前一次运行时已经送到，那次运行已经结束；/);
  assert.match(injectionWords('改一下', alone(BEFORE, got, outcomes.not[0]), NOW).headline, /^「改一下」在成员之前一次运行时已经送到了；/);
  for (const past of [1, 2, 3].flatMap(histories).flatMap(filled).flatMap(numbered)) for (const now of [NOW, null]) for (const newer of [false, true]) {
    const { headline } = injectionWords('改一下', past, now, { newer });
    if (/已经交到|不用重发|都在成员手里/.test(headline)) assert.ok(past.some((o) => o.result === 'arrived' && o.run === now), headline);
  }
});

test('nobody knows whether it arrived, and another run is at work: said so, with a button for that one', () => {
  const [lost, , , unread] = outcomes.unknown;
  const { tone, headline, hint, offer, enter } = injectionWords('改一下', alone(BEFORE, lost), NOW);
  assert.deepEqual([tone, headline, hint, offer, enter], ['unknown', '成员已经换了一次运行（或程序重启过），还不知道「改一下」有没有送到之前一次运行', '要发给现在这次运行，请点「作为新的一句发送」。', { how: 'anew' }, null]);
  // The kernel said so before the page knew: the same way on, and it is not sent by Enter while the first time is open.
  const told = injectionWords('改一下', [lost, outcomes.not[3]].map((o, id) => ({ ...o, id, line: 'n0', run: BEFORE })), BEFORE);
  assert.match(told.headline, /^这一次没有送（成员已经换了一次运行（或程序重启过））；更早那次还不知道「改一下」有没有送到$/);
  assert.deepEqual([told.offer, told.enter], [{ how: 'anew' }, null]);
  // Nothing is open: the button is there, and Enter may.
  const first = injectionWords('改一下', alone(BEFORE, outcomes.not[3]), NOW);
  assert.match(first.headline, /成员已经换了一次运行（或程序重启过），这一次没有打字$/);
  assert.deepEqual([first.offer, first.enter], [{ how: 'anew' }, { how: 'anew' }]);
  assert.equal(injectionWords('改一下', alone(NOW, unread), NOW).offer?.how, 'anew');
  assert.equal(injectionWords('改一下', alone(NOW, lost), NOW).offer?.how, 'again');
});

test('what may be done comes with the words: "not a second time" only with the number that nobody knows about', () => {
  for (const history of [1, 2, 3].flatMap(histories)) for (const past of filled(history).flatMap(numbered)) for (const at of [NOW, null]) {
    const { headline, hint, offer, enter } = injectionWords('改一下', past, at);
    const why = `${past.map((o) => `${o.line} ${o.run} ${o.result}`).join(', ')} at ${at}: ${headline} | ${hint}`;
    const now = under(past);
    const unread = now.some((o) => o.error?.raw.includes('THREAD_INPUT_UNCONFIRMED'));
    const moved = (at !== null && now[0].run !== at) || now.some((o) => o.error?.raw.includes('THREAD_RUN_CHANGED'));
    const [open, there] = [now.some((o) => o.result === 'unknown'), now.some((o) => o.result === 'arrived')];
    const again = { how: 'again', line: past.at(-1)!.line };
    if (hint.includes('放心原样再发')) {
      assert.deepEqual([offer, enter], [again, null], why);
      assert.deepEqual([open, there, unread, moved], [true, false, false, false], why);
      assert.match(hint, /不会因此多收到一遍/, why);
    }
    // Under another number the same run may have them already: then "not a second time" would not be true.
    if (now.at(-1)!.result === 'unknown' && offer?.how === 'again') {
      const twice = (more: { line: string; run: string | null }[]) => !injectionWords('改一下', past, at, { went: more }).hint.includes('放心');
      const elsewhere = past.some((o) => o.line !== again.line && o.result !== 'not' && o.run === now[0].run);
      assert.equal(twice([]), elsewhere, why);
      assert.equal(twice([{ line: 'n9', run: now[0].run }]), true, why);
      assert.equal(twice([{ line: again.line, run: now[0].run }, { line: 'n9', run: 'r9' }]), elsewhere, why);
    }
    if (open && !there && !unread) assert.deepEqual(offer, moved ? { how: 'anew' } : again, why);
    if ((there && now[0].run !== at) || (unread && !there)) assert.equal(offer?.how, 'anew', why);
    // By Enter a line goes out only when nothing came of its number: under that one, or under a new one for another run.
    assert.deepEqual(enter, open || there ? null : moved ? { how: 'anew' } : again, why);
  }
});

test('an earlier number that is told last does not become the one that the words have now', () => {
  const [first, second] = [{ ...outcomes.arrived[0], id: 0, line: 'n0', run: NOW }, { ...outcomes.not[0], id: 1, line: 'n1', run: NOW }];
  assert.deepEqual(injectionWords('改一下', [second, first], NOW).enter, { how: 'again', line: 'n1' });
});

test('the page does not know what the member does now: nothing is said of the run at work, and no new number offered for what may be there', () => {
  for (const past of [1, 2, 3].flatMap(histories).flatMap(filled).flatMap(numbered)) for (const last of [NOW, BEFORE, null]) {
    const { headline, hint, offer, enter } = wordsOf('改一下', past, { sure: false, last });
    const why = `${past.map((o) => `${o.line} ${o.run} ${o.result}`).join(', ')}: ${headline} | ${hint}`;
    assert.doesNotMatch(headline + hint, /已经结束；|还没有发到|没有收到|不用重发|都在成员手里/, why);
    // That the member has been given another run is said only when the kernel has said so.
    if (/换了一次运行/.test(headline + hint)) assert.ok(past.some((o) => o.error?.raw.includes('RUN_CHANGED')), why);
    if (past.some((o) => o.result !== 'not')) {
      for (const act of [offer, enter]) assert.notEqual(act?.how, 'anew', why);
      assert.doesNotMatch(headline + hint, /作为新的一句/, why);
    }
    if (under(past).some((o) => o.result === 'arrived')) assert.match(headline, /^「改一下」已经送到过成员那里/, why);
  }
});

test('why nobody knows yet is said in the same words by the bar and beside the field, and not as if it went on still', () => {
  const of = (error: Outcome['error']) => injectionWords('改一下', [{ id: 1, line: 'n1', run: 'r1', result: 'unknown', error }], 'r1').headline;
  for (const code of ['THREAD_INPUT_PENDING', 'THREAD_INPUT_WRITING']) {
    const { reason } = ERROR_COPY[code]!;
    assert.ok(reason && of(refused(code, '写入还没结束')).startsWith(reason), of(refused(code, '写入还没结束')));
    // It may be over by the time that it is read.
    assert.match(reason, /当时/);
    assert.doesNotMatch(reason.replace(/当时(前面还有|还在)/g, ''), /还在|正在|还有/);
  }
});
