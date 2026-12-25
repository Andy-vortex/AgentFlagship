// Where the panels of a member's own screens are (scene/gearShapes.ts draws them, scene/instancing.ts lights them): in
// the frame of the desk, the person on its -z side. Numbers only, so both may read it. test/office3d/gear.test.ts.
import type { GearShape } from '../logic/gear.ts';

type Vec3 = [number, number, number];
/** Height of every desk top. */
export const TOP = 0.384;

/** One lit face of a set of screens: where its middle is on the desk (towards the person), its turn and its size. */
export interface ScreenFace { at: Vec3; yaw: number; w: number; h: number }

export interface Panel { x: number; y: number; z: number; yaw: number; w: number; h: number; tilt?: number }

export const DUAL: readonly Panel[] = [
  { x: -0.181, y: TOP + 0.175, z: 0.085, yaw: -0.2, w: 0.315, h: 0.195 }, { x: 0.181, y: TOP + 0.175, z: 0.085, yaw: 0.2, w: 0.315, h: 0.195 },
];
export const DUAL_ARM: readonly Panel[] = [
  { x: -0.186, y: TOP + 0.215, z: 0.08, yaw: -0.26, w: 0.33, h: 0.205 }, { x: 0.186, y: TOP + 0.215, z: 0.08, yaw: 0.26, w: 0.33, h: 0.205 },
];
export const ULTRAWIDE: readonly Panel[] = [
  { x: -0.227, y: TOP + 0.19, z: 0.073, yaw: -0.25, w: 0.225, h: 0.225 }, { x: 0, y: TOP + 0.19, z: 0.1, yaw: 0, w: 0.232, h: 0.225 }, { x: 0.227, y: TOP + 0.19, z: 0.073, yaw: 0.25, w: 0.225, h: 0.225 },
];
export const TRIPLE: readonly Panel[] = [
  { x: -0.262, y: TOP + 0.185, z: 0.052, yaw: -0.55, w: 0.225, h: 0.2 }, { x: 0, y: TOP + 0.185, z: 0.105, yaw: 0, w: 0.3, h: 0.2 }, { x: 0.262, y: TOP + 0.185, z: 0.052, yaw: 0.55, w: 0.225, h: 0.2 },
];

const PANELS: Partial<Record<GearShape, readonly Panel[]>> = { 'monitor-dual': DUAL, 'monitor-dual-arm': DUAL_ARM, 'monitor-ultrawide': ULTRAWIDE, 'monitor-triple': TRIPLE };

/** The faces that take the colour of the member's state, like the usual screen's. */
export function screenFaces(shape: GearShape): ScreenFace[] {
  const joined = shape === 'monitor-ultrawide';
  return (PANELS[shape] ?? []).map(p => ({
    // A hair in front of the panel, towards the person.
    at: [p.x - Math.sin(p.yaw) * 0.0105, p.y, p.z - Math.cos(p.yaw) * 0.0105], yaw: p.yaw + Math.PI, w: joined ? p.w + 0.006 : p.w, h: p.h,
  }));
}
