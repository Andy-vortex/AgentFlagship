// What is said about a line for a member, and what may be done with it (block HK1): the one place for both. The notice
// beside the field, what is read out and the bar under the top bar take their words from `injectionWords`; its button,
// Enter and 「注入」 do what comes with those words, under the number that is named there (injectionDrafts.ts). It goes by
// everything that is known about the line: how each time it was sent ended, and under which number. As long as one of them
// is open, no sentence says that the line did not arrive; once one arrived, every sentence says so.
//
// A number belongs to one run of the member: the process at work when the line was written. The kernel types it for that
// run only, and once, so only the number is safe to send again, not the words; what one number came to says nothing about
// the next one. Whoever runs now is a run of its own as soon as the member was tried again, its task was given back, or the
// service was started anew: what an earlier run got, or may have got, this one has not.
import type { UiError } from '../api/errors.ts';

/** One time that a line was sent, the `id`-th of all, under the number `line`. `not`: the kernel says that it typed nothing for it. */
export interface Outcome {
  id: number;
  line: string;
  result: 'arrived' | 'not' | 'unknown';
  error: UiError | null;
  /** The run that the number is for (`ThreadNode.memberRun` when it was first sent); null: the page saw nobody at work. */
  run: string | null;
}

/** `again`: under the number that it had, so that it arrives once at most. `anew`: as a line of its own, with a new number. */
export type Act = { how: 'again'; line: string } | { how: 'anew' };

export interface Words {
  /** By the latest time that it was sent. */
  tone: Outcome['result'];
  headline: string;
  hint: string;
  /** The button beside the words. */
  offer: Act | null;
  /** What Enter and 「注入」 do with the same words. `null`: nothing goes out, the words and the button are shown again. */
  enter: Act | null;
}

export const quoted = (text: string) => `「${text.length > 40 ? `${text.slice(0, 39)}…` : text}」`;

/** The kernel typed it, and the process ended right then: its number will never tell more than that. */
export const unconfirmed = (o: Pick<Outcome, 'error'>) => !!o.error?.raw.includes('THREAD_INPUT_UNCONFIRMED');
/** The kernel typed nothing: another run than the one that the number is for is at work. */
const runChanged = (o: Outcome) => !!o.error?.raw.includes('THREAD_RUN_CHANGED');
/** Why nobody knows yet, where the kernel says why. */
const LEADS = [
  ['THREAD_INPUT_PENDING', '前面还有一条没写完，这一次没有打字'],
  ['THREAD_INPUT_WRITING', '成员还没把这一句收完，还在往它那边写'],
];
export const inDoubt = (past: readonly Outcome[]) => past.some((o) => o.result === 'unknown') && !past.some((o) => o.result === 'arrived');

/** By the number that the words have now, the one of the time that was sent last. `now`: the run at work, null for none. */
function next(past: readonly Outcome[], now: string | null): { act: Act; enter: boolean; held: Outcome | null; moved: boolean } {
  const { line, run } = past.reduce((a, b) => (b.id > a.id ? b : a));
  const under = [...past].reverse().filter((o) => o.line === line);
  // It is there, or its number will never tell: only another number brings the words to the member as it runs now.
  const over = under.find((o) => o.result === 'arrived') ?? under.find(unconfirmed);
  const moved = under.some(runChanged) || (now !== null && run !== now);
  if (over) return { act: { how: 'anew' }, enter: false, held: over, moved };
  const open = under.find((o) => o.result === 'unknown') ?? null;
  return { act: moved ? { how: 'anew' } : { how: 'again', line }, enter: !open, held: open, moved };
}

/** The words are done with: the member as it runs now has them. */
export function isDone(past: readonly Outcome[], now: string | null) {
  const { held } = next(past, now);
  return held?.result === 'arrived' && held.run === now;
}

/** Nothing is known to have come of them, and nothing is open: they may be forgotten. */
export const cameToNothing = (past: readonly Outcome[]) => past.every((o) => o.result === 'not');

