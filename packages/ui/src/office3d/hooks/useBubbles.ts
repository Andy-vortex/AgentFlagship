// External bubble store + React hook for the 3D office (no setState inside effects).
// Derives real state-change, lunch and payday speech bubbles, plus persistent mood chips.
import { useEffect, useMemo, useState, useSyncExternalStore } from 'react';
import { MILESTONES } from '@agent-office/shared/world';
import { subscribeLedgerAppended, subscribeMilestones, useWorldStore } from '../../world/store.ts';
import { paidMembers } from '../logic/coinFloat.ts';
import {
  EMPTY_BUBBLES,
  LUNCH,
  expireBubbles,
  factsBetween,
  lunchFacts,
  moodOfKind,
  offerBubbles,
  persistentMoods,
  sayOverride,
  withDrinking,
  type Bubble,
  type BubbleOffer,
  type BubbleState,
  type MemberFact,
  type MoodKey,
} from '../logic/bubbles.ts';
import { drinkingNow, subscribeDrinking } from '../logic/drinking.ts';
import type { OfficeMember } from '../logic/members.ts';
import { voiceLine, type Voice } from '../logic/voice.ts';
import { useLocalMinutes } from './useEnvironment.ts';

/** Quiet window after mount so initial batched data arrivals are not mistaken for live state changes. */
export const MOUNT_QUIET_MS = 3_000;

const DEFAULT_VOICE: Voice = { tone: 'default', catchphrase: '' };

export interface FactInput extends MemberFact {
  mood?: MoodKey | null;
  hold?: boolean;
  voice?: Voice;
}

export interface BubbleStore {
  observeMembers(members: readonly OfficeMember[], voices: ReadonlyMap<string, Voice>): void;
  observeClock(minutes: number, members: readonly OfficeMember[], voices: ReadonlyMap<string, Voice>): void;
  offerSalary(agentIds: readonly string[], voices?: ReadonlyMap<string, Voice>): void;
  /** Public entry point for milestones (K4) and the test switch. */
  offerFacts(list: readonly FactInput[], voices?: ReadonlyMap<string, Voice>): void;
  subscribe(listener: () => void): () => void;
  getSnapshot(): BubbleState;
  activate(): void;
  dispose(): void;
}

export function createBubbleStore(clock: () => number = Date.now): BubbleStore {
  let state: BubbleState = EMPTY_BUBBLES;
  let prevMembers: readonly OfficeMember[] | null = null;
  let present: ReadonlySet<string> = new Set();
  let storedVoices: ReadonlyMap<string, Voice> = new Map();
  const saidLunch = new Set<string>();
  let lunchInitialized = false;
  const mountedAt = clock();
  let timer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;
  const listeners = new Set<() => void>();

  const emit = () => {
    for (const listener of [...listeners]) listener();
  };

  const clearTimer = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };

  const schedule = () => {
    clearTimer();
    if (disposed) return;
    let earliest = Infinity;
    for (const b of state.active) {
      if (Number.isFinite(b.until) && b.until < earliest) earliest = b.until;
    }
    if (!Number.isFinite(earliest)) return;
    const delay = Math.max(0, earliest - clock());
    timer = setTimeout(() => {
      timer = null;
      const next = expireBubbles(state, clock(), present);
      if (next !== state) {
        state = next;
        emit();
      }
      schedule();
    }, delay);
  };

  const commit = (next: BubbleState) => {
    if (next === state) return;
    state = next;
    schedule();
    emit();
  };

  const toOffers = (list: readonly FactInput[], voices: ReadonlyMap<string, Voice>): BubbleOffer[] =>
    list.map(item => {
      const voice = item.voice ?? voices.get(item.memberId) ?? DEFAULT_VOICE;
      return {
        memberId: item.memberId,
        kind: item.fact.kind,
        text: voiceLine(item.fact, voice),
        mood: item.mood !== undefined ? item.mood : moodOfKind(item.fact.kind),
        hold: item.hold,
      };
    });

  const offerFacts = (list: readonly FactInput[], voices?: ReadonlyMap<string, Voice>) => {
    if (list.length === 0) return;
    const now = clock();
    const vMap = voices ?? storedVoices;
    commit(offerBubbles(state, toOffers(list, vMap), now, present));
  };

  return {
    observeMembers(members, voices) {
      storedVoices = voices;
      present = new Set(members.map(m => m.id));
      const now = clock();
      const afterExpire = expireBubbles(state, now, present);
      if (now - mountedAt < MOUNT_QUIET_MS) {
        prevMembers = members;
        commit(afterExpire);
        return;
      }
      const facts = factsBetween(prevMembers, members);
      prevMembers = members;
      if (facts.length === 0) {
        commit(afterExpire);
        return;
      }
      commit(offerBubbles(afterExpire, toOffers(facts, voices), now, present));
    },

    observeClock(minutes, members, voices) {
      storedVoices = voices;
      present = new Set(members.map(m => m.id));
      if (minutes < LUNCH.from || minutes >= LUNCH.to) {
        saidLunch.clear();
        lunchInitialized = true;
        return;
      }
      if (!lunchInitialized || clock() - mountedAt < MOUNT_QUIET_MS) {
        for (const m of members) {
          if (m.activity === 'resting') saidLunch.add(m.id);
        }
        lunchInitialized = true;
        return;
      }
      const facts = lunchFacts(members, minutes, saidLunch);
      if (facts.length > 0) offerFacts(facts, voices);
    },

    offerSalary(agentIds, voices) {
      const facts: FactInput[] = [];
      const seen = new Set<string>();
      for (const id of agentIds) {
        if (!present.has(id) || seen.has(id)) continue;
        seen.add(id);
        facts.push({ memberId: id, fact: { kind: 'salary' } });
      }
      if (facts.length > 0) offerFacts(facts, voices);
    },

    offerFacts,

    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },

    getSnapshot() {
      return state;
    },

    activate() {
      disposed = false;
      schedule();
    },

    dispose() {
      disposed = true;
      clearTimer();
    },
  };
}

