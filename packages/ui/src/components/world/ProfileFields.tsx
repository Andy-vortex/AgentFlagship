// The fields of the member profile panel: a one-line text box with its live check and characters
// left, and the tone picker (seven presets, each with its Chinese name and one line).
import React from 'react';
import type { TonePreset } from '@agent-office/shared';
import { fieldLimit, fieldProblem, remainingChars, TONE_COPY, TONE_PRESETS, type DraftTextKey } from './memberProfileForm.ts';

const INPUT =
  'w-full h-8 px-2 rounded-md bg-ao-canvas border outline-none text-ao-body text-ao-primary placeholder:text-ao-muted transition-colors duration-ao-fast';

interface TextFieldProps {
  id: string;
  field: DraftTextKey;
  label: string;
  value: string;
  placeholder?: string;
  /** A line under the box while the text is fine (what an empty box means, for example). */
  hint?: string;
  onChange: (value: string) => void;
  inputRef?: React.Ref<HTMLInputElement>;
}

export const ProfileTextField: React.FC<TextFieldProps> = ({ id, field, label, value, placeholder, hint, onChange, inputRef }) => {
  const problem = fieldProblem(field, value);
  const left = remainingChars(field, value);
  const noteId = `${id}-note`;
  const countId = `${id}-count`;
  return (
    <div className="space-y-1">
      <div className="flex items-baseline justify-between gap-2">
        <label htmlFor={id} className="text-ao-body font-medium text-ao-primary">{label}</label>
        <span
          id={countId}
          data-testid={`${id}-count`}
          className={`text-ao-caption font-mono-tabular ${left < 0 ? 'text-red-600 dark:text-red-400' : 'text-ao-muted'}`}
        >
          {left >= 0 ? `还能写 ${left} 字` : `超出 ${-left} 字`}
          <span className="sr-only">，最多 {fieldLimit(field)} 字</span>
        </span>
      </div>
      <input
        ref={inputRef}
        id={id}
        data-testid={id}
        type="text"
        value={value}
        placeholder={placeholder}
        autoComplete="off"
        spellCheck={false}
        aria-invalid={problem ? 'true' : undefined}
        aria-describedby={`${noteId} ${countId}`}
        onChange={(e) => onChange(e.target.value)}
        className={`${INPUT} ${problem ? 'border-red-500 focus:border-red-500' : 'border-ao-hairline focus:border-ao-strong'}`}
      />
      <p
        id={noteId}
        data-testid={`${id}-note`}
        className={`text-ao-caption ${problem ? 'text-red-600 dark:text-red-400' : 'text-ao-muted'}`}
      >
        {problem ? `${problem}。` : hint ?? ''}
      </p>
    </div>
  );
};

interface TonePickerProps {
  value: TonePreset;
  onChange: (value: TonePreset) => void;
  describedBy?: string;
}

/** Native radio buttons: arrow keys move inside the group, Tab moves past it. */
export const TonePicker: React.FC<TonePickerProps> = ({ value, onChange, describedBy }) => (
  <fieldset className="space-y-1" aria-describedby={describedBy}>
    <legend className="text-ao-body font-medium text-ao-primary mb-1">说话语气</legend>
    <div className="grid grid-cols-1 gap-1" data-testid="profile-tone">
      {TONE_PRESETS.map((preset) => {
        const checked = preset === value;
        const copy = TONE_COPY[preset];
        return (
          <label
            key={preset}
            className={`grid grid-cols-[auto_1fr] items-start gap-x-2 px-2 py-1.5 rounded-md border cursor-pointer transition-colors duration-ao-fast ${
              checked ? 'border-ao-strong bg-ao-active' : 'border-ao-hairline hover:bg-ao-hover'
            }`}
          >
            <input
              type="radio"
              name="profile-tone"
              value={preset}
              data-testid={`profile-tone-${preset}`}
              checked={checked}
              onChange={() => onChange(preset)}
              className="mt-0.5 row-span-2 accent-current"
            />
            <span className="min-w-0 text-ao-body text-ao-primary font-medium">{copy.name}</span>
            <span className="min-w-0 col-start-2 text-ao-caption text-ao-muted">{copy.hint}</span>
          </label>
        );
      })}
    </div>
  </fieldset>
);
