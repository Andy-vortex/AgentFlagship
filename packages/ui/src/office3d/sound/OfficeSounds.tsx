// Renderless bridge connecting 3D office visibility, typing activity, and ledger announcements
// to the Web Audio sound engine.
import { useCallback, useEffect } from 'react';
import { useLedgerAnnouncements } from '../../world/hooks.ts';
import { subscribeMilestones, useWorldStore, type LedgerAnnouncement } from '../../world/store.ts';
import { cueForAnnouncement } from './cues.ts';
import { soundEngine } from './engine.ts';
import { startTune } from './music.ts';

export interface OfficeSoundsProps {
  visible: boolean;
  typing: number;
  reducedMotion: boolean;
  /** Somebody listens at the music corner (block U10). */
  music?: boolean;
}

export function OfficeSounds({ visible, typing, reducedMotion, music = false }: OfficeSoundsProps): null {
  useEffect(() => {
    const engine = soundEngine();
    const syncEnvironment = () => {
      engine.setConditions({
        pageVisible: typeof document === 'undefined' ? true : document.visibilityState !== 'hidden',
        focused: typeof document === 'undefined' ? true : document.hasFocus(),
      });
    };
    const onFocus = () => engine.setConditions({ focused: true });
    const onBlur = () => engine.setConditions({ focused: false });

    syncEnvironment();
    document.addEventListener('visibilitychange', syncEnvironment);
    window.addEventListener('focus', onFocus);
    window.addEventListener('blur', onBlur);
    return () => {
      document.removeEventListener('visibilitychange', syncEnvironment);
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('blur', onBlur);
      engine.setConditions({ viewVisible: false, typing: 0 });
    };
  }, []);

  useEffect(() => {
    soundEngine().setConditions({
      viewVisible: visible,
      typing,
      reducedMotion,
    });
  }, [visible, typing, reducedMotion]);

  const tune = music && visible;
  useEffect(() => (tune
    ? startTune(cue => soundEngine().play(cue), { set: (fn, ms) => window.setTimeout(fn, ms), clear: id => window.clearTimeout(id) })
    : undefined), [tune]);

  const onAnnouncement = useCallback((announcement: LedgerAnnouncement) => {
    const items = useWorldStore.getState().catalog?.items;
    const categoryOf = (itemId: string) => items?.find((item) => item.id === itemId)?.category ?? null;
    const cue = cueForAnnouncement(announcement, categoryOf);
    if (cue) {
      soundEngine().play(cue);
    }
  }, []);

  useLedgerAnnouncements(onAnnouncement);

  // A company milestone; buying a room already played this cue a moment ago (cues.ts minGapMs keeps it to one).
  useEffect(() => subscribeMilestones(reached => {
    if (reached.some(m => m.agentId === null)) soundEngine().play('milestone');
  }), []);

  return null;
}
