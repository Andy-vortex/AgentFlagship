// Shared, non-React state of one mounted scene: the model cache, where each person is, and what is
// moving right now (the frame driver renders only while something moves).
import { createContext, useContext } from 'react';
import type * as THREE from 'three';
import type { CameraFocus } from '../logic/cameraControl.ts';
import { ZONE_IDS, type ZoneId } from '../logic/officePlan.ts';
import type { PersonBodyBounds } from '../logic/personPick.ts';
import type { Chest } from './chestBadge';
import type { ModelCache } from './modelCache';
import { Traffic } from './traffic.ts';

export interface PersonHandle {
  group: THREE.Group;
  /** Height of the tag anchor above the person's feet, for the current pose. */
  anchorHeight: () => number;
  /** Current pose for tight body hit-testing (logic/personPick.ts); defaults to 'stand'. */
  pose?: () => 'sit' | 'stand';
  /** Lazy model-derived tight body bounds in group-local coordinates (logic/personPick.ts).
   *  When `exact` is true (click / press), moving or emoting people always re-measure the current frame's pose. */
  bodyBounds?: (exact?: boolean) => PersonBodyBounds | null;
  /** Lightweight monotonic counter bumped whenever outfit, clip, rig, or cached bounds change. */
  boundsVersion?: () => number;
}

export type PersonTick = (camera: THREE.Camera, clock: THREE.Clock, rawDelta: number) => void;

export class SceneRuntime {
  readonly people = new Map<string, PersonHandle>();
  /** Per-person frame callbacks driven by one scene-level useFrame (PeopleDriver) instead of N useFrame hooks. */
  readonly personTicks = new Map<string, PersonTick>();
  /** True when a scene-level PeopleDriver owns the single useFrame loop for all Person instances. */
  hasPeopleDriver = false;
  /** Where the desk ornaments stand, by the id they are known by in `near`. */
  readonly ornaments = new Map<string, { x: number; y: number; z: number }>();
  /** Where each person's position badge hangs (scene/chestBadge.ts); set by Accessories. */
  readonly chests = new Map<string, Chest>();
  /** Who and what is drawn in full right now (logic/detail.ts); everything else shows its simple version. */
  private near: ReadonlySet<string> = new Set();
  private readonly nearListeners = new Set<() => void>();
  /** Who goes when and which way, so that nobody and no wheelchair goes through somebody. */
  readonly traffic = new Traffic();
  /** Ids of things that move right now (walking people, camera moves, damping); true: gently, half the frames will do. */
  private readonly moving = new Map<string, boolean>();
  /** Monotonic counter bumped whenever any movement flag is updated (even if it starts and stops between frames). */
  private _motionVersion = 0;
  private readonly stirring = new Set<string>();
  private stirringListener: ((ids: ReadonlySet<string>) => void) | null = null;
  /** Turns the bench of the garden's swing (set by scene/Facilities.tsx, used by scene/SwingRide.tsx); null without one. */
  swingTo: ((angle: number) => void) | null = null;
  /** True while looping animations (idle breathing, sitting) should advance. */
  animate = true;
  /** Benchmark mode: no drop of sweat pauses, so every frame has all of them. */
  readonly everyDrop: boolean;
  readonly models: ModelCache;
  reducedMotion: boolean;

  constructor(models: ModelCache, reducedMotion: boolean, everyDrop = false) {
    this.models = models;
    this.everyDrop = everyDrop;
    this.reducedMotion = reducedMotion;
  }

  setReducedMotion(on: boolean): void {
    this.reducedMotion = on;
  }

  tickPeople(camera: THREE.Camera, clock: THREE.Clock, rawDelta: number): void {
    for (const tick of this.personTicks.values()) tick(camera, clock, rawDelta);
  }

  /** Says whether the animations have just come to rest: one more frame then shows everybody as they rest. */
  setAnimate(on: boolean): boolean {
    const rests = this.animate && !on;
    this.animate = on;
    return rests;
  }

  setSwing(turn: ((angle: number) => void) | null): void {
    this.swingTo = turn;
  }

  setMoving(id: string, on: boolean, gently = false): void {
    const had = this.moving.has(id);
    if (on) this.moving.set(id, gently);
    else this.moving.delete(id);
    if (on || had) this._motionVersion += 1;
  }

  get motionVersion(): number {
    return this._motionVersion;
  }

  /** Somebody who would be asleep gets up or moves, or is at rest again (scene/acts.ts asleepInPicture). */
  stirs(id: string, on: boolean): void {
    if (this.stirring.has(id) === on) return;
    if (on) this.stirring.add(id);
    else this.stirring.delete(id);
    this.stirringListener?.(new Set(this.stirring));
  }

  /** `listener` hears who stirs, whenever that changes; when it stops listening, that nobody does. */
  listenStirring(listener: (ids: ReadonlySet<string>) => void): () => void {
    this.stirringListener = listener;
    return () => {
      this.stirringListener = null;
      listener(new Set());
    };
  }

