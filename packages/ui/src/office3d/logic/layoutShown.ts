// The office's furniture as 「布置办公室」 and the scene show it (block U5): what the kernel's layout says
// (/api/world/layout), plus the pieces an older version arranged in the 3D settings that have not been moved
// over yet (logic/legacyPlacements.ts), so nothing the user arranged is ever missing in between. And the words
// for what the kernel did not take. Pure; test/office3d/arrangePage.test.ts.
import type { FurniturePlacement, FurnitureRotation, WorldLayout } from '@agent-office/shared';
import type { LayoutRefusal } from '../../world/layoutQueue.ts';
import type { FurnitureRow } from './companyFurniture.ts';
import { checkPlacement, type Blocked, type Footprint, type GridPlacement } from './furnitureGrid.ts';
import type { OfficePlan } from './officePlan.ts';

export function rotationOf(turns: number): FurnitureRotation {
  return ((((turns % 4) + 4) % 4) * 90) as FurnitureRotation;
}

export function gridPlacementOf(p: Pick<FurniturePlacement, 'ownedId' | 'col' | 'row' | 'rotation'>): GridPlacement {
  return { ownedId: p.ownedId, col: p.col, row: p.row, turns: p.rotation / 90 };
}

/** The kernel's placements first (its word wins for a piece both know), then the old ones not moved over yet. */
export function shownPlacements(layout: Pick<WorldLayout, 'placements'> | null, legacy: readonly GridPlacement[]): GridPlacement[] {
  const stored = (layout?.placements ?? []).map(gridPlacementOf);
  const known = new Set(stored.map(p => p.ownedId));
  return [...stored, ...legacy.filter(p => !known.has(p.ownedId))];
}

/**
 * Pieces the kernel keeps where the room no longer allows them: the office grew or got a facility since they were put out
 * (ruling: the interface puts them away and says so once). Only pieces standing on each other are not among
 * them; the user moves those.
 */
export function outgrownPieces(rows: readonly FurnitureRow[], stored: Pick<WorldLayout, 'placements'>): FurnitureRow[] {
  const kernelHas = new Set(stored.placements.map(p => p.ownedId));
  return rows.filter(r => kernelHas.has(r.ownedId) && (r.problem === 'outside' || r.problem === 'blocked'));
}

/** Pieces that were sold with a smaller footprint before (catalog 2027.1), by item id. */
const SMALLER_BEFORE: Readonly<Record<string, Footprint>> = { 'furniture.design-chair': { w: 1, d: 1 } };

/** Whether an outgrown piece would still stand where it is with the size it had before: then its new size is why it does not, not the room. */
export function outgrownBySize(row: FurnitureRow, plan: OfficePlan, blocked: Blocked): boolean {
  const before = Object.prototype.hasOwnProperty.call(SMALLER_BEFORE, row.item.id) ? SMALLER_BEFORE[row.item.id] : null;
  return !!before && !!row.placement && checkPlacement(plan, blocked, [], { placement: row.placement, footprint: before }) === null;
}

/** 「绿植」「沙发」等 5 件 */
export function piecesText(names: readonly string[], shown = 3): string {
  const listed = names.slice(0, shown).map(n => `「${n}」`).join('');
  return names.length > shown ? `${listed}等 ${names.length} 件` : listed;
}

export function outgrownText(names: readonly string[]): string {
  return `办公室扩建后，${piecesText(names)}原来的位置放不下了，已经收回仓库。`;
}

/** A piece put away by itself, and why: its own new size (outgrownBySize), a facility that took its place (logic/putAwayTries.ts), or the grown room. */
export interface PutAway { ownedId: string; name: string; resized: boolean; facility: boolean }

export function putAwayText(pieces: readonly PutAway[]): string {
  const names = (of: (p: PutAway) => boolean) => pieces.filter(of).map(p => p.name);
  const resized = names(p => p.resized);
  const pressed = names(p => !p.resized && p.facility);
  const others = names(p => !p.resized && !p.facility);
  return [
    others.length ? outgrownText(others) : '',
    pressed.length ? `新设施占了这块地方，${piecesText(pressed)}已经收回仓库。` : '',
    resized.length ? `${piecesText(resized)}的尺寸调整过，原来的位置放不下了，已经先收进仓库。` : '',
  ].join('');
}

/** The list after `more` went away too: a piece told about before counts once, with its latest reason. */
export function withPutAway(before: readonly PutAway[], more: readonly PutAway[]): PutAway[] {
  return [...before.filter(p => !more.some(m => m.ownedId === p.ownedId)), ...more];
}

/** The office as it was read after that: whether it was, and which pieces are still out. */
export interface ReadAgain { reading: 'read' | 'reading' | 'failed'; stands: (ownedId: string) => boolean }

const LATEST: Readonly<Record<ReadAgain['reading'], string>> = { read: '已换成最新的样子', reading: '正在读最新的样子', failed: '最新的样子还没读到' };

/** What to say about refused changes: one line for those overtaken by another page, one for each other reason. */
export function refusalLines(refused: readonly LayoutRefusal[], nameOf: (itemId: string) => string, reasonOf: (r: LayoutRefusal) => string,
  now: ReadAgain = { reading: 'read', stands: () => true }): string[] {
  const name = (r: LayoutRefusal) => ('itemId' in r.change ? nameOf(r.change.itemId) : '默认装修');
  const lines: string[] = [];
  const overtaken = refused.filter(r => r.conflict);
  if (overtaken.length) {
    const gone = (r: LayoutRefusal) => !!r.moving && r.change.kind === 'place' && !now.stands(r.change.ownedId);
    const told = [
      [overtaken.filter(r => r.change.kind === 'place' && !r.moving), '没摆上'],
      [overtaken.filter(r => r.change.kind === 'place' && r.moving && !gone(r)), '没挪成'],
      [overtaken.filter(gone), '已经不在办公室里了，没挪成'],
      [overtaken.filter(r => r.change.kind === 'putAway'), '没收回'],
      [overtaken.filter(r => r.change.kind === 'chooseDecor' || r.change.kind === 'clearDecor'), '没换上'],
    ] as const;
    const onlyPlace = overtaken.every(r => r.change.kind === 'place');
    lines.push(`布置刚在别处改过，${LATEST[now.reading]}；${told.filter(([list]) => list.length).map(([list, what]) => piecesText(list.map(name)) + what).join('，')}，看一眼再${onlyPlace ? '摆' : '改'}。`);
  }
  for (const r of refused.filter(x => !x.conflict)) {
    const what = r.change.kind === 'place' ? (r.moving ? '没挪成' : '没摆上') : r.change.kind === 'putAway' ? '没收回' : '没换上';
    lines.push(`「${name(r)}」${what}：${reasonOf(r)}`);
  }
  // Two presses on one piece refused for the same reason: said once.
  return [...new Set(lines)];
}
