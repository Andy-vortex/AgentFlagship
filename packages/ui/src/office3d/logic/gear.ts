// A member's own desk equipment (block U12c, design 4.2): the chair they sit on, their screens and their desk, bought
// from their own wallet and used in the slots `chair`, `monitor` and `deskset`. Which asset key is drawn how is here;
// the shapes are in scene/gearShapes.ts. A place without anything, or with a key this build does not know, keeps the
// office's usual chair, screen and desk. Only how a desk looks: tasks, plans and reviews never read this.
// Pure; test/office3d/gear.test.ts.
import { GEAR_SLOTS, type EquippedItem, type GearSlot } from '@agent-office/shared/world';

export type GearShape =
  | 'chair-cushion' | 'chair-modern' | 'chair-ergonomic' | 'chair-gaming'
  | 'monitor-dual' | 'monitor-dual-arm' | 'monitor-ultrawide' | 'monitor-triple'
  | 'desk-drawers' | 'desk-corner' | 'desk-solid-wood' | 'desk-standing';

export interface GearEntry {
  key: string;
  place: GearSlot;
  kind: 'gear';
  shape: GearShape;
  label: string;
  /** Its main colour, behind the icon in the shop. */
  color: string;
}

const gear = (key: string, shape: GearShape, label: string, color: string): GearEntry => ({ key, place: key.split('.')[0] as GearSlot, kind: 'gear', shape, label, color });

const ENTRIES: readonly GearEntry[] = [
  gear('chair.cushion.coral', 'chair-cushion', '软垫椅', '#f09a8a'),
  gear('chair.modern.blue', 'chair-modern', '蛋壳椅', '#8fb8e8'),
  gear('chair.ergonomic.teal', 'chair-ergonomic', '人体工学椅', '#4aa3a2'),
  gear('chair.gaming.red', 'chair-gaming', '电竞椅', '#d9434a'),
  gear('monitor.dual.white', 'monitor-dual', '双屏', '#dfe5ea'),
  gear('monitor.dual-arm.silver', 'monitor-dual-arm', '支架双屏', '#b8c2cc'),
  gear('monitor.ultrawide.black', 'monitor-ultrawide', '带鱼屏', '#454c58'),
  gear('monitor.triple.black', 'monitor-triple', '三联屏', '#3a404c'),
  gear('deskset.drawers.mint', 'desk-drawers', '抽屉桌', '#8fd0b4'),
  gear('deskset.corner.oak', 'desk-corner', '转角桌', '#dba96f'),
  gear('deskset.solid-wood.walnut', 'desk-solid-wood', '实木大桌', '#8f5c3b'),
  gear('deskset.standing.white', 'desk-standing', '升降桌', '#eef1f4'),
];
export const GEAR_REGISTRY: Readonly<Record<string, GearEntry>> = Object.freeze(Object.fromEntries(ENTRIES.map(e => [e.key, e])));

/** How an asset key is drawn in a gear place; null when this build cannot. */
export function lookupGear(assetKey: unknown, place: string | null | undefined): GearEntry | null {
  if (typeof assetKey !== 'string' || !Object.prototype.hasOwnProperty.call(GEAR_REGISTRY, assetKey)) return null;
  const entry = GEAR_REGISTRY[assetKey];
  return entry.place === place ? entry : null;
}

/** What one member has at their desk; a missing place is the office's own. */
export type DeskGear = Partial<Record<GearSlot, GearShape>>;

/** The gear of an equipment (of a profile, or a try-on on top of it); null when it has none this build can draw. */
export function deskGearOf(equipment: Partial<Record<string, Pick<EquippedItem, 'assetKey'>>> | null | undefined): DeskGear | null {
  const out: DeskGear = {};
  for (const slot of GEAR_SLOTS) {
    const entry = lookupGear(equipment?.[slot]?.assetKey, slot);
    if (entry) out[slot] = entry.shape;
  }
  return Object.keys(out).length > 0 ? out : null;
}

/**
 * Test and demo only: the gear part of `window.__AO_OFFICE3D_LOOKS__` (logic/appearance.ts looksOverride reads the rest),
 * an array of `{ agentId, equipment?: { chair?: assetKey, … } }`. Nothing is stored or sent; null without the global.
 */
export function gearOverride(globalObject: unknown): Map<string, DeskGear> | null {
  const raw = (globalObject as { __AO_OFFICE3D_LOOKS__?: unknown } | undefined)?.__AO_OFFICE3D_LOOKS__;
  if (!Array.isArray(raw)) return null;
  const out = new Map<string, DeskGear>();
  for (const row of raw.slice(0, 64) as unknown[]) {
    const r = (row && typeof row === 'object' ? row : {}) as { agentId?: unknown; equipment?: unknown };
    if (typeof r.agentId !== 'string' || !r.equipment || typeof r.equipment !== 'object') continue;
    const worn = Object.fromEntries(Object.entries(r.equipment as Record<string, unknown>).flatMap(([slot, v]) => (typeof v === 'string' ? [[slot, { assetKey: v }]] : [])));
    const found = deskGearOf(worn);
    if (found) out.set(r.agentId, found);
  }
  return out;
}
