// Clicking furniture in the picture while 「布置办公室」 is open (block ARR): what a ray from the camera meets. The panel
// (ui/ArrangePanel.tsx) says what can be met and hears what was; the scene (scene/ArrangePicker.tsx) only has the pointer
// and the camera. Every thing is one box, so nothing is drawn or loaded for it, and while the panel is shut there is
// nothing to click. Pure but for the one session at the end; test/office3d/arrangePick.test.ts.
import { FURNITURE_MODEL_SIZE } from './catalogArt.ts';
import { gridPieces, type FurnitureRow } from './companyFurniture.ts';
import { activePieces, drawnModel, type PieceState } from './furniture.ts';
import { cellsOf, placementAt } from './furnitureGrid.ts';
import { deskSeat, type Placement, type Vec2 } from './layout.ts';
import type { Bounds, OfficePlan } from './officePlan.ts';
import { placeMarks, type PlaceMark } from './placePreview.ts';
import { dressRoomShared, type DressKind } from './roomDressing.ts';

export interface Vec3 { x: number; y: number; z: number }
export interface Ray { origin: Vec3; direction: Vec3 }

/** What a click in the picture means for the panel. */
export type Picked =
  /** A piece of the company's furniture that stands in the room. */
  | { kind: 'piece'; ownedId: string }
  /** Something that is moved in another place of the panel, or not at all; `why` says it in a sentence. */
  | { kind: 'fixed'; why: string }
  | { kind: 'empty' };

/** An upright oriented box in room coordinates, turned by `turn` (radians, as three turns things round the y axis). Shared with person picking (logic/personPick.ts). */
export interface OrientedBox { x: number; z: number; bottom: number; top: number; halfX: number; halfZ: number; turn: number }

/** A box standing upright on the floor, turned by `turn` (radians, as three turns things round the y axis). */
export interface PickBox extends OrientedBox { what: Picked }

/** Thin and small things are a little easier to hit than they look. */
const LEAST_HALF = 0.1;
const LEAST_HEIGHT = 0.03;
/** For a model whose size is not known. */
const SOME_HEIGHT = 0.5;

const box = (what: Picked, at: Vec2, size: { w: number; d: number; h: number }, more: { bottom?: number; turn?: number } = {}): PickBox => ({
  what, x: at.x, z: at.z, bottom: more.bottom ?? 0, top: (more.bottom ?? 0) + Math.max(LEAST_HEIGHT, size.h),
  halfX: Math.max(LEAST_HALF, size.w / 2), halfZ: Math.max(LEAST_HALF, size.d / 2), turn: more.turn ?? 0,
});

function modelBox(what: Picked, model: string, at: Placement, scale: number): PickBox {
  const size = FURNITURE_MODEL_SIZE[model] ?? { w: 0.4, d: 0.4, h: SOME_HEIGHT };
  return box(what, at, { w: size.w * scale, d: size.d * scale, h: size.h * scale }, { bottom: at.y, turn: (at.rotationY * Math.PI) / 180 });
}

/** The company's furniture where the scene draws it (`now`: how big a plant is by then); what is on a cabinet and the cabinet are one. */
export function pieceBoxes(rows: readonly FurnitureRow[], plan: OfficePlan, now?: number): PickBox[] {
  return rows.flatMap(r => gridPieces([r], plan, now).map(p => modelBox({ kind: 'piece', ownedId: r.ownedId }, p.model, p.at, p.scale)));
}

const BUILT_IN = (name: string): Picked => ({ kind: 'fixed', why: `${name}是办公室自带的，位置固定，挪不了。` });
const BOUGHT_WHOLE: Picked = { kind: 'fixed', why: '设施是整组安好的，位置固定，挪不了。' };

/** What the wings of the office are furnished with, by name. Walls, railings and what lies flat or hangs are looked past. */
const DRESSED: Partial<Record<DressKind, string>> = {
  chair: '椅子', collabTable: '协作桌', meetingTable: '会议桌', longSofa: '沙发', armchair: '单人沙发', waitingSofa: '等候沙发', tv: '电视',
  planter: '花箱', umbrellaTable: '露台桌', bench: '长椅', reception: '前台', shopCounter: '商店柜台', execDesk: '办公桌', bookcase: '书柜', plant: '绿植',
};

const ofBounds = (what: Picked, b: Bounds, h: number): PickBox => box(what, { x: (b.minX + b.maxX) / 2, z: (b.minZ + b.maxZ) / 2 }, { w: b.maxX - b.minX, d: b.maxZ - b.minZ, h });

