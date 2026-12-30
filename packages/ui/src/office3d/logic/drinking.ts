// Who has the cup at the mouth in the picture right now (the act `sip` of logic/routine.ts, design P12): told by the
// scene (scene/Person.tsx), read by the mood chips over the name tags (hooks/useBubbles.ts). No React, no three.
// test/office3d/bubbles.test.ts.
let drinking: ReadonlySet<string> = new Set();
const listeners = new Set<() => void>();

export function setDrinking(id: string, on: boolean): void {
  if (drinking.has(id) === on) return;
  const next = new Set(drinking);
  if (on) next.add(id);
  else next.delete(id);
  drinking = next;
  for (const listener of [...listeners]) listener();
}

/** The same set until somebody begins or stops. */
export function drinkingNow(): ReadonlySet<string> {
  return drinking;
}

export function subscribeDrinking(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
