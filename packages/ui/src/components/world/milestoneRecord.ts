// The record of milestones: what was reached and when, and which of it nobody has been shown yet because the
// app was closed (or not connected) at that moment. The banner (PayrollToasts) tells the live ones and then
// they are gone; this is where all of them can be looked up later. What was seen is kept by the local service
// (WorldSnapshot.milestonesSeen), not by the browser.
import { create } from 'zustand';
import type { MemberStats, WorldMilestone, WorldMilestoneRef } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import { milestoneKey } from '../../world/model.ts';
import { useWorldStore } from '../../world/store.ts';
import type { BadgeView } from './memberGrowth.ts';

const DEFINED = new Map(MILESTONES.map((m) => [m.id, m]));

/** Only what this version can name. */
export function knownMilestones(milestones: readonly WorldMilestone[]): WorldMilestone[] {
  return milestones.filter((m) => DEFINED.has(m.id));
}

/** Reached while nobody was looking, newest first. Nothing on the first look (null): those are history, not news. */
export function missedMilestones(milestones: readonly WorldMilestone[], seen: readonly WorldMilestoneRef[] | null): WorldMilestone[] {
  if (seen === null) return [];
  const told = new Set(seen.map(milestoneKey));
  return knownMilestones(milestones).filter((m) => !told.has(milestoneKey(m))).reverse();
}

/** What rememberShown needs of `document`. */
export interface PageSight {
  hidden: boolean;
  addEventListener(type: 'visibilitychange', listener: () => void): void;
  removeEventListener(type: 'visibilitychange', listener: () => void): void;
}

/**
 * Counts the live banners as seen, each once somebody can see it: a hidden page keeps its banner until then
 * (payrollFeedback.ts whileVisible), and a page closed before that leaves it for the record. Returns stop.
 */
export function rememberShown(
  page: PageSight,
  subscribe: (listener: (reached: WorldMilestone[]) => void) => () => void,
  mark: (seen: readonly WorldMilestoneRef[]) => void,
): () => void {
  let waiting: WorldMilestone[] = [];
  const told = () => {
    if (page.hidden || !waiting.length) return;
    mark(waiting);
    waiting = [];
  };
  const stop = subscribe((reached) => { waiting.push(...reached); told(); });
  page.addEventListener('visibilitychange', told);
  return () => { stop(); page.removeEventListener('visibilitychange', told); };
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

/** The same for the narrow card of a badge: 「12月3日」, and only digits with the year of another one, so it fits on one line. */
export function badgeDayText(at: number, now: number): string {
  const d = new Date(at);
  const text = dayText(at, now);
  return /年/.test(text) ? `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()} ` : text.replaceAll(' ', '');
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
  const { milestonesSeen, markMilestonesSeen } = useWorldStore.getState();
  useMilestoneRecord.setState({ open: true, missed: missedMilestones(milestones, milestonesSeen), opener });
  void markMilestonesSeen(milestones);
}

export function closeMilestoneRecord(): void {
  useMilestoneRecord.setState({ open: false, missed: [], opener: null });
}
