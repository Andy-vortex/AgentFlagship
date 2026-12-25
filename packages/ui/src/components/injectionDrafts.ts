// What the user writes to a member at work, kept per member and place outside the components (block HK1): another member,
// a closed form or a closed pane loses nothing. A line that reaches a member twice is an instruction given twice, so
// - while an answer is out nothing is sent a second time;
// - once nobody knows whether a line arrived (no answer in time, the user stopped waiting, the connection broke), that
//   same line goes out again only by 「再发一次」, never by Enter or 「注入」, and never by itself;
// - it goes out again under its own number, of which the kernel types only one (crates/kernel/src/orchestrator/say.rs), so
//   that nobody has to find out first whether it arrived;
// - an answer that comes after all is still taken in: it says what became of that line and touches nothing newer.
// Every line keeps how each time it was sent ended, and what is said about it goes by all of that: injectionWords.ts.
import { create } from 'zustand';
import type { UiError } from '../api/errors.ts';
import { useOfficeStore } from '../store/useOfficeStore.ts';
import { inDoubt, injectionWords, type Outcome } from './injectionWords.ts';

/**
 * How long the field waits for an answer. The kernel gives a line up, and says so, when it could not begin to type it
 * within 10 s (`TYPE_WITHIN`, crates/kernel/src/orchestrator/say.rs); 5 s are left for typing it and for the way.
 */
export const ANSWER_LIMIT_MS = 15_000;
/** From here on it says that it waits, and offers to stop waiting. */
export const SLOW_AFTER_MS = 1_000;

/** The clock, so that a test need not wait for it. */
export const injectionClock: { after: (ms: number, run: () => void) => unknown; cancel: (timer: unknown) => void } = {
  after: (ms, run) => setTimeout(run, ms),
  cancel: (timer) => clearTimeout(timer as Parameters<typeof clearTimeout>[0]),
};

/** One time that a line was sent: `id` counts them, `line` is the number of the line itself, the same each time. */
export interface Sent { id: number; line: string; text: string }

/** `result` is `waiting` until its answer, or the end of the wait. */
type Attempt = Omit<Outcome, 'result'> & { id: number; result: Outcome['result'] | 'waiting' };
interface Line { line: string; text: string; past: Attempt[] }

/** What is known about a line when it is told. `late`: by an answer that came after the field had been given back. */
export interface Note { id: number; line: string; text: string; past: Outcome[]; late: boolean }

export interface InjectionDraft {
  text: string;
  /** The line on its way whose answer the field waits for. */
  sending: Sent | null;
  slow: boolean;
  note: Note | null;
  /** About an earlier line than `note`. */
  earlier: Note | null;
  /** The lines that something is still to be known or said about. One in doubt does not go out again without being asked for. */
  lines: Line[];
  /** The latest one that the kernel took while the field waited for it. */
  taken: number;
  /** Counts how often `note` was said, so that it is read out and shown again. */
  said: number;
}

const EMPTY: InjectionDraft = { text: '', sending: null, slow: false, note: null, earlier: null, lines: [], taken: 0, said: 0 };
export const useInjectionDrafts = create<Record<string, InjectionDraft>>(() => ({}));
export const draftAt = (all: Record<string, InjectionDraft>, key: string) => all[key] ?? EMPTY;

const now = (key: string) => draftAt(useInjectionDrafts.getState(), key);
const change = (key: string, to: Partial<InjectionDraft>) => useInjectionDrafts.setState({ [key]: { ...now(key), ...to } });
const say = (key: string, note: Note, to: Partial<InjectionDraft> = {}) => change(key, { note, said: now(key).said + 1, ...to });

/** A form on the screen: what it does once its line was taken, and before a button that may have the focus goes away. */
interface Shown { sent: () => void; before: () => void }
const shown = new Map<string, Shown>();
export function showInjection(key: string, form: Shown) {
  shown.set(key, form);
  return () => { if (shown.get(key) === form) shown.delete(key); };
}

const timers = new Map<number, unknown[]>();
function stopClock(id: number) {
  timers.get(id)?.forEach(injectionClock.cancel);
  timers.delete(id);
}

/** The words for a note, wherever they are shown. */
export const noteWords = (note: Note, taken: number) => injectionWords(note.text, note.past, { late: note.late, newer: taken > note.id });

/** Where the form is not on the screen, the bar under the top bar says it. */
function sayInBar(key: string, note: Note) {
  if (shown.has(key)) return;
  const { tone, headline, hint } = noteWords(note, now(key).taken);
  const { raw = '', known = true, report = false } = note.past[note.past.length - 1].error ?? {};
  useOfficeStore.setState({ errorBanner: headline, errorDetail: { headline, hint, raw, known, report, unsure: tone === 'unknown' } });
}

export function writeInjection(key: string, text: string) {
  change(key, { text });
}

export function dismissNote(key: string, which: 'note' | 'earlier') {
  change(key, { [which]: null });
}

/** Gives the field back without an answer: the time is up, or the user will not wait. The request itself goes on. */
export function stopWaiting(key: string) {
  const { sending } = now(key);
  if (!sending) return;
  stopClock(sending.id);
  shown.get(key)?.before();
  tell(key, sending, { result: 'unknown', error: null }, true);
}

let ids = 0;
const newLine = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, '0')).join('');