  isNear(id: string): boolean {
    return this.near.has(id);
  }

  setNear(next: ReadonlySet<string>): void {
    if (next.size === this.near.size && [...next].every(id => this.near.has(id))) return;
    this.near = next;
    for (const l of [...this.nearListeners]) l();
  }

  readonly onNear = (listener: () => void): (() => void) => {
    this.nearListeners.add(listener);
    return () => this.nearListeners.delete(listener);
  };

  get busy(): boolean {
    return this.moving.size > 0;
  }

  /** Something moves, and all of it gently (a wave, a look round): SceneRuntime.busy at GENTLE_FPS. */
  get gentle(): boolean {
    for (const gently of this.moving.values()) if (!gently) return false;
    return this.moving.size > 0;
  }
}

export const SceneContext = createContext<SceneRuntime | null>(null);

export function useSceneRuntime(): SceneRuntime {
  const rt = useContext(SceneContext);
  if (!rt) throw new Error('SceneRuntime missing');
  return rt;
}

// ---------------------------------------------------------------------------------------------------
// Camera zone toolbar helpers (pure, tested in darkRoomAndToolbar.test.ts)

const ZONE_BUTTON_LABELS: Readonly<Record<ZoneId, string>> = Object.freeze({
  desks: '工位',
  board: '白板',
  meeting: '会议',
  lounge: '休息',
  shop: '商店区',
  terrace: '露台',
  lobby: '大堂',
  executive: '高管',
});

const ZONE_ARIA_TARGETS: Readonly<Record<ZoneId, string>> = Object.freeze({
  desks: '工位',
  board: '白板',
  meeting: '会议区',
  lounge: '休息区',
  shop: '商店区',
  terrace: '露台',
  lobby: '大堂',
  executive: '高管室',
});

/** Button text for a camera zone shortcut (uses 「商店区」 so it never collides with the 「商店」 panel button). */
export function zoneButtonLabel(zone: ZoneId): string {
  return ZONE_BUTTON_LABELS[zone];
}

/** Accessible full-sentence label for a camera zone button. */
export function zoneButtonAriaLabel(zone: ZoneId): string {
  return `把镜头转到${ZONE_ARIA_TARGETS[zone]}`;
}

/** Short hover/focus explanation shown when a camera zone is not yet unlocked. */
export function zoneDisabledTip(zone: ZoneId): string {
  return `还没有${ZONE_ARIA_TARGETS[zone]}`;
}

/** Stable DOM id for the sr-only element describing why a camera zone button is locked. */
export function zoneDisabledTipId(zone: ZoneId): string {
  return `office3d-zone-tip-${zone}`;
}

/** Zones whose toolbar button only appears once the room has them (terrace, lobby, executive offices); the rest always show. */
export function zoneButtonShown(zone: ZoneId, locked: boolean): boolean {
  return !locked || (zone !== 'terrace' && zone !== 'lobby' && zone !== 'executive');
}

/** Labels of the zone buttons the toolbar shows, in key order, given the zones this office does not have yet. */
export function shownZoneLabels(lockedZones: ReadonlySet<ZoneId>): string[] {
  return ZONE_IDS.filter(z => zoneButtonShown(z, lockedZones.has(z))).map(zoneButtonLabel);
}

/**
 * Which zone button is currently active: returns the zone only when the camera is focused on an
 * unlocked preset zone; returns null on 'home', 'person', 'free' (user moved the camera) or null/undefined.
 */
export function activeCameraZone(
  focus: CameraFocus | null | undefined,
  lockedZones?: ReadonlySet<ZoneId>,
): ZoneId | null {
  if (!focus) return null;
  if (!(ZONE_IDS as readonly string[]).includes(focus)) return null;
  const zone = focus as ZoneId;
  if (lockedZones?.has(zone)) return null;
  return zone;
}

// ---------------------------------------------------------------------------------------------------
// Toolbar row & side-panel top-edge layout (pure, tested in darkRoomAndToolbar.test.ts)

export interface ToolbarMetrics {
  /** Left action group width (px) at full button count (count + reset + arrange + shop + wardrobe). */
  actionsWidth: number;
  /** Compact action group width (px) when secondary action labels collapse to icons (count + 4 × 28px icon buttons). */
  compactActionsWidth: number;
  /** Action group width (px) with the two long actions (回到默认视角, 布置办公室) as icons and 商店 / 换装 still labelled. */
  shortActionsWidth: number;
  /** Right camera zone group width (px) including 「商店区」. */
  zonesWidth: number;
  /** Width of the pinned 「?」 icon button (px). */
  helpWidth: number;
  /** Horizontal and vertical gap between groups / rows (px). */
  gap: number;
  /** Height of one toolbar group row (px): 28px btn + 2*4px padding + 2*1px border. */
  rowHeight: number;
  /** Top inset of `.o3d-toolbar` from the view top edge (px). */
  topOffset: number;
}

