// 「穿上整套」 as one action (block SW-C): the kernel has no route that changes several places at once, so the pieces go
// one after the other, and unless all of them work everything that was changed goes back to what it was. A change
// lives here and not in the panel, because closing the panel must not leave somebody half dressed: cancel() stops
// after the piece on its way and puts the old look back. No request is waited for longer than a time limit: one
// without an answer counts as one that failed, and what the kernel has is read before it is said how it ended. One
// change per member at a time. No React; test/office3d/outfitChange.test.ts. The store it writes through is
// world/store.ts (ui/WardrobePanel.tsx passes it in).
import type { EquipmentSlot } from '@agent-office/shared';
import type { EquipOutcome } from '../../world/store.ts';

export interface OutfitPiece { slot: EquipmentSlot; ownedId: string; name: string }

export interface OutfitStore {
  /** `signal`: nobody waits for the answer any more. */
  equip(agentId: string, slot: EquipmentSlot, ownedId: string, signal: AbortSignal): Promise<EquipOutcome>;
  unequip(agentId: string, slot: EquipmentSlot, signal: AbortSignal): Promise<EquipOutcome>;
  /** The copy the member has in a place now, null: nothing. */
  worn(agentId: string, slot: EquipmentSlot): string | null;
  /** The copies the member has on according to the kernel, asked just now; null: it did not say. */
  stored(agentId: string, signal: AbortSignal): Promise<Partial<Record<EquipmentSlot, string>> | null>;
}

/** Calls `run` after `ms`; the answer calls that off. Tests bring their own clock. */
export type After = (ms: number, run: () => void) => () => void;
const timer: After = (ms, run) => {
  const t = setTimeout(run, ms);
  return () => clearTimeout(t);
};

/** A piece is waited for this long; the kernel is on this computer and takes milliseconds. */
export const ANSWER_MS = 10_000;
/** Once it is called off, the piece on its way gets this much more. */
export const CALLED_OFF_MS = 2_000;
/** Each step of going back: putting the places back, and looking at what the kernel has. */
export const BACK_MS = 5_000;

const NO_ANSWER: Extract<EquipOutcome, { ok: false }> = { ok: false, error: { kind: 'network', timedOut: true, message: 'no answer in time' } };

/** Whether it was called off, and who wants to know at that moment. */
interface Off { called: boolean; heard: (() => void) | null }

/** What `ask` answers, or null when that takes longer than `ms` (or CALLED_OFF_MS from when it is called off). */
function within<T>(after: After, ms: number, ask: (signal: AbortSignal) => Promise<T>, off?: Off): Promise<T | null> {
  return new Promise(resolve => {
    const abort = new AbortController();
    const waits: Array<() => void> = [];
    const done = (value: T | null) => {
      for (const stop of waits) stop();
      if (off) off.heard = null;
      resolve(value);
    };
    const tooLate = () => {
      done(null);
      abort.abort();
    };
    waits.push(after(ms, tooLate));
    if (off) off.heard = () => { waits.push(after(CALLED_OFF_MS, tooLate)); };
    ask(abort.signal).then(done, () => done(null));
  });
}

export type OutfitEnd =
  /** Everything is on. */
  | { kind: 'worn' }
  /** Everything is as it was before. `piece`: what did not work; null: it was called off. */
  | { kind: 'restored'; piece: string | null; reason: string | null }
  /**
   * Not even going back worked (the connection is gone): these places may still have the new pieces.
   * `unanswered`: the kernel did not say what is on, so nobody knows whether they have.
   */
  | { kind: 'stuck'; piece: string | null; reason: string | null; left: string[]; unanswered?: true };

export interface OutfitChange { setId: string; cancel: () => void; end: Promise<OutfitEnd> }

const running = new Map<string, OutfitChange>();
const listeners = new Set<() => void>();
const tell = () => { for (const l of listeners) l(); };

