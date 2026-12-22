// Changes of the office's layout (furniture placements and the decor in use) on their way to the kernel.
// The rules, without React or zustand (store.ts wires them, test/world-layout.test.ts runs them alone):
// - one request at a time, in order: every placement names the layout revision it was decided on
//   (WorldLayout.revision), and that is the one the previous answer brought;
// - a newer change of the same piece or decor place replaces one that has not been sent yet, so pressing an
//   arrow ten times does not send ten requests;
// - what the page shows is the kernel's layout with the waiting changes on top (replayLayout);
// - an unknown result (no answer, a 5xx) keeps the change and tries again after growing pauses, a few times
//   only, then retry() (「再试一次」) tries again. Sending a placement twice is safe: the kernel answers 200
//   for a piece that already stands exactly there;
// - a refusal drops the change and says so (`refused`), and the world is read again. A 409 LAYOUT_CONFLICT
//   means the office was rearranged elsewhere: every placement still waiting was decided on the old picture,
//   so all of them are dropped and named, never written over what the other page did.
import type { DecorSlot, FurnitureRotation, WorldLayout, WorldLayoutResponse } from '@agent-office/shared';
import type { WorldApiError, WorldResult } from './api.ts';
import { purchaseResultUnknown } from './purchaseIntents.ts';

export type LayoutChange =
  | { kind: 'place'; ownedId: string; itemId: string; col: number; row: number; rotation: FurnitureRotation }
  | { kind: 'putAway'; ownedId: string; itemId: string }
  | { kind: 'chooseDecor'; slot: DecorSlot; ownedId: string; itemId: string; assetKey: string }
  | { kind: 'clearDecor'; slot: DecorSlot };

/** A change the kernel did not take. conflict: the office had been rearranged elsewhere meanwhile. */
export interface LayoutRefusal {
  change: LayoutChange;
  error: WorldApiError;
  conflict: boolean;
  /** A piece that already stood in the office: it was being moved, not put out. */
  moving?: true;
}

/** How one change ended. replaced: a newer change of the same thing took its place; dropped: another world. */
export type LayoutOutcome =
  | { ok: true }
  | { ok: false; reason: 'replaced' | 'dropped' }
  | { ok: false; reason: 'refused'; error: WorldApiError; conflict: boolean };

export interface LayoutSaveState {
  /** Changes not stored yet, in order; shown on top of the kernel's layout. */
  changes: readonly LayoutChange[];
  /** The last request got no clear answer; its change (and the ones after it) wait. */
  failed: boolean;
  /** After such a failure: another try is scheduled by itself. */
  retrying: boolean;
  /** Changes that were refused, until the next change or dismissRefused(). */
  refused: readonly LayoutRefusal[];
}

export const NO_LAYOUT_CHANGES: LayoutSaveState = { changes: [], failed: false, retrying: false, refused: [] };

/** Pauses before the automatic retries, the same as for the 3D settings (office3d/logic/arrangementSync.ts). */
export const LAYOUT_RETRY_MS: readonly number[] = [2000, 5000, 15000, 30000];

export interface LayoutIo {
  send(change: LayoutChange, revision: number): Promise<WorldResult<WorldLayoutResponse>>;
  /** Revision of the newest layout from the kernel. */
  revision(): number;
  /** Whether a piece stands in the newest layout from the kernel. */
  stands(ownedId: string): boolean;
  /** The new save state, with the kernel's new layout when one was answered: shown together, in one step. */
  publish(state: LayoutSaveState, layout?: WorldLayout): void;
  /** Reads the world again. */
  reload(): Promise<void>;
}

export interface LayoutQueue {
  /** quiet: a refusal is only told to the caller, not listed in `refused` (the move of old arrangements). */
  commit(change: LayoutChange, options?: { quiet?: boolean }): Promise<LayoutOutcome>;
  /** Sends the waiting changes now, with a fresh round of automatic retries. */
  retry(): void;
  dismissRefused(): void;
  /** Another world, or no world: everything waiting belongs to the old one and is dropped. */
  reset(): void;
}

interface Entry { change: LayoutChange; quiet: boolean; done: (outcome: LayoutOutcome) => void }

/** What a change is about: a piece of furniture or a decor place. */
export function layoutTarget(change: LayoutChange): string {
  return change.kind === 'place' || change.kind === 'putAway' ? 'piece:' + change.ownedId : 'decor:' + change.slot;
}

