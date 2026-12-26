// Before the local service kept them, the badge each member wears and the milestones the user had seen lived in this
// browser's storage. Both move over once: written to the service first, and only then removed here, so a failure in
// between loses nothing and the next start tries again.
import type { WorldMilestone } from '@agent-office/shared';
import { milestoneKey } from '../../world/model.ts';
import { useWorldStore } from '../../world/store.ts';
import { storedJson } from '../../utils/storedJson.ts';

/** Member id to badge id; null: nothing left here. */
const keptPins = storedJson<Readonly<Record<string, unknown>> | null>('ao.world.pinnedBadges', (raw) => (
  raw && typeof raw === 'object' && !Array.isArray(raw) ? raw as Record<string, unknown> : null));

/** `<milestoneKey>@<when>`: in another world the same milestone was news again. null: nothing left here. */
const keptSeen = storedJson<readonly unknown[] | null>('ao.world.milestonesSeen', (raw) => (Array.isArray(raw) ? raw : null));

async function movePins(): Promise<void> {
  const kept = keptPins.read();
  if (!kept) return;
  let done = true;
  for (const [agentId, badge] of Object.entries(kept)) {
    const { members, memberStats, updateMemberProfile } = useWorldStore.getState();
    const member = Object.hasOwn(members, agentId) ? members[agentId] : undefined;
    // The service's own choice goes first; a badge the member does not have cannot be worn.
    if (typeof badge !== 'string' || !member || member.pinnedBadge || !memberStats[agentId]?.badges.includes(badge)) continue;
    // A service that does not know the field would drop it silently.
    if (member.pinnedBadge === undefined) { done = false; continue; }
    const saved = await updateMemberProfile(agentId, { pinnedBadge: badge });
    if (!saved.ok && saved.error.kind !== 'world') done = false;
  }
  if (done) keptPins.remove();
}

async function moveSeen(): Promise<void> {
  const kept = keptSeen.read();
  if (!kept) return;
  const told = new Set(kept);
  const { milestones, markMilestonesSeen } = useWorldStore.getState();
  if (await markMilestonesSeen(milestones.filter((m: WorldMilestone) => told.has(`${milestoneKey(m)}@${m.achievedAt}`)))) keptSeen.remove();
}

let running: Promise<void> | null = null;

/**
 * Once the world is there: moves over what this browser kept; then, on the very first look, everything reached so
 * far counts as seen (it is history, not news).
 */
export function settleKept(): Promise<void> {
  return running ??= (async () => {
    await moveSeen();
    const { status, milestones, milestonesSeen, markMilestonesSeen } = useWorldStore.getState();
    if (status === 'ready' && milestonesSeen === null) await markMilestonesSeen(milestones);
    await movePins();
  })().finally(() => { running = null; });
}
