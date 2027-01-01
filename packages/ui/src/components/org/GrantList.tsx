import React, { useId } from 'react';
import { Ban, Infinity as NoLimit, ListChecks } from 'lucide-react';
import { ALLOW_TEXT } from './orgText.ts';
import { allowState, allowWords, choices, toggled, type SkillOption } from './allowList.ts';

const ICON = { any: NoLimit, some: ListChecks, none: Ban } as const;

/** A list that narrows: no limit, or only what is ticked, which may be nothing. `undefined` is no limit. */
export const GrantList: React.FC<{
  name: string; label: string; noteId?: string; list: string[] | null | undefined; options: readonly SkillOption[]; nameOf: (key: string) => string;
  onChange: (list: string[] | undefined) => void;
}> = ({ name, label, noteId, list, options, nameOf, onChange }) => {
  const uid = useId();
  const state = allowState(list);
  const Icon = ICON[state];
  return (
    <div role="group" aria-label={label} aria-describedby={noteId} data-testid={`org-grant-${name}`} className="mt-1.5 space-y-1.5">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-ao-body text-ao-primary">
        {([[false, ALLOW_TEXT.any], [true, ALLOW_TEXT.listed]] as const).map(([limited, text]) => (
          <label key={text} className="flex items-center gap-1.5 cursor-pointer">
            <input
              type="radio" name={`${uid}-limited`} checked={(state !== 'any') === limited} data-testid={`org-grant-${name}-${limited ? 'listed' : 'any'}`}
              onChange={() => onChange(limited ? [] : undefined)} className="w-3 h-3 accent-[var(--ao-accent)] cursor-pointer"
            />
            {text}
          </label>
        ))}
        <span role="status" data-testid={`org-grant-${name}-state`} data-state={state} className="flex items-center gap-1 text-ao-caption text-ao-secondary">
          <Icon className="w-3 h-3 shrink-0" aria-hidden="true" />现在：{allowWords(list)}
        </span>
      </div>
      {list && (
        <ul className="max-h-48 overflow-y-auto rounded-md border border-ao-hairline px-2 py-1">
          {choices(options, list, nameOf).map((o) => (
            <li key={o.key}>
              <label className="flex items-start gap-2 py-0.5 cursor-pointer text-ao-body text-ao-primary">
                <input
                  type="checkbox" checked={list.includes(o.key)} data-testid={`org-allow-${o.key}`} onChange={() => onChange(toggled(list, o.key))}
                  className="mt-0.5 w-3 h-3 accent-[var(--ao-accent)] cursor-pointer shrink-0"
                />
                <span className="min-w-0 [overflow-wrap:anywhere]">{o.name}</span>
              </label>
            </li>
          ))}
          {!options.length && !list.length && <li className="py-0.5 text-ao-caption text-ao-muted">这里还没有可以勾选的。</li>}
        </ul>
      )}
    </div>
  );
};