/** Everything that stands in the room and is no piece of the grid: a click on it is answered with the reason. */
export function fixedBoxes(plan: OfficePlan, pieces: ReadonlyMap<string, PieceState>): PickBox[] {
  const seat = { w: 0.34, d: 0.34, h: 0.5 };
  return [
    ...plan.desks.flatMap(d => [box(BUILT_IN('工位'), d, { w: 0.74, d: 0.56, h: 0.66 }), box(BUILT_IN('工位'), deskSeat(d, plan), seat)]),
    ...plan.obstacles.filter(o => o.what === 'coffeeBar' || o.what === 'lowTable').map(o => (o.what === 'coffeeBar' ? ofBounds(BUILT_IN('咖啡吧台'), o, 0.62) : ofBounds(BUILT_IN('茶几'), o, 0.22))),
    box(BUILT_IN('沙发'), plan.sofa, { w: plan.sofa.length, d: 0.42, h: 0.42 }),
    ...plan.stools.map(s => box(BUILT_IN('小凳子'), s, { w: 0.24, d: 0.24, h: 0.26 })),
    ...plan.plants.map(p => box(BUILT_IN('绿植'), p, { w: 0.24, d: 0.24, h: 0.5 })),
    box(BUILT_IN('落地灯'), plan.floorLamp, { w: 0.24, d: 0.24, h: 0.9 }),
    ...dressRoomShared(plan).items.flatMap(i => {
      const name = DRESSED[i.kind];
      return name ? [box(BUILT_IN(name), i, { w: i.width, d: i.depth, h: i.height }, { bottom: i.y, turn: i.rotationY })] : [];
    }),
    ...plan.facilities.flatMap(f => f.things.map(t => ofBounds(BOUGHT_WHOLE, t, t.solid ? 0.6 : 0.3))),
    ...activePieces(pieces, plan).map(({ piece, at }) => modelBox(
      { kind: 'fixed', why: `${piece.label}是自带小物件，在面板下面的“自带小物件”里点“换位置”挪它。` }, drawnModel(piece.model), at, piece.scale)),
  ];
}

/** Where the ray goes into the box and out of it again, along the ray; null: past it. Not when it begins inside. */
export function through({ origin, direction }: Ray, b: OrientedBox): { enter: number; leave: number } | null {
  const [sin, cos] = [Math.sin(b.turn), Math.cos(b.turn)];
  // Into the box's own frame: the box is turned by `turn`, so the ray by as much the other way.
  const [dx, dz] = [origin.x - b.x, origin.z - b.z];
  const from = [dx * cos - dz * sin, origin.y, dx * sin + dz * cos];
  const to = [direction.x * cos - direction.z * sin, direction.y, direction.x * sin + direction.z * cos];
  const low = [-b.halfX, b.bottom, -b.halfZ];
  const high = [b.halfX, b.top, b.halfZ];
  let [enter, leave] = [0, Infinity];
  for (let i = 0; i < 3; i++) {
    if (Math.abs(to[i]) < 1e-9) {
      if (from[i] < low[i] || from[i] > high[i]) return null;
      continue;
    }
    const [a, z] = [(low[i] - from[i]) / to[i], (high[i] - from[i]) / to[i]];
    enter = Math.max(enter, Math.min(a, z));
    leave = Math.min(leave, Math.max(a, z));
  }
  return enter > 0 && enter <= leave ? { enter, leave } : null;
}

/** How far away nothing is: behind everybody and everything. */
const NOWHERE = 1e4;

/** What the ray meets first. `leave`: where it is through with it, so that somebody who sits on it can be told from somebody behind. */
export function pickAlong(ray: Ray, boxes: readonly PickBox[]): { what: Picked; enter: number; leave: number } {
  let first: { what: Picked; enter: number; leave: number } = { what: { kind: 'empty' }, enter: NOWHERE, leave: NOWHERE };
  for (const b of boxes) {
    const hit = through(ray, b);
    if (hit && hit.enter < first.enter) first = { what: b.what, ...hit };
  }
  return first;
}

/** Whether somebody (a member, a pet) the ray meets at `distance` gets the click, and not what `pickAlong` found. */
export function theirsIs(found: { what: Picked; leave: number }, distance: number): boolean {
  return found.what.kind !== 'piece' || distance <= found.leave;
}

/** More than this many pixels anywhere on the way and it was a drag, like for members and pets (scene/Person.tsx). */
export const CLICK_SLOP_PX = 4;

/** Follows one press of the pointer: a drag that comes back to where it began is still a drag, and so is one with a second finger. */
export class PressWatch {
  private at: { id: number; x: number; y: number } | null = null;
  private moved = false;
  down(id: number, x: number, y: number): void {
    this.moved = this.at !== null && this.at.id !== id;
    this.at = { id, x, y };
  }
  move(id: number, x: number, y: number): void {
    if (this.at?.id === id && Math.hypot(x - this.at.x, y - this.at.y) > CLICK_SLOP_PX) this.moved = true;
  }
  up(): void {
    this.at = null;
  }
  get wasClick(): boolean {
    return !this.moved;
  }
}

/** The marks around the selected piece: the brackets and the arrow of 「看看摆哪」, by shape and not by colour. */
export function selectionMarks(row: FurnitureRow | undefined, plan: OfficePlan, now?: number): PlaceMark[] {
  if (!row?.placement) return [];
  const pieces = gridPieces([row], plan, now);
  return pieces.length === 0 ? [] : placeMarks('selected', placementAt(plan, row.placement, row.footprint), cellsOf(row.footprint, row.placement.turns), plan.cell, pieces);
}

export interface ArrangeSession {
  /** The view the panel belongs to: a click in another view on the page is not for it. */
  root: { contains(other: Node | null): boolean } | null;
  boxes: readonly PickBox[];
  marks: readonly PlaceMark[];
  onPick: (what: Picked) => void;
}

let session: ArrangeSession | null = null;
let owner: object | null = null;
const listeners = new Set<() => void>();

/** The panel says what can be clicked now; `null` when it shuts, which only the one that spoke last can do. */
export function setArrangeSession(by: object, next: ArrangeSession | null): void {
  if (next === null && owner !== by) return;
  owner = next ? by : null;
  session = next;
  for (const l of [...listeners]) l();
}

export const arrangeSession = (): ArrangeSession | null => session;

export function onArrangeSession(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
