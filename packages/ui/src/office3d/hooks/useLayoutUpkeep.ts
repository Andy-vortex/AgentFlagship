// What the 3D view does for the office's layout by itself, while it is open (block U5):
// - moves furniture an older version arranged into the kernel's layout, once (logic/legacyPlacements.ts);
// - after the office grew or got a facility, or a piece got another size, puts pieces away that no longer fit where they
//   stood, and says so each time (logic/putAwayTries.ts, logic/layoutShown.ts outgrownPieces; the kernel leaves them for the interface).
// Neither runs for a picture that is not the company's own office (the screenshot driver's level switch).
import { useCallback, useEffect, useRef, useState } from 'react';
import { useWorldStore } from '../../world/store.ts';
import type { FurnitureRow } from '../logic/companyFurniture.ts';
import { blockedCells } from '../logic/furnitureGrid.ts';
import { outgrownBySize, outgrownPieces, rotationOf, withPutAway, type PutAway } from '../logic/layoutShown.ts';
import { createLegacyMover } from '../logic/legacyPlacements.ts';
import { officeLevelOf } from '../logic/officeWorld.ts';
import type { OfficePlan } from '../logic/officePlan.ts';
import { PutAwayTries, pressedByFacility } from '../logic/putAwayTries.ts';
import type { Arrangement } from './useArrangement';

export interface LayoutUpkeep {
  /** The pieces put away because they no longer fit, until dismissed or put out again. */
  putAway: readonly PutAway[];
  dismiss: () => void;
}

export function useLayoutUpkeep(arrangement: Arrangement, rows: readonly FurnitureRow[], plan: OfficePlan): LayoutUpkeep {
  const { legacy, forgetLegacy, loaded } = arrangement;
  const layout = useWorldStore(s => s.layout);
  const changes = useWorldStore(s => s.layoutSave.changes);
  const settled = useWorldStore(s => s.status === 'ready' && !s.syncing && s.catalog !== null);
  const level = useWorldStore(s => officeLevelOf(s.inventory));
  const ready = settled && plan.level === level;
  const [putAway, setPutAway] = useState<readonly PutAway[]>([]);

  const now = useRef({ legacy, rows, ready, loaded, open: true });
  useEffect(() => { now.current = { legacy, rows, ready, loaded, open: true }; });
  useEffect(() => () => { now.current = { ...now.current, open: false }; }, []);

  // One per opening of the view: a piece that did not go through is tried again the next time.
  const mover = useRef<ReturnType<typeof createLegacyMover> | null>(null);
  useEffect(() => {
    if (!ready || !loaded || !legacy.length) return;
    mover.current ??= createLegacyMover({
      read: () => {
        const { legacy, rows, ready, loaded, open } = now.current;
        const { layout, layoutSave } = useWorldStore.getState();
        if (!open || !ready || !loaded || !layout) return null;
        return { legacy, rows, stored: layout, pending: new Set(layoutSave.changes.flatMap(c => ('ownedId' in c ? [c.ownedId] : []))) };
      },
      place: p => useWorldStore.getState().placeFurniture(p.ownedId, { col: p.col, row: p.row, rotation: rotationOf(p.turns) }, { quiet: true }),
      forget: ownedId => {
        // Not again before the page has shown it gone.
        now.current = { ...now.current, legacy: now.current.legacy.filter(p => p.ownedId !== ownedId) };
        return forgetLegacy(ownedId);
      },
    });
    void mover.current.run();
  }, [ready, loaded, legacy, rows, layout, changes, forgetLegacy]);

  const [tries] = useState(() => new PutAwayTries());
  useEffect(() => {
    if (!ready || !layout) return;
    const moving = new Set(changes.flatMap(c => ('ownedId' in c ? [c.ownedId] : [])));
    const refused = outgrownPieces(rows, layout).filter(r => !moving.has(r.ownedId));
    if (!refused.length) return;
    const blocked = blockedCells(plan);
    const resized = new Set(refused.filter(r => outgrownBySize(r, plan, blocked)));
    // The first room has not grown: there only a piece's own new size counts.
    const gone = tries.begin(plan, refused.filter(r => plan.level >= 1 || resized.has(r)));
    if (!gone.length) return;
    const pieces = gone.map(r => ({ ownedId: r.ownedId, name: r.item.name, resized: resized.has(r), facility: !resized.has(r) && pressedByFacility(r, plan) }));
    void Promise.all(gone.map(r => useWorldStore.getState().putAwayFurniture(r.ownedId, { quiet: true })))
      .then(done => {
        const away = pieces.filter((_, i) => done[i].ok);
        for (const p of away) tries.done(plan, p.ownedId);
        if (away.length) setPutAway(before => withPutAway(before, away));
      });
  }, [ready, layout, changes, rows, plan, tries]);

  // Put out again: it is not in the store room any more, so the notice no longer says so.
  if (putAway.some(p => layout?.placements.some(s => s.ownedId === p.ownedId))) {
    setPutAway(putAway.filter(p => !layout?.placements.some(s => s.ownedId === p.ownedId)));
  }

  return { putAway, dismiss: useCallback(() => setPutAway([]), []) };
}
