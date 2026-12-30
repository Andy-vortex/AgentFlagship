// Milestones in the open 3D office (block U17, logic/celebration.ts): the jump and the nod, the confetti to draw,
// and the short visit of the camera to a new part. Milestones come from world/store.ts subscribeMilestones: each
// once, never one that was backfilled or that a snapshot brought.
import { useCallback, useEffect, useRef, useState } from 'react';
import { subscribeMilestones } from '../../world/store.ts';
import { TOUR_HOLD_MS, celebrationOf, crowdArea, showOf, tourStart, type Stage, type TourStart } from '../logic/celebration.ts';
import type { Bounds, OfficeLevel, OfficePlan, ZoneId } from '../logic/officePlan.ts';
import type { CameraTurns } from '../logic/cameraTurns.ts';
import { CLIPS, playEmote } from '../scene/personMotion';

export interface CelebrationInput extends Stage {
  /** Where everybody is, for the confetti. */
  places: ReadonlyArray<{ x: number; z: number }>;
  plan: OfficePlan;
  /** What the camera shows (CameraReport.focus); undefined before the first report. */
  focus: string | undefined;
  /** Changes with every touch of the user and every camera command, also the ones sent from here. */
  touches: number;
  commandSeq: number;
  turns: CameraTurns;
  goToZone: (zone: ZoneId) => number | null;
  goHome: () => void;
}

/** `crowd`: the confetti falls where most people were when it began (they may walk on); null: over `zone`, the new part. */
export interface Party { seed: number; zone: ZoneId; crowd: Bounds | null }

export function useCelebration(input: CelebrationInput): { party: Party | null; partyOver: () => void } {
  const { plan, focus, touches, commandSeq } = input;
  const now = useRef(input);
  useEffect(() => { now.current = input; });
  const [party, setParty] = useState<Party | null>(null);
  const [expansion, setExpansion] = useState<{ seq: number; level: OfficeLevel } | null>(null);
  const seq = useRef(0);

  useEffect(() => subscribeMilestones(reached => {
    const news = celebrationOf(reached);
    const show = news && showOf(news, now.current);
    if (!show) return;
    seq.current += 1;
    for (const id of show.jump) playEmote(id, CLIPS.jump);
    for (const id of show.nod) playEmote(id, CLIPS.yes);
    if (show.confetti) setParty({ seed: seq.current, zone: show.confetti, crowd: show.level === null ? crowdArea(now.current.places) : null });
    if (show.level !== null) setExpansion({ seq: seq.current, level: show.level });
  }), []);

  // The visit: starts when the grown room is drawn, ends early (without going back) when the user does anything.
  const started = useRef(0);
  const tour = useRef<(TourStart & { touches: number; commandSeq: number }) | null>(null);
  useEffect(() => {
    if (!expansion || started.current === expansion.seq || plan.level < expansion.level) return;
    started.current = expansion.seq;
    const to = tourStart(expansion.level, plan, now.current.focus);
    if (!to) return;
    const { touches, goToZone } = now.current;
    const commandSeq = goToZone(to.zone);
    tour.current = commandSeq === null ? null : { ...to, touches, commandSeq };
  }, [expansion, plan]);
  useEffect(() => {
    const t = tour.current;
    if (!t || focus !== t.zone) return;
    if (touches !== t.touches || commandSeq !== t.commandSeq) {
      tour.current = null;
      return;
    }
    const id = window.setTimeout(() => {
      tour.current = null;
      if (!now.current.turns.isLast(t.commandSeq)) return;  // a card opened by a key, or the like
      if (t.back === 'home') now.current.goHome();
      else now.current.goToZone(t.back);
    }, TOUR_HOLD_MS);
    return () => window.clearTimeout(id);
  }, [focus, touches, commandSeq]);

  return { party, partyOver: useCallback(() => setParty(null), []) };
}
