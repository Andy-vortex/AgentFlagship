// What the user writes to a member at work, kept per member and place outside the components (block HK1): another member,
// a closed form or a closed pane loses nothing. A line that reaches a member twice is an instruction given twice, so
// - while an answer is out nothing is sent a second time;
// - once nobody knows whether a line arrived (no answer in time, the user stopped waiting, the connection broke), that
//   same line goes out again only by 「再发一次」, never by Enter or 「注入」, and never by itself;
// - it goes out again under its own number, of which the kernel types only one (crates/kernel/src/orchestrator/say.rs), so
//   that nobody has to find out first whether it arrived;
// - an answer that comes after all is still taken in: it says what became of that line and touches nothing newer.
import { create } from 'zustand';
import type { UiError } from '../api/errors.ts';
import { useOfficeStore } from '../store/useOfficeStore.ts';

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

export type Note = Sent & (
  /** The kernel said no. `late`: only after the field had been given back. `doubt`: it was sent before, and that time is still open. */
  | { kind: 'refused'; error: UiError; late: boolean; doubt: boolean }
  /** Nobody knows whether it arrived. `error`: what broke, if anything did. */
  | { kind: 'unsure'; error: UiError | null }
  /** It arrived after all; with the member's process, not necessarily read. */
  | { kind: 'arrived' });

export interface InjectionDraft {
  text: string;
  /** The line on its way whose answer the field waits for. */
  sending: Sent | null;
  slow: boolean;
  note: Note | null;
  /** About an earlier line than `note`. */
  earlier: Note | null;
  /** Lines that may have arrived; none of them goes out again without being asked for. */
  open: Sent[];
  /** The latest one that the kernel took while the field waited for it. */
  taken: number;
  /** Counts how often `note` was said, so that it is read out and shown again. */
  said: number;
}

const EMPTY: InjectionDraft = { text: '', sending: null, slow: false, note: null, earlier: null, open: [], taken: 0, said: 0 };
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
  return { headline: `没等到回音，还不知道${quoted(text)}有没有送到`, hint: '可以放心原样再发一次：要是它其实已经送到，成员也不会收到第二遍。' };
}

/** Where the form is not on the screen, the bar under the top bar says it. */
function sayInBar(key: string, error: UiError) {
  if (!shown.has(key)) useOfficeStore.setState({ errorBanner: error.headline, errorDetail: error });
}

export const arrivedWords = ({ id, text }: Sent, taken: number) => taken > id
  ? `上一句${quoted(text)}其实也送到了，它和后来发的那句都在成员手里。`
  : `刚才那条${quoted(text)}已经交到成员手里了，不用重发。`;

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
const newLine = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, '0')).join('');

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
  // Refused, it keeps its number as well: whatever went wrong, the kernel then types it once.
  const refused = [draft.note, draft.earlier].find((n) => n?.kind === 'refused' && n.text === text);
  const one: Sent = { id, line: (maybe ?? refused)?.line ?? newLine(), text };
  change(key, { sending: one, slow: false, note: null, earlier: null });
  timers.set(id, [
    injectionClock.after(SLOW_AFTER_MS, () => { if (now(key).sending?.id === id) change(key, { slow: true }); }),
    injectionClock.after(ANSWER_LIMIT_MS, () => { if (now(key).sending?.id === id) stopWaiting(key); }),
  ]);
  let why: UiError | null = null;
  const taken = await useOfficeStore.getState().interveneThread(threadId, { action: 'input', input: text, inputId: one.line }, (failure) => { why = failure; return true; });
  stopClock(id);
  settle(key, one, taken ? null : why);
}

function settle(key: string, one: Sent, why: UiError | null) {
  const draft = now(key);
  const waited = draft.sending?.id === one.id;
  // Another time that this line was sent has already said that it arrived.
  if (!waited && !draft.open.some((o) => o.id === one.id)) return;
  shown.get(key)?.before();
  if (!why) arrived(key, one);
  // Nobody knows any better than before; without a wait to end there is nothing new to say.
  else if (waited || !why.unsure) failed(key, one, why, waited);
}

function arrived(key: string, one: Sent) {
  const draft = now(key);
  const open = draft.open.filter((o) => o.line !== one.line);
  if (draft.sending?.line === one.line) {
    // The field waits for this line, be it for the answer to another time that it was sent: it is there, once.
    stopClock(draft.sending.id);
    // What is cleared is what was sent: the field could not be written in. An earlier line that arrived too is still told.
    const [note = null, earlier = null] = [draft.note, draft.earlier].filter((n) => n?.kind === 'arrived');
    change(key, { ...EMPTY, open, note, earlier, taken: draft.sending.id, said: draft.said });
    // A form that closes would take that with it.
    if (!note) shown.get(key)?.sent();
    return;
  }
  const note: Note = { kind: 'arrived', ...one };
  // Cleared only if the field still holds just that line and nothing is on its way.
  const text = !draft.sending && draft.text.trim() === one.text ? '' : draft.text;
  if (draft.sending || (draft.note && draft.note.line !== one.line)) change(key, { earlier: note, open, text });
  else say(key, note, { open, text });
  if (draft.taken > one.id) sayInBar(key, { headline: arrivedWords(one, draft.taken), hint: '', raw: '', known: true, report: false, unsure: false });
}

function failed(key: string, one: Sent, why: UiError, waited: boolean) {
  const draft = now(key);
  const others = draft.open.filter((o) => o.id !== one.id);
  // The same line is on its way once more: that answer will tell.
  if (!waited && draft.sending?.line === one.line) return change(key, { open: others });
  const open = why.unsure ? [...others, one] : others;
  const note: Note = why.unsure
    ? { kind: 'unsure', ...one, error: why }
    : { kind: 'refused', ...one, error: why, late: !waited, doubt: others.some((o) => o.line === one.line) };
  if (waited) say(key, note, { sending: null, slow: false, open });
  else if (draft.sending || (draft.note && draft.note.line !== one.line)) change(key, { earlier: note, open });
  else say(key, note, { open });
  sayInBar(key, note.kind === 'unsure' ? { ...why, ...unsureWords(note) } : why);
}