/**
 * View width (px, including 24px horizontal toolbar insets) below which the 3D toolbar collapses
 * secondary action buttons (reset / arrange / shop / wardrobe) to icon-only pills so the group never
 * overflows into the 「?」 button or clips when the inspector drawer narrows the stage (down to 220px).
 * 428 (actions) + 8 (gap) + 28 (help) + 24 (insets) = 488 -> rounded to 490px.
 */
export const TOOLBAR_COMPACT_ACTIONS_WIDTH = 490;

/**
 * Measured layout budget of the 3D toolbar after tightening group button horizontal padding to 9px:
 * 1440px dock (~780px inner width) stays on a single row across all levels (shortening the two long
 * action buttons once terrace/lobby/executive appear); 1280px dock (~650px) fits on one row via the
 * short action step; 1024px dock (~500px) wraps to two rows and keeps full labels.
 */
export const TOOLBAR_DEFAULT_METRICS: Readonly<ToolbarMetrics> = Object.freeze({
  actionsWidth: 428,
  compactActionsWidth: 204,
  shortActionsWidth: 276,
  zonesWidth: 272,
  helpWidth: 28,
  gap: 8,
  rowHeight: 38,
  topOffset: 12,
});

/** Estimated width (px) of the zone button group for these labels: 9px padding each side, 13.5px per character. */
export function zoneGroupWidth(labels: readonly string[]): number {
  if (labels.length === 0) return 0;
  const buttons = labels.reduce((w, label) => w + 18 + 13.5 * [...label].length, 0);
  return Math.ceil(10 + buttons + 4 * (labels.length - 1));
}

export interface ToolbarLayoutResult {
  /** Total rows occupied by the toolbar groups (1 or 2). */
  rows: 1 | 2;
  /** Row of the 「?」 button: always 1 (pinned to top-right, never wraps alone to row 2). */
  helpRow: 1;
  /** Row of the camera zone group (1 when it fits beside actions + 「?」, else 2). */
  zonesRow: 1 | 2;
  /** How the action buttons show: all labelled, the two long ones as icons, or all as icons. */
  actionLabels: 'full' | 'short' | 'icons';
  /** True when the action group collapses button text to icons so it stays inside the main column. */
  compactActions: boolean;
  /** True when even compact groups exceed the main column width and wrap internally via flex-wrap. */
  groupWraps: boolean;
  /** Actual toolbar height (px). */
  toolbarHeight: number;
  /** Top edge (--o3d-top, px) for side panels (.o3d-panel, .o3d-card). */
  panelTop: number;
}

/** Computes `--o3d-top` from the toolbar's top inset and rendered height. */
export function toolbarTopOffset(offsetTop: number, offsetHeight: number, gap = 8): number {
  return Math.ceil(offsetTop + offsetHeight + gap);
}

/**
 * Computes the two-column toolbar layout: `.o3d-toolbar__main` holds the action and zone groups,
 * picking the smallest action-label step ('full' -> 'short' -> 'icons') that keeps one row, or
 * wrapping to two rows with full labels when even icons would wrap (collapsing to 'icons' whenever
 * full actions alone exceed the main column), while 「?」 stays pinned at the right end of row 1.
 */
export function toolbarLayout(
  availableWidth: number,
  metrics: Readonly<ToolbarMetrics> = TOOLBAR_DEFAULT_METRICS,
): ToolbarLayoutResult {
  const mainAvailable = Math.max(0, availableWidth - metrics.helpWidth - metrics.gap);
  const fits = (actions: number) => actions + metrics.gap + metrics.zonesWidth <= mainAvailable;
  // The smallest change that keeps one row; when even icons wrap, keep the words (two rows either way).
  let actionLabels: ToolbarLayoutResult['actionLabels'];
  if (metrics.actionsWidth > mainAvailable) actionLabels = 'icons';
  else if (fits(metrics.actionsWidth)) actionLabels = 'full';
  else if (fits(metrics.shortActionsWidth)) actionLabels = 'short';
  else if (fits(metrics.compactActionsWidth)) actionLabels = 'icons';
  else actionLabels = 'full';
  const actionsWidth = actionLabels === 'full' ? metrics.actionsWidth : actionLabels === 'short' ? metrics.shortActionsWidth : metrics.compactActionsWidth;
  const rows: 1 | 2 = fits(actionsWidth) ? 1 : 2;
  const toolbarHeight = rows === 1 ? metrics.rowHeight : metrics.rowHeight * 2 + metrics.gap;
  return {
    rows,
    helpRow: 1,
    zonesRow: rows,
    actionLabels,
    compactActions: actionLabels === 'icons',
    groupWraps: Math.max(actionsWidth, metrics.zonesWidth) > mainAvailable,
    toolbarHeight,
    panelTop: toolbarTopOffset(metrics.topOffset, toolbarHeight, metrics.gap),
  };
}
