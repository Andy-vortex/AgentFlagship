// Moving furniture arranged with an older version into the kernel's layout, once (block U5). Older versions kept
// every placement in the 3D settings (/api/office3d/diy-config) as an item `af-office:grid:<owned id>`
// (logic/furnitureGrid.ts). The rules:
// - one piece at a time: put it where it stood through the kernel's route, and only when the kernel has it is the
//   old entry removed. Whatever goes wrong in between, the piece is still in one of the two places;
// - it can run any number of times: a piece the kernel already has only loses its old entry (the kernel's place
//   wins), nothing is placed twice;
// - a piece that cannot be moved now (no answer, refused, no longer fits the room) keeps its old entry, still shows
//   where it stood (or as 「原来的位置放不下了」) and is tried again the next time the 3D view opens;
// - entries for things the company does not own (another world's) and hidden ones are left alone.
// Pure (no React, no store); hooks/useLayoutUpkeep.ts wires it, test/office3d/legacyPlacements.test.ts runs it.
import type { WorldLayout } from '@agent-office/shared';
import type { LayoutOutcome } from '../../world/layoutQueue.ts';
import type { FurnitureRow } from './companyFurniture.ts';
import type { GridPlacement } from './furnitureGrid.ts';

export type LegacyStep =
  /** The kernel has the piece: the old entry has done its work. */
  | { kind: 'forget'; ownedId: string }
  | { kind: 'move'; placement: GridPlacement };

export interface LegacyView {
  legacy: readonly GridPlacement[];
  /** The kernel's layout itself, without changes on their way. */
  stored: Pick<WorldLayout, 'placements'>;
  /** Pieces with a change on its way (the user is moving them): left alone until it has landed. */
  pending: ReadonlySet<string>;
  /** The company's furniture as shown, with what is wrong with each place (companyFurniture). */
  rows: readonly FurnitureRow[];
}

export function legacySteps({ legacy, stored, pending, rows }: LegacyView): LegacyStep[] {
  const kernelHas = new Set(stored.placements.map(p => p.ownedId));
  const byId = new Map(rows.map(r => [r.ownedId, r]));
  return legacy.flatMap((placement): LegacyStep[] => {
    const { ownedId } = placement;
    if (pending.has(ownedId)) return [];
    if (kernelHas.has(ownedId)) return [{ kind: 'forget', ownedId }];
    const row = byId.get(ownedId);
    // Not in the room any more: the kernel would refuse it too. The panel shows it with 重新摆一下.
    if (!row || row.problem === 'outside' || row.problem === 'blocked') return [];
    return [{ kind: 'move', placement }];
  });
}

export interface LegacyMoverIo {
  /** null: not now (nothing read yet, the view closed, no world). */
  read(): LegacyView | null;
  place(placement: GridPlacement): Promise<LayoutOutcome>;
  /** Removes the old entry; false when it could not be removed now. */
  forget(ownedId: string): boolean;
}

/** Tries for one piece when the office is being rearranged elsewhere at the same time. */
export const LEGACY_CONFLICT_TRIES = 3;

export function createLegacyMover(io: LegacyMoverIo) {
  /** Pieces that did not go through: not again until the next mover (the next time the view opens). */
  const givenUp = new Set<string>();
  const conflicts = new Map<string, number>();
  let running = false;

  /** Moves what can be moved now; calls while it runs do nothing (it reads the state anew before each piece). */
  async function run(): Promise<void> {
    if (running) return;
    running = true;
    try {
      for (;;) {
        const view = io.read();
        const step = view && legacySteps(view).find(s => !givenUp.has(s.kind === 'move' ? s.placement.ownedId : s.ownedId));
        if (!step) return;
        if (step.kind === 'forget') {
          if (!io.forget(step.ownedId)) givenUp.add(step.ownedId);
          continue;
        }
        const { ownedId } = step.placement;
        const outcome = await io.place(step.placement);
        if (outcome.ok) {
          // The kernel took it: from here on its layout says where the piece is (also that it is away).
          if (!io.forget(ownedId)) givenUp.add(ownedId);
          continue;
        }
        if (outcome.reason !== 'refused') {
          if (outcome.reason === 'dropped') return; // another world
          continue; // the user moved it meanwhile: read again
        }
        const tries = (conflicts.get(ownedId) ?? 0) + 1;
        conflicts.set(ownedId, tries);
        if (!outcome.conflict || tries >= LEGACY_CONFLICT_TRIES) givenUp.add(ownedId);
      }
    } finally {
      running = false;
    }
  }
  return { run };
}
