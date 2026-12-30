// Speech bubble facts, frequency rules, mood icons and test switch for the 3D office.
// Pure; runs under node --test with injected timestamps.
import { doneBetween } from './gestureCues.ts';
import { isHalted, type OfficeMember } from './members.ts';
import { TEMPLATES, type VoiceFact, type VoiceKind } from './voice.ts';

export const BUBBLE_MS = 4_000;        // a line stays 4 s
export const SPEAK_GAP_MS = 20_000;    // one line per member per 20 s
export const MAX_BUBBLES = 4;          // at most 4 lines in the room at once
export const MAX_CHIPS = 6;            // at most 6 mood chips without a line
export const LUNCH = { from: 720, to: 810 } as const; // local minutes, 12:00–13:30

export type MoodKey = 'planning' | 'reviewing' | 'reworking' | 'failed' | 'tea' | 'lunch' | 'asleep' | 'celebrate' | 'hello' | 'handoff' | 'done' | 'offline';

export type MoodIconName =
  | 'Lightbulb' | 'Search' | 'Repeat' | 'TriangleAlert'
  | 'Coffee' | 'Moon' | 'PartyPopper' | 'Hand' | 'FolderOpen' | 'ThumbsUp' | 'Ellipsis';

export interface Bubble {
  key: string;
  memberId: string;
  kind: VoiceKind;
  text: string;
  mood: MoodKey | null;
  until: number;
}

export interface BubbleState {
  active: readonly Bubble[];
  lastSpoke: ReadonlyMap<string, number>;
  seq: number;
}

export const EMPTY_BUBBLES: BubbleState = {
  active: [],
  lastSpoke: new Map(),
  seq: 0,
};

export interface BubbleOffer {
  memberId: string;
  kind: VoiceKind;
  text: string | null;
  mood: MoodKey | null;
  hold?: boolean;
}

export interface MemberFact {
  memberId: string;
  fact: VoiceFact;
}

const PRIORITY: Readonly<Record<VoiceKind, number>> = {
  failed: 0,
  approval: 1,
  receipt: 1,
  milestone: 2,
  salary: 3,
  review: 4,
  done: 4,
  rework: 5,
  start: 6,
  arrive: 7,
  waitNamed: 8,
  waitQueue: 8,
  waitTeam: 8,
  lunch: 9,
};

const KNOWN_KINDS: ReadonlySet<string> = new Set(Object.keys(TEMPLATES));