const NOBODY: ReadonlySet<string> = new Set();

export function useBubbles(
  members: readonly OfficeMember[],
  /** Members carrying a folder over now (block WU6b): no mood chip for them. */
  carrying: ReadonlySet<string> = NOBODY,
  /** Members who are asleep in the picture: the Zz chip is theirs. */
  asleep: ReadonlySet<string> = NOBODY,
): { active: readonly Bubble[]; chips: ReadonlyArray<{ memberId: string; mood: MoodKey }> } {
  const [store] = useState(() => createBubbleStore());
  const worldMembers = useWorldStore(s => s.members);
  const minutes = useLocalMinutes();

  const voices = useMemo(() => {
    const map = new Map<string, Voice>();
    for (const [id, profile] of Object.entries(worldMembers)) {
      map.set(id, { tone: profile.tonePreset, catchphrase: profile.catchphrase });
    }
    return map;
  }, [worldMembers]);

  useEffect(() => {
    store.activate();
    return () => store.dispose();
  }, [store]);

  useEffect(() => {
    store.observeMembers(members, voices);
  }, [store, members, voices]);

  useEffect(() => {
    const override = sayOverride(typeof window === 'undefined' ? undefined : window);
    if (!override || override.offers.length === 0) return;
    store.offerFacts(
      override.offers.map(o => ({
        memberId: o.memberId,
        fact: o.fact,
        hold: override.hold,
        voice: { tone: o.tone, catchphrase: o.catchphrase ?? '' },
      })),
    );
  }, [store]);

  useEffect(() => {
    store.observeClock(minutes, members, voices);
  }, [store, minutes, members, voices]);

  useEffect(() => subscribeLedgerAppended(news => {
    store.offerSalary(paidMembers(news.entries));
  }), [store]);

  // A member's new badge, said by the member; a company milestone is the banner's (components/world/PayrollToasts.tsx).
  useEffect(() => subscribeMilestones(reached => {
    store.offerFacts(reached.flatMap(m => {
      const badge = m.agentId === null ? undefined : MILESTONES.find(d => d.id === m.id)?.name;
      return badge && m.agentId !== null ? [{ memberId: m.agentId, fact: { kind: 'milestone' as const, milestone: badge } }] : [];
    }));
  }), [store]);

  const state = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const lasting = useMemo(() => persistentMoods(members, minutes, state.active, carrying, asleep), [members, minutes, state.active, carrying, asleep]);
  const drinking = useSyncExternalStore(subscribeDrinking, drinkingNow, drinkingNow);
  const chips = useMemo(() => withDrinking(lasting, members, state.active, carrying, drinking), [lasting, members, state.active, carrying, drinking]);

  return { active: state.active, chips };
}
