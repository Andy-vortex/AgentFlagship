// What a member has earned, for the profile panel and the 3D card (design 4.4): the title that comes with
// deliveries, days since joining, and the badges, reached or not. Counted by the local service
// (WorldSnapshot.memberStats, milestones); nothing here changes who gets work, or how it is reviewed.
import type { MemberStats, MilestoneDefinition, MilestoneMetric, WorldMilestone } from '@agent-office/shared';
import { MILESTONES } from '@agent-office/shared/world';
import { storedJson } from '../../utils/storedJson.ts';

const DAY = 24 * 60 * 60 * 1000;

/** Earned by delivering; not a position, which the user gives (org). */
export const GROWTH_TITLES: ReadonlyArray<{ from: number; name: string }> = [
  { from: 0, name: '新人' }, { from: 10, name: '熟手' }, { from: 50, name: '骨干' }, { from: 200, name: '元老' },
];

export interface GrowthTitle {
  name: string;
  /** The title after this one and how many deliveries it takes; null at the top. */
  next: { name: string; left: number } | null;
}

export function growthTitle(deliveries: number): GrowthTitle {
  const at = GROWTH_TITLES.findLastIndex((t) => deliveries >= t.from);
  const next = GROWTH_TITLES[at + 1];
  return { name: GROWTH_TITLES[Math.max(0, at)].name, next: next ? { name: next.name, left: next.from - deliveries } : null };
}

/** Whole days since joining, as the days badges count them; null for a member whose profile was never stored. */
export function daysJoined(stats: Pick<MemberStats, 'joinedAt'>, now: number): number | null {
  return stats.joinedAt === null ? null : Math.max(0, Math.floor((now - stats.joinedAt) / DAY));
}

export interface BadgeView {
  definition: MilestoneDefinition;
  /** When it was reached; null: not yet. */
  reached: WorldMilestone | null;
  /** What the member has of the badge's metric now. */
  have: number;
}

const UNIT: Partial<Record<MilestoneMetric, string>> = { deliveries: '次', cleanTier3: '次', reworkedDelivered: '次', days: '天', team: '位' };

/** 「7 / 10 次」 for a badge that is not there yet; empty for one of a kind (「第一次……」 says it all). */
export function badgeProgress({ definition, reached, have }: Pick<BadgeView, 'definition' | 'reached' | 'have'>): string {
  const unit = UNIT[definition.metric];
  return reached || definition.target <= 1 || !unit ? '' : `${Math.min(have, definition.target)} / ${definition.target} ${unit}`;
}

export function memberBadges(stats: MemberStats, milestones: readonly WorldMilestone[], agentId: string, now: number): BadgeView[] {
  const have: Partial<Record<MilestoneMetric, number>> = {
    deliveries: stats.deliveries, cleanTier3: stats.cleanTier3, reworkedDelivered: stats.reworkedDelivered, days: daysJoined(stats, now) ?? 0,
  };
  return MILESTONES.filter((m) => m.scope === 'member').map((definition) => ({
    definition,
    reached: milestones.find((m) => m.id === definition.id && m.agentId === agentId) ?? null,
    have: have[definition.metric] ?? 0,
  }));
}

export function badgeById(id: string): MilestoneDefinition | null {
  return MILESTONES.find((m) => m.id === id) ?? null;
}

// ---- the badge worn on the card ---------------------------------------------------------------

/** Which badge each member wears on the card. Remembered by this computer: the local service has no field for it. */
export type PinnedBadges = Readonly<Record<string, string>>;

export const pinnedBadges = storedJson<PinnedBadges>('ao.world.pinnedBadges', (raw) => (raw && typeof raw === 'object' && !Array.isArray(raw)
  ? Object.fromEntries(Object.entries(raw).filter((e): e is [string, string] => typeof e[1] === 'string')) : {}));

export function togglePin(pins: PinnedBadges, agentId: string, badgeId: string): PinnedBadges {
  const { [agentId]: worn, ...others } = pins;
  return worn === badgeId ? others : { ...others, [agentId]: badgeId };
}

/** The badge on the card; only one the member really has. */
export function wornBadge(pins: PinnedBadges, stats: Pick<MemberStats, 'badges'>, agentId: string): MilestoneDefinition | null {
  const id = Object.prototype.hasOwnProperty.call(pins, agentId) ? pins[agentId] : null;
  return id && stats.badges.includes(id) ? badgeById(id) : null;
}
