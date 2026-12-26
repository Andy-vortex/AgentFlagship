// The fields of the member profile panel: a one-line text box with its live check and characters
// left, the tone picker (seven presets, each with its Chinese name and one line), sample lines in that tone,
// and what stands at the member's desk.
import React from 'react';
import type { TonePreset, WorldMemberProfile } from '@agent-office/shared';
import { PLACE_LABEL } from '../../office3d/logic/wardrobe.ts';
import { voiceLine, type VoiceFact } from '../../office3d/logic/voice.ts';
import { useWorldStore } from '../../world/store.ts';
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

/** Made-up facts: what a member says in the 3D office comes from the same templates, filled with real ones. */
const SAMPLES: readonly VoiceFact[] = [{ kind: 'start', title: '整理登录页' }, { kind: 'approval' }, { kind: 'salary' }];

/** How the tone and the catchphrase on the form would sound over the member's head. */
export const VoicePreview: React.FC<{ tone: TonePreset; catchphrase: string }> = ({ tone, catchphrase }) => (
  <section aria-label="在办公室里说话的样子（示例）" data-testid="profile-voice-preview" className="space-y-1.5">
    <p className="text-ao-body font-medium text-ao-primary">在办公室里会这样说 <span className="px-1.5 rounded border border-ao-hairline text-ao-caption text-ao-muted font-normal">示例</span></p>
    <ul className="flex flex-col items-start gap-1.5">
      {SAMPLES.map((fact) => (
        <li key={fact.kind} className="max-w-full px-2.5 py-1 rounded-xl rounded-bl-sm border border-ao-hairline bg-ao-canvas text-ao-body text-ao-primary [overflow-wrap:anywhere]">
          {voiceLine(fact, { tone, catchphrase })}
        </li>
      ))}
    </ul>
  </section>
);

const DESK_SLOTS = ['chair', 'monitor', 'deskset', 'desk'] as const;

/** What the member has at the desk; choosing something else happens in the shop, in the 3D office. */
export const DeskThings: React.FC<{ profile: Pick<WorldMemberProfile, 'equipment'>; onChange: () => void }> = ({ profile, onChange }) => {
  const items = useWorldStore((s) => s.catalog?.items);
  return (
    <section aria-label="工位" data-testid="profile-desk" className="space-y-1">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-ao-body font-medium text-ao-primary">工位</h3>
        <button type="button" data-testid="profile-desk-change" onClick={onChange} className="h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">去商店换</button>
      </div>
      <dl className="rounded-lg border border-ao-hairline divide-y divide-ao-hairline">
        {DESK_SLOTS.map((slot) => {
          const worn = profile.equipment[slot];
          return (
            <div key={slot} className="px-2 py-1 flex items-baseline justify-between gap-2 text-ao-body">
              <dt className="shrink-0 text-ao-secondary">{PLACE_LABEL[slot]}</dt>
              <dd className={`min-w-0 truncate ${worn ? 'text-ao-primary' : 'text-ao-muted'}`}>{worn ? items?.find((i) => i.id === worn.itemId)?.name ?? '已经换过' : '公司发的'}</dd>
            </div>
          );
        })}
      </dl>
    </section>
  );
};