/** The promise that a line does not arrive twice, and the number that keeps it: the one that nobody knows about. */
function promise(open: Outcome, others: boolean): Pick<Words, 'hint' | 'offer' | 'enter'> {
  const twice = others ? '后来这次要是其实已经送到，成员也不会因此多收到一遍。' : '要是它其实已经送到，成员也不会收到第二遍。';
  return { hint: `可以放心原样再发一次：${twice}`, offer: { how: 'again', line: open.line }, enter: null };
}

/**
 * `past`: every time the line was sent, at least one; what is told is the last one in it. `late`: the answer came after the
 * field had been given back. `newer`: a line that was sent after it has arrived before it did. `now`: the run of the member
 * that is at work as far as the page knows, null for none. `gone`: the same words have gone to that run, from here or from
 * another place, and it is not known that nothing came of them: then nobody may say that it has not got them.
 */
export function injectionWords(text: string, past: readonly Outcome[], now: string | null, { late = false, newer = false, gone = false } = {}): Words {
  const line = quoted(text);
  const { act, enter: goes, held, moved } = next(past, now);
  const enter = goes ? act : null;
  // Of two times under one number, the one that tells more.
  const told = past[past.length - 1];
  const last = held && told.line === held.line && (held.result === 'arrived' || (told.result === 'unknown' && unconfirmed(held))) ? held : told;
  const others = past.filter((o) => o.line !== last.line);
  const got = [...others].reverse().find((o) => o.result === 'arrived');
  const hint = last.error?.hint ?? '';
  const why = last.error ? `（${last.error.cause ?? last.error.headline}）` : '';
  if (last.result === 'arrived') {
    if (last.run !== now) return {
      tone: 'arrived', hint: '', offer: act, enter,
      headline: gone
        ? `${line}在成员上一次运行时已经送到，后来也往现在这次运行发过；还想再发一遍，可以作为新的一句发送。`
        : `${line}在成员上一次运行时已经送到，${now === null ? '那次运行已经结束' : '现在这次运行没有收到'}；想让它现在再收到，可以作为新的一句发送。`,
    };
    if (newer) return { tone: 'arrived', headline: `上一句${line}其实也送到了，它和后来发的那句都在成员手里。`, hint: '', offer: null, enter };
    return { tone: 'arrived', headline: `刚才那条${line}已经交到成员手里了，不用重发。`, hint: '', offer: null, enter };
  }
  const before = !got ? '' : got.run !== now ? `${line}在成员上一次运行时已经送到了；` : `${line}更早那次已经送到了；`;
  if (last.result === 'unknown') {
    if (unconfirmed(last)) return {
      tone: 'unknown', offer: act, enter,
      headline: `${before}成员随即结束了，不确定有没有读到${before ? '后来这次的' : line}`,
      hint: `想让它现在再收到，可以作为新的一句重新发送；要是那次其实读到了，就是第二遍。${hint}`,
    };
    if (moved) return {
      tone: 'unknown', offer: act, enter,
      headline: `${before}成员已经换了一次运行（或程序重启过），还不知道${before ? '后来这次' : line}有没有送到上一次运行`,
      hint: '要发给现在这次运行，请点「作为新的一句发送」。',
    };
    const lead = LEADS.find(([code]) => last.error?.raw.includes(code))?.[1] ?? '没等到回音';
    const headline = before ? `${before}后来这次${lead}，还不知道有没有送到` : `${lead}，还不知道${line}有没有送到`;
    return { tone: 'unknown', headline, ...promise(last, others.some((o) => o.result !== 'not')) };
  }
  // Refused this time; the time before, under the same number, is open.
  if (before && held) return { tone: 'not', headline: `${before}这一次没有送${why}，它前面那次还不知道有没有送到`, hint, offer: act, enter };
  // Refused because another run is at work: the words say that they may go to that one, so the button is there.
  const offer = runChanged(last) ? act : null;
  if (before) return { tone: 'not', headline: `${before}后来这次没有送${why}`, hint, offer, enter };
  if (inDoubt(past)) return { tone: 'not', headline: `这一次没有送${why}；更早那次还不知道${line}有没有送到`, hint, offer: act, enter };
  const headline = last.error?.headline ?? `${line}没有送到`;
  return { tone: 'not', headline: late ? `刚才那条${line}没有送到。${headline}` : headline, hint, offer, enter };
}
