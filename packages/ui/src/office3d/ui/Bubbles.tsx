// Decorative speech bubbles and mood chips above the name tags.
// Rendered inside TagLayer's aria-hidden container; never announces to screen readers.
import {
  Coffee,
  Ellipsis,
  FolderOpen,
  Hand,
  Lightbulb,
  Moon,
  PartyPopper,
  Repeat,
  Search,
  ThumbsUp,
  TriangleAlert,
  type LucideIcon,
} from 'lucide-react';
import { MOOD, sleepingLabel, type Bubble, type MoodIconName, type MoodKey } from '../logic/bubbles.ts';

const ICONS: Readonly<Record<MoodIconName, LucideIcon>> = {
  Lightbulb,
  Search,
  Repeat,
  TriangleAlert,
  Coffee,
  Moon,
  PartyPopper,
  Hand,
  FolderOpen,
  ThumbsUp,
  Ellipsis,
};

function MoodIcon({ mood, size }: { mood: MoodKey; size: number }) {
  const Icon = ICONS[MOOD[mood].icon];
  return <Icon size={size} aria-hidden="true" style={{ flex: 'none' }} />;
}

export interface BubblesProps {
  active: readonly Bubble[];
  chips: ReadonlyArray<{ memberId: string; mood: MoodKey }>;
  register: (id: string, el: HTMLDivElement | null) => void;
}

export function Bubbles({ active, chips, register }: BubblesProps) {
  return (
    <>
      {active.map(b => (
        <div
          key={b.key}
          className="o3d-bubble"
          data-testid="office3d-bubble"
          data-member={b.memberId}
          data-kind={b.kind}
          data-mood={b.mood ?? undefined}
          data-hidden=""
          ref={el => register(`b:${b.key}`, el)}
        >
          {b.mood && <MoodIcon mood={b.mood} size={12} />}
          <span className="o3d-bubble__text text-ao-caption">{b.text}</span>
        </div>
      ))}
      {chips.map(c => (
        <div
          key={`chip:${c.memberId}`}
          className="o3d-mood"
          data-testid="office3d-mood"
          data-member={c.memberId}
          data-mood={c.mood}
          title={sleepingLabel(c.mood) ?? undefined}
          data-hidden=""
          ref={el => register(`c:${c.memberId}:${c.mood}`, el)}
        >
          {sleepingLabel(c.mood) ? (
            <>
              <MoodIcon mood={c.mood} size={11} />
              <span className="o3d-mood__zz text-ao-caption">Zz</span>
            </>
          ) : (
            <MoodIcon mood={c.mood} size={14} />
          )}
        </div>
      ))}
    </>
  );
}
