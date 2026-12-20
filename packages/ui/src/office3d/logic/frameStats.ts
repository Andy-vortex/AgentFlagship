// Numbers of one rendered frame of the 3D office, for the performance probe that runs only while a test
// driver has set `window.__AO_OFFICE3D_BENCH__ = true` (see demoTeam.ts and scene/OfficeCanvas.tsx), and
// the check of those numbers against the caps in scripts/office3d-budget.json
// (scripts/verify-office3d-perf.mjs). Pure: no three, no React, no DOM; covered by
// test/office3d/frameStats.test.ts.

/** What one frame drew, split into the shadow pass and the main pass, plus what the renderer holds. */
export interface FrameStats {
  /** Draw calls of the main pass (`renderer.info.render.calls` after the frame). */
  mainCalls: number;
  /** Draw calls of the shadow pass (counted around `renderer.shadowMap.render`). */
  shadowCalls: number;
  /** Both passes together. */
  calls: number;
  mainTriangles: number;
  shadowTriangles: number;
  triangles: number;
  points: number;
  lines: number;
  /** `renderer.info.memory` and the number of compiled programs. */
  geometries: number;
  textures: number;
  programs: number;
}

/** Rough GPU memory of what the scene uploads, in bytes. An estimate: drivers pad and compress. */
export interface GpuBytesEstimate {
  /** Vertex and index buffers of every distinct geometry in the scene. */
  geometries: number;
  /** Every distinct texture used by a material, a skeleton or the scene, with mipmaps. */
  textures: number;
  /** Shadow maps: colour and depth of each light's render target. */
  renderTargets: number;
  total: number;
}

/** Bytes of a 2D texture of `width` × `height`; a full mipmap chain adds a third. */
export function textureBytes(width: number, height: number, mipmaps: boolean, bytesPerTexel = 4): number {
  if (!(width > 0) || !(height > 0)) return 0;
  const base = width * height * bytesPerTexel;
  return Math.round(mipmaps ? (base * 4) / 3 : base);
}

/** Bytes of a shadow map render target: an RGBA8 colour buffer and a 32-bit depth buffer. */
export function renderTargetBytes(width: number, height: number): number {
  if (!(width > 0) || !(height > 0)) return 0;
  return width * height * (4 + 4);
}

export interface PassCounts { calls: number; triangles: number }

/**
 * Combines the main pass (what `renderer.info.render` holds after the frame: three resets it after the
 * shadow pass and before the main pass) with the shadow pass counted around `shadowMap.render`.
 */
export function combinePasses(
  main: PassCounts & { points: number; lines: number },
  shadow: PassCounts,
  memory: { geometries: number; textures: number; programs: number },
): FrameStats {
  return {
    mainCalls: main.calls,
    shadowCalls: shadow.calls,
    calls: main.calls + shadow.calls,
    mainTriangles: main.triangles,
    shadowTriangles: shadow.triangles,
    triangles: main.triangles + shadow.triangles,
    points: main.points,
    lines: main.lines,
    geometries: memory.geometries,
    textures: memory.textures,
    programs: memory.programs,
  };
}

/** Keys that the budget may cap: the frame numbers plus the texture memory estimate. */
export const BUDGET_KEYS = [
  'mainCalls', 'shadowCalls', 'mainTriangles', 'geometries', 'textures', 'programs', 'textureBytes',
] as const;
export type BudgetKey = (typeof BUDGET_KEYS)[number];

export interface Budget {
  /** Caps the check enforces now. */
  limits: Partial<Record<BudgetKey, number>>;
  /** Caps to tighten to once the instanced room lands (world-rulings 19). Reported, not enforced. */
  targets?: Partial<Record<BudgetKey, number>>;
}

export interface BudgetRow { key: BudgetKey; actual: number; limit: number | null; target: number | null; over: boolean }

/** Values the budget is checked against: the frame and the texture part of the memory estimate. */
export function measuredValues(frame: FrameStats, gpu: GpuBytesEstimate): Record<BudgetKey, number> {
  return {
    mainCalls: frame.mainCalls,
    shadowCalls: frame.shadowCalls,
    mainTriangles: frame.mainTriangles,
    geometries: frame.geometries,
    textures: frame.textures,
    programs: frame.programs,
    textureBytes: gpu.textures,
  };
}

/**
 * One row per budget key. A key with a limit fails when the measured value is above it; a missing
 * or non-finite measurement fails too, so a probe that stopped reporting cannot pass.
 */
export function checkBudget(values: Partial<Record<BudgetKey, number>>, budget: Budget): { rows: BudgetRow[]; failures: string[] } {
  const rows: BudgetRow[] = [];
  const failures: string[] = [];
  for (const key of BUDGET_KEYS) {
    const limit = budget.limits[key];
    const target = budget.targets?.[key];
    const actual = values[key];
    const measured = typeof actual === 'number' && Number.isFinite(actual);
    const over = typeof limit === 'number' && (!measured || actual > limit);
    rows.push({ key, actual: measured ? actual : NaN, limit: typeof limit === 'number' ? limit : null, target: typeof target === 'number' ? target : null, over });
    if (over) failures.push(measured ? `${key} ${actual} > ${limit}` : `${key} not measured (limit ${limit})`);
  }
  return { rows, failures };
}

/** True when the last `count` samples are all present and identical in every budgeted frame number. */
export function settled(samples: ReadonlyArray<FrameStats | null | undefined>, count: number): boolean {
  if (count < 1 || samples.length < count) return false;
  const tail = samples.slice(-count);
  const first = tail[0];
  if (!first) return false;
  const keys: Array<keyof FrameStats> = ['mainCalls', 'shadowCalls', 'mainTriangles', 'shadowTriangles', 'geometries', 'textures', 'programs'];
  return tail.every(s => !!s && keys.every(k => s[k] === first[k]));
}