/** Everything that is known about a line so far. */
const known = (line: Line) => line.past.filter((a): a is Attempt & Outcome => a.result !== 'waiting');
/** The line that this time belongs to. Sent anew it has another number, and keeps what became of it before. */
const lineOf = (draft: InjectionDraft, id: number) => draft.lines.find((l) => l.past.some((a) => a.id === id));

/**
 * Sends what is in the field. `again`: the user has asked for a line that may have arrived already; it goes out under its
 * number. `anew`: the user wants the member to get these words whatever became of them before.
 */
export async function sendInjection(key: string, threadId: string, how: 'plain' | 'again' | 'anew' = 'plain') {
  const draft = now(key);
  const text = draft.text.trim();
  if (!text || draft.sending) return;
  const before = [...draft.lines].reverse().find((l) => l.text === text);
  const past = before ? known(before) : [];
  if (before && inDoubt(past) && how === 'plain') {
    say(key, { id: past[past.length - 1].id, line: before.line, text, past, late: false });
    return;
  }
  const id = ++ids;
  // Refused, it keeps its number as well: whatever went wrong, the kernel then types it once.
  const same = before && how !== 'anew' && !past.some((a) => a.result === 'arrived');
  const line: Line = { line: same ? before.line : newLine(), text, past: [...past, { id, result: 'waiting', error: null }] };
  const one: Sent = { id, line: line.line, text };
  change(key, { sending: one, slow: false, note: null, earlier: null, lines: [...draft.lines.filter((l) => l !== before && inDoubt(known(l))), line] });
  timers.set(id, [
    injectionClock.after(SLOW_AFTER_MS, () => { if (now(key).sending?.id === id) change(key, { slow: true }); }),
    injectionClock.after(ANSWER_LIMIT_MS, () => { if (now(key).sending?.id === id) stopWaiting(key); }),
  ]);
  let why: UiError | null = null;
  const taken = await useOfficeStore.getState().interveneThread(threadId, { action: 'input', input: text, inputId: one.line }, (failure) => { why = failure; return true; });
  stopClock(id);
  settle(key, one, taken ? null : why, !!taken?.earlierRun);
}

function settle(key: string, one: Sent, why: UiError | null, earlierRun: boolean) {
  const draft = now(key);
  const waited = draft.sending?.id === one.id;
  // Another time that this line was sent has already said that it arrived.
  if (!lineOf(draft, one.id)) return;
  shown.get(key)?.before();
  if (!why) arrived(key, one, earlierRun);
  // Nobody knows any better than before; without a wait to end there is nothing new to say.
  else if (waited || !why.unsure) tell(key, one, { result: why.unsure ? 'unknown' : 'not', error: why }, waited);
}

function arrived(key: string, one: Sent, earlierRun: boolean) {
  const draft = now(key);
  const line = lineOf(draft, one.id)!;
  const past: Attempt[] = [...known(line).filter((a) => a.id !== one.id), { id: one.id, result: 'arrived', error: null, earlierRun }];
  const note: Note = { id: one.id, line: one.line, text: one.text, past: past as Outcome[], late: true };
  const others = draft.lines.filter((l) => l !== line);
  if (draft.sending?.line === one.line) {
    // The field waits for this line, be it for the answer to another time that it was sent: it is there, once.
    stopClock(draft.sending.id);
    const taken = draft.sending.id;
    if (earlierRun) {
      // The member as it runs now has not got it: the words stay, to be sent anew.
      say(key, { ...note, id: taken }, { sending: null, slow: false, taken, lines: [...others, { ...line, past }] });
      return sayInBar(key, { ...note, id: taken });
    }
    // What is cleared is what was sent: the field could not be written in. An earlier line that arrived too is still told.
    const [first = null, second = null] = [draft.note, draft.earlier].filter((n) => n?.past[n.past.length - 1].result === 'arrived');
    change(key, { ...EMPTY, lines: others, note: first, earlier: second, taken, said: draft.said });
    // A form that closes would take that with it.
    if (!first) shown.get(key)?.sent();
    // The bar has said that nobody knows.
    if (inDoubt(known(line))) sayInBar(key, { ...note, id: taken });
    return;
  }
  // Sent anew and on its way: that one has to know it.
  const lines = draft.sending?.line === line.line ? [...others, { ...line, past: line.past.map((a) => (a.id === one.id ? past[past.length - 1] : a)) }] : others;
  // Cleared only if the field still holds just that line and nothing is on its way.
  const text = !draft.sending && draft.text.trim() === one.text ? '' : draft.text;
  if (draft.sending || (draft.note && draft.note.line !== line.line)) change(key, { earlier: note, lines, text });
  else say(key, note, { lines, text });
  sayInBar(key, note);
}

/** Takes in how one time ended that did not bring the line to the member for certain, and says what is known now. */
function tell(key: string, one: Sent, outcome: Outcome, waited: boolean) {
  const draft = now(key);
  const held = lineOf(draft, one.id)!;
  const line: Line = { ...held, past: held.past.map((a) => (a.id === one.id ? { id: a.id, ...outcome } : a)) };
  const lines = draft.lines.map((l) => (l === held ? line : l));
  // The same words are on their way once more: that answer will tell.
  if (!waited && draft.sending?.line === line.line) return change(key, { lines });
  const note: Note = { id: one.id, line: line.line, text: one.text, past: known(line), late: !waited };
  if (waited) say(key, note, { sending: null, slow: false, lines });
  else if (draft.sending || (draft.note && draft.note.line !== line.line)) change(key, { earlier: note, lines });
  else say(key, note, { lines });
  sayInBar(key, note);
}
