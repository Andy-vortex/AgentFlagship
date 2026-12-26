// The potted plants (block U9, design 3.6): which models are plants, and how big one is by the days it has been here.
// Only its looks. Pure; test/office3d/sway.test.ts.
import { FURNITURE_MODELS } from './furniture.ts';

const PLANTS: ReadonlySet<string> = new Set<string>([FURNITURE_MODELS.plantSmall1, FURNITURE_MODELS.plantSmall2, FURNITURE_MODELS.plantSmall3, FURNITURE_MODELS.pottedPlant]);
export const isPlant = (model: string): boolean => PLANTS.has(model);

/** Days a potted plant has been here → its size, as a share of the grown plant. */
const GROWTH: ReadonlyArray<readonly [days: number, size: number]> = [[30, 1], [7, 0.86], [0, 0.72]];

export function plantSize(ownedMs: number): number {
  const days = Math.max(0, ownedMs) / 86_400_000;
  return GROWTH.find(([from]) => days >= from)![1];
}
