import type { ReactElement } from 'react';
import { stateNamed } from '../utils/shownStatus';
import type { MemberTone } from '../utils/teamVoice';
import { HaltMark } from './HaltMark';

interface ToneMark {
  /** Read out and shown on hover: the state in a word or two. */
  name: string;
  /** Tells the states apart by itself, in grey and at this size (test/member-tone-mark.test.ts); the colour only helps. */
  shape: ReactElement;
  color: string;
}

const drawn = 'w-2.5 h-2.5';

/**
 * The sign of each state at a member. The user is colour-blind, so each has an outline of its own: a ring that is not
 * closed and turns, an hourglass and three dots (what the 3D office has for 等你 and 等同事), a triangle with an
 * exclamation mark cut out, two bars, a bar and a triangle. null: nothing to say at the avatar. A new state has to be entered here to compile.
 */
export const TONE_MARKS: Readonly<Record<MemberTone, ToneMark | null>> = {
  working: {
    name: '在忙', color: 'text-ao-accent',
    shape: (
      <svg viewBox="0 0 12 12" className={`${drawn} animate-spin [animation-duration:2.4s]`} fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" aria-hidden="true">
        <path d="M6 1.6A4.4 4.4 0 1 0 10.4 6" />
      </svg>
    ),
  },
  waiting: {
    name: '等你', color: 'text-amber-700 dark:text-amber-400',
    shape: (
      <svg viewBox="0 0 12 12" className={drawn} fill="currentColor" aria-hidden="true">
        <path d="M1.8 0h8.4v2.2L7 6l3.2 3.8V12H1.8V9.8L5 6 1.8 2.2Z" />
      </svg>
    ),
  },
  waitingOthers: {
    name: '等同事', color: 'text-ao-secondary',
    shape: (
      <svg viewBox="0 0 12 12" className={drawn} fill="currentColor" aria-hidden="true">
        <path d="M.1 6a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0ZM4.4 6a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0ZM8.7 6a1.6 1.6 0 1 0 3.2 0a1.6 1.6 0 1 0-3.2 0Z" />
      </svg>
    ),
  },
  failed: {
    name: '出错', color: 'text-red-600 dark:text-red-400',
    shape: (
      <svg viewBox="0 0 12 12" className={drawn} fill="currentColor" fillRule="evenodd" aria-hidden="true">
        <path d="M6 .3 12 11.6H0ZM5.2 4.2v3.6h1.6V4.2ZM5.2 8.7v1.6h1.6V8.7Z" />
      </svg>
    ),
  },
  paused: { name: stateNamed('PAUSED').list, color: 'text-ao-primary', shape: <HaltMark shape="pause" className={drawn} /> },
  partly: { name: stateNamed('PARTLY').list, color: 'text-ao-primary', shape: <HaltMark shape="partly" className={drawn} /> },
  done: null,
  idle: null,
  absent: null,
};

/** The sign of a state: 14 px with its ground, 10 px drawn. Nothing for the states that have none. */
export function MemberToneMark({ tone, className = '' }: { tone?: MemberTone; className?: string }) {
  const mark = tone && TONE_MARKS[tone];
  if (!mark) return null;
  return (
    <span role="img" aria-label={mark.name} title={mark.name} data-mark={tone}
      className={`w-3.5 h-3.5 shrink-0 rounded-full ao-tone-mark flex items-center justify-center ${mark.color} ${className}`}>
      {mark.shape}
    </span>
  );
}
