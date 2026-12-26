// The room's decor (blocks U3, U3b): what the company uses is the kernel's `layout.decor`, read from the world store,
// so a choice made here, in another window or before a reload shows by itself. On top of it, the one thing the shop
// shows just to look at (「看看效果」): only the picture, never stored or sent.
import { useMemo, useSyncExternalStore } from 'react';
import type { DecorSlot } from '@agent-office/shared/world';
import { useWorldLayout } from '../../world/hooks.ts';
import type { DecorChoice } from '../logic/decor.ts';
import { decorChoiceOf } from '../logic/itemPreview.ts';

export interface DecorPreview { slot: DecorSlot; assetKey: string }

let preview: readonly DecorPreview[] = [];
const listeners = new Set<() => void>();

/** Shows one piece of decor (or those of a whole set) in the room until cleared (null). */
export function setDecorPreview(next: DecorPreview | readonly DecorPreview[] | null): void {
  const list = next === null ? [] : 'slot' in next ? [next] : next;
  if (list.length === preview.length && list.every((p, i) => p.slot === preview[i].slot && p.assetKey === preview[i].assetKey)) return;
  preview = list;
  for (const l of listeners) l();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** The decor keys to draw. A new object only when a key changes: moving a sofa does not paint the floor again. */
export function useRoomDecor(): DecorChoice {
  const inUse = useWorldLayout()?.decor;
  const looking = useSyncExternalStore(subscribe, () => preview, () => preview);
  const next = decorChoiceOf(inUse, looking);
  const { floor, wall, light, window } = next;
  return useMemo(() => ({ floor, wall, light, window }), [floor, wall, light, window]);
}
