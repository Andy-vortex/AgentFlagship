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
//
// A run is called over, or another one at work, only where the kernel has said so (`AtWork`, store/memberRuns.ts); as long as
// the page is not sure, no new number is offered for a line that may be there. What another page has sent nobody can see
// here: of the run at work it is said what went to it from this page, not what it has not got. That a line does not come
// twice is a promise of its number: it is made for that number only, and only where the same words did not go to that run
// from this page, whichever place, under another one (`went`).
import type { UiError } from '../api/errors.ts';
import type { AtWork } from '../store/memberRuns.ts';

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

/** The same words on their way to a run, or there, from any place of this page: under that number. Not what came to nothing. */
export interface Went { line: string; run: string | null }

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
/** Why nobody knows yet, where the kernel says why. As it was then: what it waited for may be over while the words stand. */
const LEADS = [
  ['THREAD_INPUT_PENDING', '当时前面还有一条没写完，这一次没有打字'],
  ['THREAD_INPUT_WRITING', '成员没能及时把这一句收完，当时还在往它那边写'],
];
export const inDoubt = (past: readonly Outcome[]) => past.some((o) => o.result === 'unknown') && !past.some((o) => o.result === 'arrived');

/** By the number that the words have now, the one of the time that was sent last. `act`: null while the page cannot tell. */
function next(past: readonly Outcome[], now: AtWork): { act: Act | null; enter: boolean; held: Outcome | null; moved: boolean } {
  const { line, run } = past.reduce((a, b) => (b.id > a.id ? b : a));
  const under = [...past].reverse().filter((o) => o.line === line);
  // It is there, or its number will never tell: only another number brings the words to the member as it runs now.
  const over = under.find((o) => o.result === 'arrived') ?? under.find(unconfirmed);
  const moved = under.some(runChanged) || (now.sure && now.run !== null && run !== now.run);
  const anew: Act | null = now.sure || cameToNothing(past) ? { how: 'anew' } : null;
  if (over) return { act: anew, enter: false, held: over, moved };
  const open = under.find((o) => o.result === 'unknown') ?? null;
  return { act: moved ? anew : { how: 'again', line }, enter: !open, held: open, moved };
}

/** The words are done with: the member as it runs now, or did when the page was told last, has them. */
export function isDone(past: readonly Outcome[], now: AtWork) {
  const { held } = next(past, now);
  return held?.result === 'arrived' && held.run === (now.sure ? now.run : now.last);
}

/** Nothing is known to have come of them, and nothing is open: they may be forgotten. */
export const cameToNothing = (past: readonly Outcome[]) => past.every((o) => o.result === 'not');

const NOT_SURE = '成员现在的情况，这里还没看到，先不要重发。';

/**
 * Once more under the number that nobody knows about, and what may be said of that: the kernel types a number once. The same
 * words under another number may be there as well, and then it can be the second time.
 */
function onceMore(open: Outcome, others: boolean, went: readonly Went[]): Pick<Words, 'hint' | 'offer' | 'enter'> {
  const hint = went.some((w) => w.line !== open.line && w.run === open.run)
    ? '这句话从这个页面往同一次运行分开发过几遍；再发一次，成员可能收到不止一遍。'
    : `可以放心原样再发一次：${others ? '后来这次要是' : '要是它'}其实已经送到，成员也不会因此多收到一遍。`;
  return { hint, offer: { how: 'again', line: open.line }, enter: null };
}

/**
 * `past`: every time the line was sent, at least one; what is told is the last one in it. `late`: the answer came after the
 * field had been given back. `newer`: a line that was sent after it has arrived before it did. `now`: what the
 * page knows of the run at work. `went`: where the same words have gone from this page, as far as it is not known that
 * nothing came of them.
 */
export function injectionWords(text: string, past: readonly Outcome[], now: AtWork, { late = false, newer = false, went = [] as readonly Went[] } = {}): Words {
  const line = quoted(text);
  const { act, enter: goes, held, moved } = next(past, now);
  const enter = goes ? act : null;
  // Of two times under one number, the one that tells more.
  const told = past[past.length - 1];
  const last = held && told.line === held.line && (held.result === 'arrived' || (told.result === 'unknown' && unconfirmed(held))) ? held : told;
  const others = past.filter((o) => o.line !== last.line);
  const all = [...went, ...past.filter((o) => o.result !== 'not')];
  const got = [...others].reverse().find((o) => o.result === 'arrived');
  const hint = !act && runChanged(last) ? NOT_SURE : last.error?.hint ?? '';
  const why = last.error ? `（${last.error.cause ?? last.error.headline}）` : '';
  if (last.result === 'arrived') {
    if (!now.sure) return { tone: 'arrived', headline: `${line}已经送到过成员那里；成员现在的情况，这里还没看到。`, hint: '', offer: act, enter };
    if (last.run !== now.run) return {
      tone: 'arrived', hint: '', offer: act, enter,
      headline: all.some((w) => now.run !== null && w.run === now.run)
        ? `${line}在成员之前一次运行时已经送到，后来也往现在这次运行发过；还想再发一遍，可以作为新的一句发送。`
        : `${line}在成员之前一次运行时已经送到${now.run === null ? '，那次运行已经结束；想让它现在再收到，' : '；从这个页面还没有发到现在这次运行，别处有没有发过这里看不到；要发给它，'}可以作为新的一句发送。`,
    };
    if (newer) return { tone: 'arrived', headline: `上一句${line}其实也送到了，它和后来发的那句都在成员手里。`, hint: '', offer: null, enter };
    return { tone: 'arrived', headline: `刚才那条${line}已经交到成员手里了，不用重发。`, hint: '', offer: null, enter };
  }
  const before = !got ? '' : now.sure && got.run !== now.run ? `${line}在成员之前一次运行时已经送到了；` : `${line}更早那次已经送到了；`;
  if (last.result === 'unknown') {
    if (unconfirmed(last)) return {
      tone: 'unknown', offer: act, enter,
      headline: `${before}成员随即结束了，不确定有没有读到${before ? '后来这次的' : line}`,
      hint: `${act ? '想让它现在再收到，可以作为新的一句重新发送；要是那次其实读到了，就是第二遍。' : NOT_SURE}${hint}`,
    };
    if (moved) return {
      tone: 'unknown', offer: act, enter,
      headline: last.run === null
        ? `${before}发出时没看到成员在运行，还不知道${before ? '后来这次' : line}有没有送到`
        : `${before}成员已经换了一次运行（或程序重启过），还不知道${before ? '后来这次' : line}有没有送到之前一次运行`,
      hint: act ? '要发给现在这次运行，请点「作为新的一句发送」。' : NOT_SURE,
    };
    const lead = LEADS.find(([code]) => last.error?.raw.includes(code))?.[1] ?? '没等到回音';
    const headline = before ? `${before}后来这次${lead}，还不知道有没有送到` : `${lead}，还不知道${line}有没有送到`;
    return { tone: 'unknown', headline, ...onceMore(last, others.some((o) => o.result !== 'not'), all) };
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
