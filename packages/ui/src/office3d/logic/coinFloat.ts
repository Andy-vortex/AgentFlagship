// Payday in the 3D office (block B16, design 2.3 and 6.6): which members get a 「+270」 coin float over
// their head, and for how long. Pure: the view hands in "now", reduced motion and the emote player.
import type { LedgerEntry } from '@agent-office/shared';

/** How long a coin float stays over a head. */
export const COIN_FLOAT_MS = 2000;

export interface CoinFloatItem {
  agentId: string;
  /** What is written: the member's share (the kernel's memberDelta); several salaries at once are added up for display. */
  amount: number;
  /** Bumped when the float restarts, so the view replays its rise. */
  startedAt: number;
  until: number;
}

export interface CoinFloatOptions {
  /** prefers-reduced-motion: no floats and no emotes (design 2.7), the toast says it all. */
  reduced: boolean;
  /**
   * Plays emote-yes on the member (personMotion playEmote). False when the member is not drawn in the 3D
   * office (or the scene refused it under reduced motion): then that member gets no float either.
   */
  play: (agentId: string) => boolean;
}

/** Floats still on screen at `now`. */
export function liveCoinFloats(active: readonly CoinFloatItem[], now: number): CoinFloatItem[] {
  return active.filter((f) => now < f.until);
}

/**
 * The floats after a live ledger announcement at `now`. Each paid member drawn in the scene nods
 * (emote-yes) and gets one float with the sum of their shares in this announcement; a member whose
 * float is still up gets it restarted with the new amount added. Purchases change nothing.
 */
export function addCoinFloats(active: readonly CoinFloatItem[], entries: readonly LedgerEntry[], now: number, options: CoinFloatOptions): CoinFloatItem[] {
  const live = liveCoinFloats(active, now);
  if (options.reduced) return live;
  const paid = new Map<string, number>();
  for (const e of entries) {
    if (e.kind !== 'salary' || e.agentId === null || !Number.isFinite(e.memberDelta)) continue;
    paid.set(e.agentId, (paid.get(e.agentId) ?? 0) + e.memberDelta);
  }
  let next = live;
  for (const [agentId, amount] of paid) {
    if (!options.play(agentId)) continue;
    const current = next.find((f) => f.agentId === agentId);
    const float: CoinFloatItem = { agentId, amount: (current?.amount ?? 0) + amount, startedAt: now, until: now + COIN_FLOAT_MS };
    next = current ? next.map((f) => (f === current ? float : f)) : [...next, float];
  }
  return next;
}

/**
 * The members a live announcement pays, each once, in order. The view lets these nod (playEmote) once, before
 * updating its state, and then passes the result to addCoinFloats as `play`: a state updater may run twice
 * (React's strict mode), a nod must not (review round 3, N8).
 */
export function paidMembers(entries: readonly LedgerEntry[]): string[] {
  const out: string[] = [];
  for (const e of entries) {
    if (e.kind !== 'salary' || e.agentId === null || !Number.isFinite(e.memberDelta)) continue;
    if (!out.includes(e.agentId)) out.push(e.agentId);
  }
  return out;
}
