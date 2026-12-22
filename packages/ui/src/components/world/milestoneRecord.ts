// The record of milestones: what was reached and when, and which of it nobody has been shown yet because the
// app was closed (or not connected) at that moment. The banner (PayrollToasts) tells the live ones and then
// they are gone; this is where all of them can be looked up later.
import { create } from 'zustand';
import type { MemberStats, WorldMilestone } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import { milestoneKey } from '../../world/model.ts';
import { storedJson } from '../../utils/storedJson.ts';
import type { BadgeView } from './memberGrowth.ts';

/** Which milestone of whom, and when: in another world the same one is news again. */
const seenKey = (m: WorldMilestone) => `${milestoneKey(m)}@${m.achievedAt}`;

/** The milestones the user was told about (seenKey). null: this computer has not looked yet. */
export const seenMilestones = storedJson<readonly string[] | null>('ao.world.milestonesSeen', (raw) => (
  Array.isArray(raw) ? raw.filter((k): k is string => typeof k === 'string') : null));

const DEFINED = new Map(MILESTONES.map((m) => [m.id, m]));

/** Only what this version can name. */
export function knownMilestones(milestones: readonly WorldMilestone[]): WorldMilestone[] {
  return milestones.filter((m) => DEFINED.has(m.id));
}

/** Reached while nobody was looking, newest first. Nothing on the first look: those are history, not news. */
export function missedMilestones(milestones: readonly WorldMilestone[], seen: readonly string[] | null): WorldMilestone[] {
  if (seen === null) return [];
  const told = new Set(seen);
  return knownMilestones(milestones).filter((m) => !told.has(seenKey(m))).reverse();
}

/** `seen` with `more` in it; the same array when they all were. */
export function withSeen(seen: readonly string[] | null, more: readonly WorldMilestone[]): readonly string[] {
  const told = new Set(seen ?? []);
  const fresh = more.map(seenKey).filter((k) => !told.has(k));
  return seen && !fresh.length ? seen : [...told, ...new Set(fresh)];
}

/** The company's milestones, all of them in display order, with how far the office is. */
export function companyBadges(
  milestones: readonly WorldMilestone[],
  stats: Readonly<Record<string, Pick<MemberStats, 'deliveries' | 'cleanTier3'>>>,
  now: { level: number; team: number },
): BadgeView[] {
  const sum = (key: 'deliveries' | 'cleanTier3') => Object.values(stats).reduce((n, s) => n + s[key], 0);
  const have: Record<string, number> = { deliveries: sum('deliveries'), cleanTier3: sum('cleanTier3'), level: now.level, team: now.team };
  return MILESTONES.filter((m) => m.scope === 'company').map((definition) => ({
    definition,
    reached: milestones.find((m) => m.id === definition.id && m.agentId === null) ?? null,
    have: have[definition.metric] ?? 0,
  }));
}

/** 「今天」「昨天」「12 月 3 日」, with the year when it is another one. Local days. */
export function dayText(at: number, now: number): string {
  const d = new Date(at);
  const today = new Date(now);
  const midnight = (x: Date) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const days = Math.round((midnight(today) - midnight(d)) / (24 * 60 * 60 * 1000));
  if (days === 0) return '今天';
  if (days === 1) return '昨天';
  return `${d.getFullYear() === today.getFullYear() ? '' : `${d.getFullYear()} 年 `}${d.getMonth() + 1} 月 ${d.getDate()} 日`;
}

// ---- the open record ---------------------------------------------------------------------------

interface RecordState {
  open: boolean;
  /** What was missed when it was opened: it stays listed while the record is open. */
  missed: readonly WorldMilestone[];
  opener: HTMLElement | null;
}

export const useMilestoneRecord = create<RecordState>(() => ({ open: false, missed: [], opener: null }));

/** Opens the record and counts everything in it as seen. */
export function openMilestoneRecord(milestones: readonly WorldMilestone[], opener: HTMLElement | null = null): void {
  const seen = seenMilestones.get();
  useMilestoneRecord.setState({ open: true, missed: missedMilestones(milestones, seen), opener });
  seenMilestones.set(milestones.map(seenKey));
}

export function closeMilestoneRecord(): void {
  useMilestoneRecord.setState({ open: false, missed: [], opener: null });
}
