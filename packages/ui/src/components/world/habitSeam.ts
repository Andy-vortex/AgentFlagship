// The 「小习惯」 field of the member profile form (design ext-world-complete.md 6.4) and where its data comes from.
// The habits themselves belong to the 3D office's routine (block SW-A, office3d/logic/habits.ts), which is not in
// this branch: with no source the field does not show and the form reads and saves nothing about it. To connect it,
// replace the `null` of `source` below with
//   { habits: HABITS, habitOf, textOf: (p) => p.habit ?? '', patchOf: (habit) => ({ habit }) }
// (HABITS and habitOf from '../../office3d/logic/habits.ts'; `habit` in WorldMemberProfile and its update request).
import type { UpdateMemberProfileRequest, WorldMemberProfile } from '@agent-office/shared';

export interface HabitOption { id: string; label: string; about: string }

export interface HabitSource {
  habits: readonly HabitOption[];
  /** The habit in force: the one the text names, otherwise one fixed by the member's id. */
  habitOf(agentId: string, text?: string | null): string;
  /** What the profile says; '' when nothing was chosen. */
  textOf(profile: WorldMemberProfile): string;
  /** The change that saves a choice. */
  patchOf(text: string): Omit<UpdateMemberProfileRequest, 'revision'>;
}

let source: HabitSource | null = null;

export const habitSource = (): HabitSource | null => source;
/** For tests: a stand-in, or null for none. */
export function setHabitSource(next: HabitSource | null): void { source = next; }

export interface HabitChoice { text: string; name: string; hint: string }

/** The choices of the field: the default first, the member's own words if they have some, then every habit. */
export function habitChoices(from: HabitSource, agentId: string, saved: string): HabitChoice[] {
  const label = (id: string) => from.habits.find((h) => h.id === id)?.label ?? '';
  const own = saved && !from.habits.some((h) => h.label === saved)
    ? [{ text: saved, name: saved, hint: `现在写的这几个字，按「${label(from.habitOf(agentId, saved))}」算` }] : [];
  return [
    { text: '', name: '不指定', hint: `每人本来就有一个，这位是「${label(from.habitOf(agentId))}」` },
    ...own,
    ...from.habits.map((h) => ({ text: h.label, name: h.label, hint: h.about })),
  ];
}
