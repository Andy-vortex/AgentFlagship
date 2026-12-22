// Who is mad about pets (design 3.4, 宠物控). The habit of a member comes from block U8 (logic/habits.ts), which this
// block does not have: until the view hands in its map of habits, nobody is. What pets do about it: logic/pets.ts.
/** `habits`: member id to the id of the habit. */
export function petLovers(ids: readonly string[], habits?: ReadonlyMap<string, string>): ReadonlySet<string> {
  return new Set(ids.filter(id => habits?.get(id) === 'pets'));
}

/** Test only: `window.__AO_OFFICE3D_PET_LOVERS__` set before the view opens, an array of member ids. null: not set. */
export function petLoversOverride(globalObject: unknown): ReadonlySet<string> | null {
  const raw = (globalObject as { __AO_OFFICE3D_PET_LOVERS__?: unknown } | undefined)?.__AO_OFFICE3D_PET_LOVERS__;
  return Array.isArray(raw) ? new Set(raw.filter((id): id is string => typeof id === 'string')) : null;
}
