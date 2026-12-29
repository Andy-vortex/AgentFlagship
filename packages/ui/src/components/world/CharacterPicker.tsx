// The 「人物」 field of the member profile panel: which character the member is in the 3D office. Choices come
// from the catalog's character items plus 「默认」 (memberProfileForm.ts characterChoices); each one shows a
// small portrait (CharacterFace.tsx) and the model it draws, from the 3D look registry (a pure module, no three.js). Native radio buttons: arrow keys
// move inside the group, Tab moves past it.
import React from 'react';
import { lookupAsset } from '../../office3d/logic/appearance.ts';
import { CharacterFace } from './CharacterFace';
import type { CharacterChoice } from './memberProfileForm.ts';

interface CharacterPickerProps {
  choices: readonly CharacterChoice[];
  value: string | null;
  onChange: (key: string | null) => void;
}

/** The line under a choice's name: what the 3D office will draw for it. */
function previewOf(choice: CharacterChoice): string {
  if (choice.key === null) return '办公室按成员自动挑一个';
  const entry = choice.assetKey ? lookupAsset(choice.assetKey, 'character') : null;
  return entry ? `3D 里是「${entry.label}」` : '这一版画不出来，会先显示默认人物';
}

export const CharacterPicker: React.FC<CharacterPickerProps> = ({ choices, value, onChange }) => (
  <fieldset className="space-y-1" data-testid="profile-character">
    <legend className="text-ao-body font-medium text-ao-primary mb-1">人物</legend>
    <p className="text-ao-caption text-ao-muted">在 3D 办公室里是哪个人。只改样子，不影响分工。</p>
    <div className="grid grid-cols-2 gap-1">
      {choices.map((choice) => {
        const checked = choice.key === value;
        const id = choice.key ?? 'default';
        return (
          <label
            key={id}
            className={`grid grid-cols-[auto_auto_1fr] items-center gap-x-2 px-2 py-1.5 rounded-md border cursor-pointer transition-colors duration-ao-fast ${
              checked ? 'border-ao-strong bg-ao-active' : 'border-ao-hairline hover:bg-ao-hover'
            }`}
          >
            <input
              type="radio"
              name="profile-character"
              value={id}
              data-testid={`profile-character-${id}`}
              checked={checked}
              onChange={() => onChange(choice.key)}
              className="row-span-2 accent-current"
            />
            <span className="row-span-2 text-ao-muted"><CharacterFace assetKey={choice.key === null ? null : choice.assetKey} size={34} /></span>
            <span className="min-w-0 text-ao-body text-ao-primary font-medium truncate">{choice.name}</span>
            <span className="min-w-0 col-start-3 text-ao-caption text-ao-muted">{previewOf(choice)}</span>
          </label>
        );
      })}
    </div>
  </fieldset>
);
