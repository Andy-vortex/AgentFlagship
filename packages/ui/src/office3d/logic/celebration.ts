// What the 3D office does when milestones are reached (block U17): everybody jumps once and confetti falls for a
// company milestone, a member with a new badge nods, and an expansion shows its new part of the office for two
// seconds. None of it runs with reduced motion, except that the camera still goes there and back by a cut.
// Pure (no three, no React); test/office3d/celebration.test.ts. hooks/useCelebration.ts runs it.
import type { WorldMilestone } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import type { Bounds, OfficeLevel, OfficePlan, ZoneId } from './officePlan.ts';

const BY_ID = new Map(MILESTONES.map(m => [m.id, m]));

export interface Celebration {
  /** A company milestone: everybody jumps, confetti. */
  party: boolean;
  /** Members with a new badge. */
  members: string[];
  /** The office level reached by an expansion, or null. */
  level: OfficeLevel | null;
}

/** null: nothing this version knows was reached. */
export function celebrationOf(reached: readonly WorldMilestone[]): Celebration | null {
  let party = false;
  let level: OfficeLevel | null = null;
  const members = new Set<string>();
  for (const m of reached) {
    const known = BY_ID.get(m.id);
    if (!known || m.backfilled) continue;
    if (m.agentId !== null) members.add(m.agentId);
    else {
      party = true;
      if (known.metric === 'level' && known.target > (level ?? 0)) level = known.target as OfficeLevel;
    }
  }
  return party || members.size ? { party, members: [...members], level } : null;
}

/** The part of the office each expansion opens or improves (compared with the plans in the tests). */
export const LEVEL_ZONE: Readonly<Partial<Record<OfficeLevel, ZoneId>>> = { 1: 'meeting', 2: 'lounge', 3: 'meeting', 4: 'terrace', 5: 'lobby', 6: 'executive' };

export interface Stage {
  /** The scene is on screen (not hidden, not the list fallback). */
  live: boolean;
  reducedMotion: boolean;
  /** Confetti may be drawn (not at the lowest quality step). */
  confetti: boolean;
  peopleIds: readonly string[];
}

export interface Show {
  jump: readonly string[];
  nod: readonly string[];
  /** Where the confetti falls, or null. */
  confetti: ZoneId | null;
  level: OfficeLevel | null;
}

/** What is shown of a celebration. Reduced motion: nobody moves, no confetti; only the camera's cut to a new part. */
export function showOf(news: Celebration, stage: Stage): Show | null {
  if (!stage.live) return null;
  const moves = !stage.reducedMotion;
  return {
    jump: moves && news.party ? stage.peopleIds : [],
    nod: moves && !news.party ? news.members : [],
    confetti: moves && news.party && stage.confetti ? (news.level !== null && LEVEL_ZONE[news.level]) || 'desks' : null,
    level: news.level,
  };
}

/** How long the camera stays at the new part. */
export const TOUR_HOLD_MS = 2000;

export interface TourStart { zone: ZoneId; back: ZoneId | 'home' }

/**
 * Whether the camera goes to the new part: only once the room is drawn with it, and only from a view the program
 * chose (the default or a zone). A camera the user turned, or one on a person, is left alone.
 */
export function tourStart(level: OfficeLevel, plan: Pick<OfficePlan, 'level' | 'zones'>, focus: string | undefined): TourStart | null {
  const zone = LEVEL_ZONE[level];
  if (!zone || plan.level < level || !plan.zones[zone]) return null;
  if (focus === 'home') return { zone, back: 'home' };
  return focus !== undefined && focus !== zone && Object.prototype.hasOwnProperty.call(plan.zones, focus) ? { zone, back: focus as ZoneId } : null;
}

// ---- confetti ----

/** Side of the square the confetti falls over when it follows the people. */
export const CROWD_SIDE = 3.6;

/**
 * Where most people are: the square of CROWD_SIDE around one of them that has the most people in it, moved to their
 * middle. Of equal ones the closest together, then the first. null: nobody is there.
 */
export function crowdArea(people: ReadonlyArray<{ x: number; z: number }>): Bounds | null {
  const half = CROWD_SIDE / 2;
  let best: { count: number; apart: number; x: number; z: number } | null = null;
  for (const p of people) {
    const near = people.filter(q => Math.abs(q.x - p.x) <= half && Math.abs(q.z - p.z) <= half);
    const apart = near.reduce((sum, q) => sum + Math.hypot(q.x - p.x, q.z - p.z), 0);
    if (best && (near.length < best.count || (near.length === best.count && apart >= best.apart - 1e-9))) continue;
    best = { count: near.length, apart, x: near.reduce((s, q) => s + q.x, 0) / near.length, z: near.reduce((s, q) => s + q.z, 0) / near.length };
  }
  return best && { minX: best.x - half, maxX: best.x + half, minZ: best.z - half, maxZ: best.z + half };
}

export const CONFETTI_SECONDS = 2;
export const CONFETTI_COUNT = 140;
export const CONFETTI_COLORS = ['#f59e0b', '#ef4444', '#3b82f6', '#22c55e', '#a855f7', '#ec4899'] as const;
/** Height the pieces start from (above the walls) and the spread of it. */
const TOP = 2.4;
const SPREAD = 0.8;
/** The last part of the time in which the pieces shrink away. */
const FADE = 0.2;

export interface ConfettiPiece { x: number; z: number; y: number; drift: number; phase: number; spin: number; speed: number; color: string }

/** A small repeatable random series: the same seed gives the same shower. */
function series(seed: number): () => number {
  let a = (seed * 0x9e3779b1) >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
}

export function confettiPieces(area: Bounds, seed: number, count = CONFETTI_COUNT): ConfettiPiece[] {
  const next = series(seed + 1);
  return Array.from({ length: count }, (_, i) => ({
    x: area.minX + next() * (area.maxX - area.minX),
    z: area.minZ + next() * (area.maxZ - area.minZ),
    y: TOP + next() * SPREAD,
    drift: 0.05 + next() * 0.12,
    phase: next() * Math.PI * 2,
    spin: (next() - 0.5) * 14,
    speed: 0.85 + next() * 0.5,
    color: CONFETTI_COLORS[i % CONFETTI_COLORS.length],
  }));
}

export interface ConfettiPose { x: number; y: number; z: number; turn: number; tilt: number; scale: number }

/** Where a piece is at `seconds`, written into `out` (one object for the whole shower). Never below the floor. */
export function confettiPose(p: ConfettiPiece, seconds: number, out: ConfettiPose): ConfettiPose {
  const t = Math.min(CONFETTI_SECONDS, Math.max(0, seconds));
  out.x = p.x + Math.sin(p.phase + t * 4) * p.drift;
  out.z = p.z + Math.cos(p.phase + t * 3) * p.drift;
  out.y = Math.max(0.02, p.y - p.speed * t - 0.25 * t * t);
  out.turn = p.phase + p.spin * t;
  out.tilt = p.phase + p.spin * 0.7 * t;
  out.scale = Math.min(1, (CONFETTI_SECONDS - t) / (CONFETTI_SECONDS * FADE));
  return out;
}
