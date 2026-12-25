// What is said about a line for a member (block HK1): the one place for it. The notice beside the field, what is read out
// and the bar under the top bar all take their words from `injectionWords`, and it goes by everything that is known about
// the line: how each time it was sent ended. As long as one of them is open, no sentence says that the line did not arrive;
// once one arrived, every sentence says so.
import type { UiError } from '../api/errors.ts';

/** One time that a line was sent. `not`: the kernel says that it typed nothing for it. */
export interface Outcome {
  result: 'arrived' | 'not' | 'unknown';
  error: UiError | null;
  /** Only with `arrived`: the process that got it is over (`earlierRun`, crates/kernel/src/orchestrator/say.rs). */
  earlierRun?: boolean;
}

export interface Words {
  /** By the latest time that it was sent. */
  tone: Outcome['result'];
  headline: string;
  hint: string;
  /** What the user may do with the same words: `again` under their number, so that they arrive once at most; `anew` as a line of its own. */
  offer: 'again' | 'anew' | null;
}

const AGAIN = '可以放心原样再发一次：要是它其实已经送到，成员也不会收到第二遍。';

export const quoted = (text: string) => `「${text.length > 40 ? `${text.slice(0, 39)}…` : text}」`;

/** The kernel typed it, and the process ended right then: its number will never tell more than that. */
const unconfirmed = (o: Outcome) => !!o.error?.raw.includes('THREAD_INPUT_UNCONFIRMED');
export const inDoubt = (past: readonly Outcome[]) => past.some((o) => o.result === 'unknown') && !past.some((o) => o.result === 'arrived');

/**
 * `past`: every time the line was sent, in that order, at least one. `late`: the answer came after the field had been given
 * back. `newer`: a line that was sent after it has arrived before it did.
 */
export function injectionWords(text: string, past: readonly Outcome[], { late = false, newer = false } = {}): Words {
  const line = quoted(text);
  const last = past[past.length - 1];
  const got = [...past].reverse().find((o) => o.result === 'arrived');
  const hint = last.error?.hint ?? '';
  const why = last.error ? `（${last.error.cause ?? last.error.headline}）` : '';
  if (last.result === 'arrived') {
    if (last.earlierRun) return { tone: 'arrived', headline: `${line}在成员上一次运行时已经送到；想让它现在再收到，请重新发送（会作为新的一句）。`, hint: '', offer: 'anew' };
    if (newer) return { tone: 'arrived', headline: `上一句${line}其实也送到了，它和后来发的那句都在成员手里。`, hint: '', offer: null };
    return { tone: 'arrived', headline: `刚才那条${line}已经交到成员手里了，不用重发。`, hint: '', offer: null };
  }
  const before = !got ? '' : got.earlierRun ? `${line}在成员上一次运行时已经送到了；` : `${line}更早那次已经送到了；`;
  if (last.result === 'unknown') {
    if (unconfirmed(last)) return {
      tone: 'unknown', offer: 'anew',
      headline: `${before}成员随即结束了，不确定有没有读到${before ? '后来这次的' : line}`,
      hint: `想让它现在再收到，可以作为新的一句重新发送；要是那次其实读到了，就是第二遍。${hint}`,
    };
    const lead = last.error?.raw.includes('THREAD_INPUT_PENDING') ? '前面还有一条没写完，这一次没有打字' : '没等到回音';
    return { tone: 'unknown', offer: 'again', headline: before ? `${before}后来这次${lead}，还不知道有没有送到` : `${lead}，还不知道${line}有没有送到`, hint: AGAIN };
  }
  if (before) return { tone: 'not', headline: `${before}后来这次没有送${why}`, hint, offer: null };
  if (inDoubt(past)) {
    // Where the process that may have it is gone, its number leads nowhere any more.
    const offer = [...past].reverse().find((o) => o.result === 'unknown' && unconfirmed(o)) ? 'anew' : 'again';
    return { tone: 'not', headline: `这一次没有送${why}；更早那次还不知道${line}有没有送到`, hint, offer };
  }
  const headline = last.error?.headline ?? `${line}没有送到`;
  return { tone: 'not', headline: late ? `刚才那条${line}没有送到。${headline}` : headline, hint, offer: null };
}
