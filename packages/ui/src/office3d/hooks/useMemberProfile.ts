// Profile of a member (display name, real tool name, avatar, look). The display name here is the tool's own
// name; Office3DView puts the world display names on top (useWorldMemberNames). The look comes from the member's world profile when there is one
// (setWorldLooks) and otherwise from the member id, so it stays the same across sessions; by default
// members on screen share a character model only when all 8 are in use.
import { useMemo, useSyncExternalStore } from 'react';
import type { MemberAid, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
import { getCliTheme } from '../../utils/cliTheme';
import { useOfficeStore } from '../../store/useOfficeStore';
import {
  characterModelOf, looksOverride, resolveAppearance, resolveAppearances, type Appearance, type LookPlace, type LookProfile,
} from '../logic/appearance.ts';
import { buildProfile, type MemberProfile } from '../logic/profile.ts';

type DrawnProfile = LookProfile & { aid?: MemberAid };

interface Looks {
  profiles: ReadonlyMap<string, DrawnProfile>;
  catalog?: ReadonlyMap<string, Pick<WorldCatalogItem, 'id' | 'assetKey'>>;
}

const EMPTY: Looks = { profiles: new Map() };
let worldLooks: Looks | null = null;
let demoLooks: Looks | null = null;
const listeners = new Set<() => void>();

/**
 * The data entry for looks. Called by connectWorldLooks (hooks/useWorldLooks.ts, mounted by Office3DView):
 * it subscribes to the world store (world/store.ts subscribeWorldLooks) while a 3D office is open and passes
 * every member profile and the catalog — after each snapshot, MEMBER_PROFILE_UPDATED, equip and catalog
 * change — so a characterKey (a catalog item id) can be turned into its assetKey. The world store itself never
 * imports this file. Profiles of members not on screen are fine; members without a profile get the default
 * look. Replaces whatever was set before; clearWorldLooks undoes it.
 */
export function setWorldLooks(profiles: readonly WorldMemberProfile[], catalog?: readonly WorldCatalogItem[]): void {
  worldLooks = {
    profiles: new Map(profiles.map(p => [p.agentId, p])),
    catalog: catalog ? new Map(catalog.map(i => [i.id, i])) : undefined,
  };
  for (const l of listeners) l();
}

/**
 * Back to no world looks: the world became unavailable, or the 3D office closed. Members then get the
 * default look again (or the test/demo global, see currentLooks). A try-on is dropped as well.
 */
export function clearWorldLooks(): void {
  // A try-on (setLookPreview) belongs to the world it was tried on in: it goes too.
  if (worldLooks === null && preview === null) return;
  worldLooks = null;
  preview = null;
  for (const l of listeners) l();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** World looks when set; otherwise the test/demo global `__AO_OFFICE3D_LOOKS__` (read once); otherwise none. */
function baseLooks(): Looks {
  if (worldLooks) return worldLooks;
  if (!demoLooks) {
    const demo = typeof window === 'undefined' ? null : looksOverride(window);
    demoLooks = demo ? { profiles: new Map(demo.map(p => [p.agentId, p])) } : EMPTY;
  }
  return demoLooks;
}

/** Benchmark mode only (BENCH_CHANGE_EVENT): reads the test/demo global again. */
export function rereadDemoLooks(): void {
  demoLooks = null;
  for (const l of listeners) l();
}

// ---- Trying on (换装, block B15) ----------------------------------------------------------------

/** Something tried on by one member: shown in the 3D office only, never stored or sent. One item, or with `also` a whole outfit. */
export interface LookPreview { agentId: string; place: LookPlace; assetKey: string; also?: ReadonlyArray<{ place: LookPlace; assetKey: string }> }

const everyPiece = (p: LookPreview) => [{ place: p.place, assetKey: p.assetKey }, ...(p.also ?? [])];
const samePreview = (a: LookPreview, b: LookPreview) => a.agentId === b.agentId
  && everyPiece(a).map(x => x.place + ' ' + x.assetKey).join() === everyPiece(b).map(x => x.place + ' ' + x.assetKey).join();

/** The member 「换装」 is open for: they show themselves from the front (logic/wardrobe.ts dressingSpot). */
let dressing: string | null = null;

export function setDressing(agentId: string | null): void {
  if (dressing === agentId) return;
  dressing = agentId;
  for (const l of listeners) l();
}

/** Whether this member is being dressed: 「换装」 is open for them, or they try something on from the shop. */
export function useDressing(agentId: string): boolean {
  const read = () => dressing === agentId || preview?.agentId === agentId;
  return useSyncExternalStore(subscribe, read, read);
}

let preview: LookPreview | null = null;
let previewed: { base: Looks; preview: LookPreview; looks: Looks } | null = null;

/**
 * Shows `assetKey` in `place` on member `agentId` until cleared (null), on top of whatever the world
 * says; the world data is not touched. One preview at a time; a new one replaces the last.
 */
export function setLookPreview(next: LookPreview | null): void {
  if (next === preview || (next && preview && samePreview(next, preview))) return;
  preview = next;
  for (const l of listeners) l();
}

function withPreview(base: Looks, p: LookPreview): Looks {
  const before = base.profiles.get(p.agentId);
  const look: DrawnProfile = {
    ...(before?.aid ? { aid: before.aid } : {}),
    characterKey: before?.characterKey ?? null,
    equipment: { ...(before?.equipment ?? {}) },
  };
  for (const { place, assetKey } of everyPiece(p)) {
    if (place === 'character') look.characterKey = assetKey;
    else look.equipment[place] = { ownedId: 'preview', itemId: assetKey, assetKey };
  }
  const profiles = new Map(base.profiles);
  profiles.set(p.agentId, look);
  return { ...base, profiles };
}

/** The looks to draw: the base looks with the try-on on top (the same object while neither changes). */
function currentLooks(): Looks {
  const base = baseLooks();
  if (!preview) return base;
  if (!previewed || previewed.base !== base || previewed.preview !== preview) previewed = { base, preview, looks: withPreview(base, preview) };
  return previewed.looks;
}

const warned = new Set<string>();
/** A key this build does not know: the default is shown; tell the developer once per key. */
function warnUnknown(key: string, place: LookPlace): void {
  if (!import.meta.env.DEV || warned.has(place + ':' + key)) return;
  warned.add(place + ':' + key);
  console.warn(`[office3d] unknown appearance key for ${place}: ${JSON.stringify(key)}; using the default`);
}

/** The look the 3D office would give one member now (no team-wide character assignment); for tests. */
export function currentLookOf(agentId: string): Appearance {
  const looks = currentLooks();
  return resolveAppearance(looks.profiles.get(agentId), agentId, { catalog: looks.catalog, onUnknown: warnUnknown });
}

function useLooks(): Looks {
  return useSyncExternalStore(subscribe, currentLooks, currentLooks);
}

/**
 * Profiles for the given members. Default characters are assigned across every known agent plus these
 * ids, so a member gets the same person here, in the card and in any other caller.
 */
export function useMemberProfiles(ids: readonly string[], toolNames?: ReadonlyMap<string, string>): Map<string, MemberProfile> {
  const agents = useOfficeStore(s => s.agents);
  const looks = useLooks();
  const key = ids.join('\n');
  return useMemo(() => {
    const list = key ? key.split('\n') : [];
    const all = resolveAppearances([...agents.map(a => a.id), ...list], looks.profiles, { catalog: looks.catalog, onUnknown: warnUnknown });
    const byId = new Map(agents.map(a => [a.id, a]));
    const out = new Map<string, MemberProfile>();
    for (const id of list) {
      const agent = byId.get(id);
      const toolName = agent?.displayName || agent?.name || toolNames?.get(id) || id;
      const theme = getCliTheme(`${id} ${toolName}`, agent?.kind);
      const look = all.get(id)!;
      out.set(id, buildProfile({ id, toolName, kind: agent?.kind }, characterModelOf(look, id), theme, look));
    }
    return out;
  }, [agents, key, toolNames, looks]);
}

/** Profile of one member (`cliId` is the agent id). */
export function useMemberProfile(cliId: string): MemberProfile | undefined {
  return useMemberProfiles([cliId]).get(cliId);
}

/**
 * Clothes, headwear, glasses and desk ornament of one member, for the 3D person. The character is not
 * read from here (the person is given its model); everything else depends on the id and the profile only.
 */
export function useMemberLook(agentId: string): Appearance {
  const looks = useLooks();
  return useMemo(() => resolveAppearance(looks.profiles.get(agentId), agentId, { catalog: looks.catalog, onUnknown: warnUnknown }), [looks, agentId]);
}

/** The aid a member uses, or null: what the drawn office shows now. logic/aids.ts says what that means for how they move. */
export function memberAid(agentId: string): MemberAid | null {
  return currentLooks().profiles.get(agentId)?.aid ?? null;
}

/** memberAid for components. */
export function useMemberAid(agentId: string): MemberAid | null {
  return useLooks().profiles.get(agentId)?.aid ?? null;
}