function compareCodeUnits(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function nonEmpty(value: string | undefined): string | null {
  if (!value) return null;
  const trimmed = value.trim();
  return trimmed ? trimmed : null;
}

/** Derives real state-change facts between two member snapshots. Nothing on first mount or around offline snapshots. */
export function factsBetween(before: readonly OfficeMember[] | null, after: readonly OfficeMember[]): MemberFact[] {
  if (before === null) return [];
  if (before.some(m => m.activity === 'offline') || after.some(m => m.activity === 'offline')) return [];

  const prevById = new Map(before.map(m => [m.id, m]));
  const out: MemberFact[] = [];
  // A finished task (block SW-F) is said also by a member who goes straight on with the next one.
  for (const d of doneBetween(before, after)) if (d.title) out.push({ memberId: d.id, fact: { kind: 'done', title: d.title } });

  for (const m of after) {
    const prev = prevById.get(m.id);
    if (!prev) {
      if (before.length > 0) out.push({ memberId: m.id, fact: { kind: 'arrive' } });
      continue;
    }
    const prevKey = prev.phase ?? prev.activity;
    const nextKey = m.phase ?? m.activity;
    if (prevKey === nextKey) continue;

    const title = nonEmpty(m.taskTitle);
    if (m.phase === 'failed') {
      if (title) out.push({ memberId: m.id, fact: { kind: 'failed', title } });
    } else if (m.activity === 'waitingUser') {
      // A due sentence that waits to be started is no plan: the bubble's words are about a plan.
      if (m.action?.type === 'approval' && m.action.held) continue;
      if (m.action?.type === 'approval') out.push({ memberId: m.id, fact: { kind: 'approval' } });
      else if (title) out.push({ memberId: m.id, fact: { kind: 'receipt', title } });
    } else if (m.phase === 'reviewing') {
      if (title) out.push({ memberId: m.id, fact: { kind: 'review', title } });
    } else if (m.phase === 'reworking') {
      if (title) out.push({ memberId: m.id, fact: { kind: 'rework', title } });
    } else if (m.activity === 'working') {
      if (prev.activity !== 'working' && !isHalted(prev.activity) && !m.planning && title) {
        out.push({ memberId: m.id, fact: { kind: 'start', title } });
      }
    } else if (m.activity === 'waitingColleague') {
      const waitingFor = nonEmpty(m.waitingFor);
      if (waitingFor) out.push({ memberId: m.id, fact: { kind: 'waitNamed', name: waitingFor } });
      else if (m.isSupervisor && !title) out.push({ memberId: m.id, fact: { kind: 'waitTeam' } });
      else out.push({ memberId: m.id, fact: { kind: 'waitQueue' } });
    }
  }

  return out.sort((a, b) => compareCodeUnits(a.memberId, b.memberId));
}

/** Emits a lunch fact once per resting member during the 12:00–13:30 local window; clears `said` outside it. */
export function lunchFacts(members: readonly OfficeMember[], minutes: number, said: Set<string>): MemberFact[] {
  if (minutes < LUNCH.from || minutes >= LUNCH.to) {
    said.clear();
    return [];
  }
  const out: MemberFact[] = [];
  for (const m of members) {
    if (m.activity !== 'resting' || said.has(m.id)) continue;
    said.add(m.id);
    out.push({ memberId: m.id, fact: { kind: 'lunch' } });
  }
  return out.sort((a, b) => compareCodeUnits(a.memberId, b.memberId));
}

/** Emits payday facts for paid members who are currently present in the room. */
export function salaryFacts(paid: readonly string[], present: ReadonlySet<string>): MemberFact[] {
  const seen = new Set<string>();
  const out: MemberFact[] = [];
  for (const id of paid) {
    if (!present.has(id) || seen.has(id)) continue;
    seen.add(id);
    out.push({ memberId: id, fact: { kind: 'salary' } });
  }
  return out;
}

/** Drops expired bubbles and bubbles for members who left the room. Returns the same object when unchanged. */
export function expireBubbles(state: BubbleState, now: number, present: ReadonlySet<string>): BubbleState {
  const next = state.active.filter(b => b.until > now && present.has(b.memberId));
  if (next.length === state.active.length) return state;
  return { ...state, active: next };
}

/** Applies priority, cooldown (20 s per member), and room cap (4 at once). Dropped offers are never queued. */
export function offerBubbles(
  state: BubbleState,
  offers: readonly BubbleOffer[],
  now: number,
  present: ReadonlySet<string>,
): BubbleState {
  const base = expireBubbles(state, now, present);
  const sorted = offers
    .filter(o => o.text !== null)
    .sort((a, b) => PRIORITY[a.kind] - PRIORITY[b.kind] || compareCodeUnits(a.memberId, b.memberId));

  if (sorted.length === 0) return base;

  const active = [...base.active];
  const activeIds = new Set(active.map(b => b.memberId));
  const lastSpoke = new Map(base.lastSpoke);
  let seq = base.seq;
  let changed = false;

  for (const offer of sorted) {
    if (!present.has(offer.memberId)) continue;
    if (activeIds.has(offer.memberId)) continue;
    const prevSpoke = lastSpoke.get(offer.memberId);
    if (prevSpoke !== undefined && now - prevSpoke < SPEAK_GAP_MS) continue;
    if (active.length >= MAX_BUBBLES) break;
    seq += 1;
    active.push({
      key: `${offer.memberId}#${seq}`,
      memberId: offer.memberId,
      kind: offer.kind,
      text: offer.text!,
      mood: offer.mood,
      until: offer.hold ? Infinity : now + BUBBLE_MS,
    });
    activeIds.add(offer.memberId);
    lastSpoke.set(offer.memberId, now);
    changed = true;
  }

  return changed ? { active, lastSpoke, seq } : base;
}

export const MOOD: Readonly<Record<MoodKey, { icon: MoodIconName; chip: boolean; label: string }>> = {
  planning: { icon: 'Lightbulb', chip: true, label: '在想方案' },
  reviewing: { icon: 'Search', chip: false, label: '验收' },
  reworking: { icon: 'Repeat', chip: false, label: '返工' },
  failed: { icon: 'TriangleAlert', chip: false, label: '出错' },
  tea: { icon: 'Coffee', chip: true, label: '喝水' },
  lunch: { icon: 'Moon', chip: true, label: '午休' },
  asleep: { icon: 'Moon', chip: true, label: '睡着了' },
  celebrate: { icon: 'PartyPopper', chip: true, label: '庆祝' },
  hello: { icon: 'Hand', chip: true, label: '打招呼' },
  handoff: { icon: 'FolderOpen', chip: true, label: '交接' },
  done: { icon: 'ThumbsUp', chip: false, label: '做完了' },
  offline: { icon: 'Ellipsis', chip: true, label: '离线' },
};

export function moodOfKind(kind: VoiceKind): MoodKey | null {
  if (kind === 'salary' || kind === 'milestone') return 'celebrate';
  if (kind === 'arrive') return 'hello';
  if (kind === 'done') return 'done';
  if (kind === 'lunch') return 'lunch';
  return null;
}

/**
 * Persistent mood chips (planning, asleep) for members without an active speech bubble. At most MAX_CHIPS.
 * The Zz is for those who are asleep in the picture (`asleep`: scene/acts.ts asleepInPicture), whatever the hour;
 * at lunch it is called 午休. Nobody who carries a folder over (`carrying`, block WU6b) gets one.
 */
export function persistentMoods(
  members: readonly OfficeMember[],
  minutes: number,
  active: readonly Bubble[],
  carrying: ReadonlySet<string>,
  asleep: ReadonlySet<string>,
): Array<{ memberId: string; mood: MoodKey }> {
  const speaking = new Set([...active.map(b => b.memberId), ...carrying]);
  const isLunch = minutes >= LUNCH.from && minutes < LUNCH.to;
  const out: Array<{ memberId: string; mood: MoodKey }> = [];
  // The connection is gone (block SW-F, design P18): a grey 「…」 on everybody, and nothing else. Not capped: it is one
  // state of the whole room, and six dots among twenty people would say that the others are there.
  if (members.some(m => m.activity === 'offline')) {
    return members.filter(m => m.activity === 'offline').map(m => ({ memberId: m.id, mood: 'offline' as const })).sort((a, b) => compareCodeUnits(a.memberId, b.memberId));
  }

  for (const m of members) {
    if (speaking.has(m.id)) continue;
    if (m.planning && MOOD.planning.chip) {
      out.push({ memberId: m.id, mood: 'planning' });
    } else if (asleep.has(m.id) && m.activity === 'resting') {
      out.push({ memberId: m.id, mood: isLunch ? 'lunch' : 'asleep' });
    }
  }

  return out
    .sort((a, b) => (a.mood === b.mood ? compareCodeUnits(a.memberId, b.memberId) : a.mood === 'planning' ? -1 : 1))
    .slice(0, MAX_CHIPS);
}

/**
 * `chips` (persistentMoods) with a cup for whoever takes a sip in the picture (`drinking`: logic/drinking.ts). It comes
 * last in the order: a sip lasts seconds, so it never takes the place of a lamp or a Zz that stands there longer.
 * One chip or line for each member, and at most MAX_CHIPS, as for the others; none while the connection is gone.
 */
export function withDrinking(
  chips: ReadonlyArray<{ memberId: string; mood: MoodKey }>,
  members: readonly OfficeMember[],
  active: readonly Bubble[],
  carrying: ReadonlySet<string>,
  drinking: ReadonlySet<string>,
): ReadonlyArray<{ memberId: string; mood: MoodKey }> {
  if (drinking.size === 0 || members.some(m => m.activity === 'offline')) return chips;
  const taken = new Set([...chips.map(c => c.memberId), ...active.map(b => b.memberId), ...carrying]);
  const cups = members
    .filter(m => m.activity === 'resting' && drinking.has(m.id) && !taken.has(m.id))
    .map(m => ({ memberId: m.id, mood: 'tea' as const }))
    .sort((a, b) => compareCodeUnits(a.memberId, b.memberId))
    .slice(0, Math.max(0, MAX_CHIPS - chips.length));
  return cups.length > 0 ? [...chips, ...cups] : chips;
}

/** What a Zz chip says when pointed at or read out; null for the other chips. */
export function sleepingLabel(mood: MoodKey): string | null {
  return mood === 'lunch' ? '午休中' : mood === 'asleep' ? '睡着了' : null;
}

/**
 * Test-only switch read once when the bubble store mounts (`window.__AO_OFFICE3D_SAY__`).
 * Accepts only structured facts (never raw sentences); lines still come from `voiceLine` and still pass
 * through `offerBubbles` caps/rules. Never persisted, sent over the network, or allowed to change settings.
 */
export function sayOverride(
  globalObject: unknown,
): { hold: boolean; offers: Array<{ memberId: string; fact: VoiceFact; tone: string; catchphrase?: string }> } | null {
  const raw = (globalObject as { __AO_OFFICE3D_SAY__?: unknown } | undefined)?.__AO_OFFICE3D_SAY__;
  if (!raw || typeof raw !== 'object') return null;
  const obj = raw as { hold?: unknown; facts?: unknown };
  if (!Array.isArray(obj.facts)) return null;

  const hold = obj.hold === true;
  const offers: Array<{ memberId: string; fact: VoiceFact; tone: string; catchphrase?: string }> = [];

  for (const item of obj.facts.slice(0, 8)) {
    if (!item || typeof item !== 'object') continue;
    const rec = item as Record<string, unknown>;
    if (typeof rec.id !== 'string' || !rec.id.trim()) continue;
    if (typeof rec.kind !== 'string' || !KNOWN_KINDS.has(rec.kind)) continue;
    const kind = rec.kind as VoiceKind;

    let fact: VoiceFact | null = null;
    if (kind === 'start' || kind === 'review' || kind === 'rework' || kind === 'failed' || kind === 'done' || kind === 'receipt') {
      if (typeof rec.title === 'string' && rec.title.trim()) fact = { kind, title: rec.title };
    } else if (kind === 'waitNamed') {
      if (typeof rec.name === 'string' && rec.name.trim()) fact = { kind, name: rec.name };
    } else if (kind === 'milestone') {
      if (typeof rec.milestone === 'string' && rec.milestone.trim()) fact = { kind, milestone: rec.milestone };
    } else {
      fact = { kind };
    }

    if (!fact) continue;
    const tone = typeof rec.tone === 'string' ? rec.tone : 'default';
    const catchphrase = typeof rec.catchphrase === 'string' ? rec.catchphrase : undefined;
    offers.push({ memberId: rec.id, fact, tone, ...(catchphrase !== undefined ? { catchphrase } : {}) });
  }

  return { hold, offers };
}