/** The kernel's layout with the waiting changes on top; the same object when there are none. */
export function replayLayout(layout: WorldLayout, changes: readonly LayoutChange[]): WorldLayout {
  if (!changes.length) return layout;
  let placements = layout.placements;
  const decor = { ...layout.decor };
  for (const c of changes) {
    if (c.kind === 'place') {
      const next = { ownedId: c.ownedId, itemId: c.itemId, col: c.col, row: c.row, rotation: c.rotation };
      placements = placements.some((p) => p.ownedId === c.ownedId)
        ? placements.map((p) => (p.ownedId === c.ownedId ? next : p)) : [...placements, next];
    } else if (c.kind === 'putAway') placements = placements.filter((p) => p.ownedId !== c.ownedId);
    else if (c.kind === 'chooseDecor') decor[c.slot] = { ownedId: c.ownedId, itemId: c.itemId, assetKey: c.assetKey };
    else delete decor[c.slot];
  }
  return { ...layout, placements, decor };
}

export function createLayoutQueue(io: LayoutIo, options: { retryMs?: readonly number[] } = {}): LayoutQueue {
  const retryMs = options.retryMs ?? LAYOUT_RETRY_MS;
  let entries: Entry[] = [];
  let refused: LayoutRefusal[] = [];
  let failed = false;
  /** One loop sends at a time; `sending` is the change on its way (it cannot be replaced any more). */
  let running = false;
  let sending: Entry | null = null;
  let retries = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  /** Bumped by reset(): the answer to a request of an older world changes nothing. */
  let epoch = 0;

  const publish = (layout?: WorldLayout) =>
    io.publish({ changes: entries.map((e) => e.change), failed, retrying: timer !== null, refused }, layout);
  const clearTimer = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  };

  async function run(): Promise<void> {
    if (running) return;
    running = true;
    clearTimer();
    const at = epoch;
    while (entries.length) {
      const entry = entries[0];
      const revision = io.revision();
      sending = entry;
      const result = await io.send(entry.change, revision);
      if (at !== epoch) return;
      sending = null;
      if (result.ok) {
        entries = entries.filter((e) => e !== entry);
        failed = false;
        retries = 0;
        publish(result.value.layout);
        entry.done({ ok: true });
        continue;
      }
      const error = result.error;
      // A kernel without the layout routes (404 without a code, 501) will not grow them: refused, not retried.
      if (error.kind !== 'unavailable' && purchaseResultUnknown(error)) {
        failed = true;
        const pause = retryMs[retries];
        if (pause !== undefined) {
          retries += 1;
          timer = setTimeout(() => { timer = null; void run(); }, pause);
        }
        running = false;
        publish();
        return;
      }
      const conflict = error.kind === 'world' && error.code === 'LAYOUT_CONFLICT';
      const gone = conflict ? entries.filter((e) => e.change.kind === 'place') : [entry];
      entries = entries.filter((e) => !gone.includes(e));
      failed = false;
      retries = 0;
      // Named once per piece: a newer change of the same piece may have been waiting behind the refused one.
      const told = new Map(gone.filter((e) => !e.quiet).map((e) => [layoutTarget(e.change), {
        change: e.change, error, conflict, ...(e.change.kind === 'place' && io.stands(e.change.ownedId) ? { moving: true as const } : {}),
      }]));
      refused = [...refused, ...told.values()];
      publish();
      await io.reload();
      // The snapshot may have been on its way since before the other page's change: then once more.
      if (conflict && at === epoch && io.revision() === revision) await io.reload();
      for (const e of gone) e.done({ ok: false, reason: 'refused', error, conflict });
      if (at !== epoch) return;
    }
    running = false;
  }

  return {
    commit(change, { quiet = false } = {}) {
      return new Promise((done) => {
        const target = layoutTarget(change);
        const replaced = entries.filter((e) => e !== sending && layoutTarget(e.change) === target);
        entries = [...entries.filter((e) => !replaced.includes(e)), { change, quiet, done }];
        if (!quiet) refused = [];
        publish();
        for (const e of replaced) e.done({ ok: false, reason: 'replaced' });
        void run();
      });
    },
    retry() {
      if (!entries.length) return;
      retries = 0;
      void run();
    },
    dismissRefused() {
      if (!refused.length) return;
      refused = [];
      publish();
    },
    reset() {
      const told = entries.length > 0 || refused.length > 0;
      epoch += 1;
      clearTimer();
      running = false;
      sending = null;
      retries = 0;
      failed = false;
      refused = [];
      const gone = entries;
      entries = [];
      if (told) publish();
      for (const e of gone) e.done({ ok: false, reason: 'dropped' });
    },
  };
}
