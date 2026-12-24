// The 「小习惯」 field of the member profile form: what a member likes to do while resting. Native radio buttons, as
// in CharacterPicker.tsx: arrow keys move inside the group, Tab moves past it, and the dot says which one is on.
import React from 'react';
import type { HabitChoice } from './habitSeam.ts';

interface HabitPickerProps {
  choices: readonly HabitChoice[];
  value: string;
  onChange: (text: string) => void;
}

export const HabitPicker: React.FC<HabitPickerProps> = ({ choices, value, onChange }) => (
  <fieldset className="space-y-1" data-testid="profile-habit">
    <legend className="text-ao-body font-medium text-ao-primary mb-1">小习惯</legend>
    <p className="text-ao-caption text-ao-muted">在 3D 办公室里歇着时爱做什么。只改样子，不影响分工和干活。</p>
    <div className="grid grid-cols-1 gap-1">
      {choices.map(({ text, name, hint }) => {
        const checked = text === value;
        return (
          <label
            key={text}
            className={`grid grid-cols-[auto_1fr] items-start gap-x-2 px-2 py-1.5 rounded-md border cursor-pointer transition-colors duration-ao-fast ${
              checked ? 'border-ao-strong bg-ao-active' : 'border-ao-hairline hover:bg-ao-hover'
            }`}
          >
            <input
              type="radio" name="profile-habit" value={text} data-testid={`profile-habit-${text || 'default'}`}
              checked={checked} onChange={() => onChange(text)} className="mt-0.5 row-span-2 accent-current"
            />
            <span className="min-w-0 text-ao-body text-ao-primary font-medium [overflow-wrap:anywhere]">{name}</span>
            <span className="min-w-0 col-start-2 text-ao-caption text-ao-secondary">{hint}</span>
          </label>
        );
      })}
    </div>
  </fieldset>
);
