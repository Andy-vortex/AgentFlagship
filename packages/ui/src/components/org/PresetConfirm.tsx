import React, { useState } from 'react';
import type { OrgPreset } from '@agent-office/shared';
import { applyPreset, presetDrops, presetFits, presetLosses, presetPay, problemsOf, type OrgDraft } from './orgDraft.ts';
import { NOTHING_ACCEPTED, PAY_TEXT, PRESET_WORDS, payCount, payDropped, payKept, withPay } from './orgPay.ts';
import { presetWarning } from './orgText.ts';
import { PaySection } from './PaySection';

const button = 'h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

/** Always asked before a template is taken: who loses a position, which departments go, and row by row the salaries (orgPay.ts). */
export const PresetConfirm: React.FC<{
  draft: OrgDraft;
  /** What `draft` is of; a tick holds only as long as it is the same. */
  base: OrgDraft | number;
  preset: OrgPreset;
  enforced: boolean;
  nameOf: (agentId: string) => string;
  onTake: (next: OrgDraft) => void;
  onClose: () => void;
}> = ({ draft, base, preset, enforced, nameOf, onTake, onClose }) => {
  const [ticks, setTicks] = useState({ base, accepted: NOTHING_ACCEPTED });
  const accepted = ticks.base === base ? ticks.accepted : NOTHING_ACCEPTED;
  const invalid = problemsOf(draft).some((p) => p.field === 'payMultiplierPct');
  const pay = invalid ? [] : presetPay(draft, preset);
  const next = applyPreset(draft, preset, accepted);
  const drops = invalid ? [] : presetDrops(draft);
  const losses = presetLosses(draft, preset, accepted);
  const kept = next.positions.filter((p) => !preset.document.positions.some((x) => x.id === p.id));
  const problem = invalid ? PAY_TEXT.presetInvalid : presetFits(next) ? null : PAY_TEXT.presetBlocked;
  return (
    <div role="group" aria-label={`换成「${preset.name}」模板`} data-testid="org-preset-confirm" className="mt-2 p-3 rounded-lg border border-amber-500/60 bg-amber-500/10 space-y-2">
      <p role="alert" className="text-ao-body text-ao-primary">{presetWarning(preset.name, losses.members.map(nameOf), losses.departments, enforced)}</p>
      {drops.length > 0 && <p data-testid="org-preset-drops" className="text-ao-body text-ao-primary">{payDropped(drops)}</p>}
      {pay.length > 0 && (
        <>
          <PaySection
            pay={pay} changes={[]} accepted={accepted} busy={false} nameOf={nameOf} words={PRESET_WORDS} name="org-preset-pay"
            onTick={(row, on) => setTicks({ base, accepted: withPay(accepted, row, on) })}
          />
          {kept.length > 0 && <p data-testid="org-preset-kept" className="text-ao-body text-ao-primary">{payKept(kept.map((p) => p.name))}</p>}
          <p data-testid="org-preset-pay-count" className="text-ao-body text-ao-primary">{payCount(pay, accepted)}</p>
        </>
      )}
      {problem && <p role="alert" data-testid="org-preset-problem" className="text-ao-body text-red-600 dark:text-red-400">{problem}</p>}
      <div className="flex gap-2">
        <button type="button" data-testid="org-preset-yes" disabled={problem !== null} onClick={() => onTake(next)} className={button}>换成它</button>
        <button type="button" data-testid="org-preset-no" onClick={onClose} className={button}>先不换</button>
      </div>
    </div>
  );
};