export function onOutfitChange(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

/** The outfit a member is changing into (or back out of) at this moment. */
export function outfitUnderway(agentId: string): string | null {
  return running.get(agentId)?.setId ?? null;
}

/** Calls off the change of a member; nothing happens when there is none. */
export function cancelOutfit(agentId: string): void {
  running.get(agentId)?.cancel();
}

/** Starts it; null when this member is changing already (a second click does nothing). */
export function startOutfit(
  store: OutfitStore, agentId: string, setId: string, pieces: readonly OutfitPiece[], say: (error: Extract<EquipOutcome, { ok: false }>['error']) => string,
  after: After = timer,
): OutfitChange | null {
  if (running.has(agentId)) return null;
  const off: Off = { called: false, heard: null };
  const change: OutfitChange = {
    setId,
    cancel: () => {
      if (off.called) return;
      off.called = true;
      off.heard?.();
    },
    // A breath later, so that `running` knows it before the first request.
    end: Promise.resolve().then(() => dress(store, agentId, pieces, say, off, after)).finally(() => {
      running.delete(agentId);
      tell();
    }),
  };
  running.set(agentId, change);
  tell();
  return change;
}

type Changed = OutfitPiece & { before: string | null; unsure: boolean };

async function dress(store: OutfitStore, agentId: string, pieces: readonly OutfitPiece[], say: Parameters<typeof startOutfit>[4], off: Off, after: After): Promise<OutfitEnd> {
  const changed: Changed[] = [];
  let stop: { piece: string | null; reason: string | null } | null = null;
  // Some request got no answer in time, so what the kernel has is read before anything is said about it.
  let late = false;
  for (const piece of pieces) {
    if (off.called) {
      stop = { piece: null, reason: null };
      break;
    }
    const before = store.worn(agentId, piece.slot);
    const outcome = await within(after, ANSWER_MS, signal => store.equip(agentId, piece.slot, piece.ownedId, signal), off) ?? NO_ANSWER;
    if (outcome.ok) changed.push({ ...piece, before, unsure: false });
    else {
      if (outcome === NO_ANSWER) late = true;
      // Refused: nothing happened. No proper answer: it may have happened, so that place is put back as well.
      if (outcome.error.kind === 'network' || outcome.error.kind === 'http') changed.push({ ...piece, before, unsure: true });
      // Whoever called it off knows why it did not go on.
      stop = off.called && outcome === NO_ANSWER ? { piece: null, reason: null } : { piece: piece.name, reason: say(outcome.error) };
      break;
    }
  }
  if (!stop) return { kind: 'worn' };

  /** Puts these places back, all at once so that one without an answer holds up no other; those not known to be back. */
  const putBack = async (places: readonly Changed[]): Promise<Changed[]> => {
    const back = await Promise.all(places.map(({ slot, before }) => within(after, BACK_MS, signal => (before ? store.equip(agentId, slot, before, signal) : store.unequip(agentId, slot, signal)))));
    if (back.includes(null)) late = true;
    return places.filter((_, i) => !back[i]?.ok);
  };
  // Somebody has changed a place since: that is what they want now.
  const mine = changed.reverse().filter(({ slot, ownedId, unsure }) => unsure || store.worn(agentId, slot) === ownedId);
  let left = await putBack(mine);
  if (late) {
    // The late request may still have come through after its place was put back: look, and put it back once more.
    for (let again = true; ; again = false) {
      const now = await within(after, BACK_MS, signal => store.stored(agentId, signal));
      if (!now) return { kind: 'stuck', ...stop, left: (left.length > 0 ? left : mine.filter(p => p.unsure)).map(p => p.name), unanswered: true };
      left = mine.filter(p => now[p.slot] === p.ownedId && p.ownedId !== p.before);
      if (left.length === 0 || !again) break;
      await putBack(left);
    }
  }
  return left.length > 0 ? { kind: 'stuck', ...stop, left: left.map(p => p.name) } : { kind: 'restored', ...stop };
}
