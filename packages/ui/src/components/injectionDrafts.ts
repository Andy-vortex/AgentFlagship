// What the user writes to a member at work, kept per member and place outside the components (block HK1): another member,
// a closed form or a closed pane loses nothing. A line that reaches a member twice is an instruction given twice, so
// - while an answer is out nothing is sent a second time;
// - once nobody knows whether a line arrived (no answer in time, the user stopped waiting, the connection broke), that
//   same line goes out again only by 「再发一次」, never by Enter or 「注入」, and never by itself;
// - an answer that comes after all is still taken in: it says what became of that line and touches nothing newer.
import { create } from 'zustand';
import type { UiError } from '../api/errors.ts';
import { useOfficeStore } from '../store/useOfficeStore.ts';

/**
 * How long the field waits for an answer. The kernel reads the task from its database before it types the line and once
 * more after it, and each of the two waits up to 5 s for a busy database (`busy_timeout`, crates/kernel/src/db.rs);
 * typing takes milliseconds. Whatever is slower than that and half as much again is not coming soon.
 */
export const ANSWER_LIMIT_MS = 15_000;
/** From here on it says that it waits, and offers to stop waiting. */
export const SLOW_AFTER_MS = 1_000;

/** The clock, so that a test need not wait for it. */
export const injectionClock: { after: (ms: number, run: () => void) => unknown; cancel: (timer: unknown) => void } = {
  after: (ms, run) => setTimeout(run, ms),
  cancel: (timer) => clearTimeout(timer as Parameters<typeof clearTimeout>[0]),
};

export type Note =
  /** The kernel said no. `late`: only after the field had been given back. */
  | { kind: 'refused'; id: number; text: string; error: UiError; late: boolean }
  /** Nobody knows whether it arrived. `error`: what broke, if anything did. */
  | { kind: 'unsure'; id: number; text: string; error: UiError | null }
  /** It arrived after all; with the member's process, not necessarily read. */
  | { kind: 'arrived'; id: number; text: string };

export interface InjectionDraft {
  text: string;
  /** The line on its way whose answer the field waits for. */
  sending: { id: number; text: string } | null;
  slow: boolean;
  note: Note | null;
  /** About an earlier line than `note`. */
  earlier: Note | null;
  /** Lines that may have arrived; none of them goes out again without being asked for. */
  open: { id: number; text: string }[];
  /** Counts how often `note` was said, so that it is read out and shown again. */
  said: number;
}

const EMPTY: InjectionDraft = { text: '', sending: null, slow: false, note: null, earlier: null, open: [], said: 0 };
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

export const quoted = (text: string) => `「${text.length > 40 ? `${text.slice(0, 39)}…` : text}」`;
export function unsureWords({ text, error }: { text: string; error: UiError | null }) {
  // Answered, but by a kernel that does not know either.
  if (error?.raw.includes('THREAD_INPUT_UNCONFIRMED')) return { headline: `成员随即结束了，不确定有没有读到${quoted(text)}`, hint: error.hint };
  return { headline: `没等到回音，${quoted(text)}可能已经送到`, hint: '先看终端里有没有出现，再决定要不要重发。' };
}

/** Where the form is not on the screen, the bar under the top bar says it. */
function sayInBar(key: string, error: UiError) {
  if (!shown.has(key)) useOfficeStore.setState({ errorBanner: error.headline, errorDetail: error });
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
  const note: Note = { kind: 'unsure', ...sending, error: null };
  say(key, note, { sending: null, slow: false, open: [...now(key).open, sending] });
  sayInBar(key, { ...unsureWords(note), raw: '', known: true, report: false, unsure: true });
}

let ids = 0;

/** Sends what is in the field. `again`: the user has asked for a line that may have arrived already. */
export async function sendInjection(key: string, threadId: string, again = false) {
  const draft = now(key);
  const text = draft.text.trim();
  if (!text || draft.sending) return;
  const maybe = draft.open.find((line) => line.text === text);
  if (maybe && !again) {
    say(key, draft.note?.kind === 'unsure' && draft.note.text === text ? draft.note : { kind: 'unsure', ...maybe, error: null });
    return;
  }
  const id = ++ids;
  change(key, { sending: { id, text }, slow: false, note: null, earlier: null });
  timers.set(id, [
    injectionClock.after(SLOW_AFTER_MS, () => { if (now(key).sending?.id === id) change(key, { slow: true }); }),
    injectionClock.after(ANSWER_LIMIT_MS, () => { if (now(key).sending?.id === id) stopWaiting(key); }),
  ]);
  let why: UiError | null = null;
  const taken = await useOfficeStore.getState().interveneThread(threadId, { action: 'input', input: text }, (failure) => { why = failure; return true; });
  stopClock(id);
  settle(key, { id, text }, taken ? null : why);
}

function settle(key: string, line: { id: number; text: string }, why: UiError | null) {
  const draft = now(key);
  const waited = draft.sending?.id === line.id;
  shown.get(key)?.before();
  if (waited && !why) {
    // The field could not be written in: what is cleared is what was sent.
    change(key, { ...EMPTY, open: draft.open.filter((o) => o.text !== line.text), said: draft.said });
    shown.get(key)?.sent();
    return;
  }
  // Nobody knows any better than before; without a wait to end there is nothing new to say.
  if (why?.unsure && !waited) return;
  const open = why?.unsure ? [...draft.open, line] : draft.open.filter((o) => o.id !== line.id);
  const note: Note = !why ? { kind: 'arrived', ...line } : why.unsure ? { kind: 'unsure', ...line, error: why } : { kind: 'refused', ...line, error: why, late: !waited };
  if (waited) {
    say(key, note, { sending: null, slow: false, open });
  } else {
    // Cleared only if the field still holds just that line and nothing is on its way.
    const text = !why && !draft.sending && draft.text.trim() === line.text ? '' : draft.text;
    if (draft.sending || (draft.note && draft.note.id !== line.id)) change(key, { earlier: note, open, text });
    else say(key, note, { open, text });
  }
  if (why) sayInBar(key, note.kind === 'unsure' ? { ...why, ...unsureWords(note) } : why);
}
