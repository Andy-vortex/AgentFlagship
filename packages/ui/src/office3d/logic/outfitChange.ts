// 「穿上整套」 as one action (block SW-C): the kernel has no route that changes several places at once, so the pieces go
// one after the other, and unless all of them work everything that was changed goes back to what it was. A change
// lives here and not in the panel, because closing the panel must not leave somebody half dressed: cancel() stops
// after the piece on its way and puts the old look back. One change per member at a time. No React;
// test/office3d/outfitChange.test.ts. The store it writes through is world/store.ts (ui/WardrobePanel.tsx passes it in).
import type { EquipmentSlot } from '@agent-office/shared';
import type { EquipOutcome } from '../../world/store.ts';

export interface OutfitPiece { slot: EquipmentSlot; ownedId: string; name: string }

export interface OutfitStore {
  equip(agentId: string, slot: EquipmentSlot, ownedId: string): Promise<EquipOutcome>;
  unequip(agentId: string, slot: EquipmentSlot): Promise<EquipOutcome>;
  /** The copy the member has in a place now, null: nothing. */
  worn(agentId: string, slot: EquipmentSlot): string | null;
}

export type OutfitEnd =
  /** Everything is on. */
  | { kind: 'worn' }
  /** Everything is as it was before. `piece`: what did not work; null: it was called off. */
  | { kind: 'restored'; piece: string | null; reason: string | null }
  /** Not even going back worked (the connection is gone): these places may still have the new pieces. */
  | { kind: 'stuck'; piece: string | null; reason: string | null; left: string[] };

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
): OutfitChange | null {
  if (running.has(agentId)) return null;
  let cancelled = false;
  const change: OutfitChange = {
    setId,
    cancel: () => { cancelled = true; },
    // A breath later, so that `running` knows it before the first request.
    end: Promise.resolve().then(() => dress(store, agentId, pieces, say, () => cancelled)).finally(() => {
      running.delete(agentId);
      tell();
    }),
  };
  running.set(agentId, change);
  tell();
  return change;
}

async function dress(store: OutfitStore, agentId: string, pieces: readonly OutfitPiece[], say: Parameters<typeof startOutfit>[4], cancelled: () => boolean): Promise<OutfitEnd> {
  const changed: Array<OutfitPiece & { before: string | null; unsure: boolean }> = [];
  let stop: { piece: string | null; reason: string | null } | null = null;
  for (const piece of pieces) {
    if (cancelled()) {
      stop = { piece: null, reason: null };
      break;
    }
    const before = store.worn(agentId, piece.slot);
    const outcome = await store.equip(agentId, piece.slot, piece.ownedId);
    if (outcome.ok) changed.push({ ...piece, before, unsure: false });
    else {
      // Refused: nothing happened. No proper answer: it may have happened, so that place is put back as well.
      if (outcome.error.kind === 'network' || outcome.error.kind === 'http') changed.push({ ...piece, before, unsure: true });
      stop = { piece: piece.name, reason: say(outcome.error) };
      break;
    }
  }
  if (!stop) return { kind: 'worn' };
  const left: string[] = [];
  for (const { slot, ownedId, name, before, unsure } of changed.reverse()) {
    // Somebody has changed this place since: that is what they want now.
    if (!unsure && store.worn(agentId, slot) !== ownedId) continue;
    const back = before ? await store.equip(agentId, slot, before) : await store.unequip(agentId, slot);
    if (!back.ok) left.push(name);
  }
  return left.length > 0 ? { kind: 'stuck', ...stop, left } : { kind: 'restored', ...stop };
}
