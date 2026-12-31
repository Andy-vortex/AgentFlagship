import React, { useCallback, useState } from 'react';
import type { OrgPreset } from '@agent-office/shared';
import { GUARD_COOLING_CLASS, GuardLabel } from '../GuardLabel';
import { oneClickPerBurst } from '../oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import { applyPreset, presetDrops, presetLosses, presetPay, problemsOf, type OrgDraft } from './orgDraft.ts';
import { plainRefusal } from './orgImport.ts';
import { NOTHING_ACCEPTED, PAY_TEXT, PRESET_WORDS, payCount, payDropped, payKept, presetClashes, withPay } from './orgPay.ts';
import { presetWarning } from './orgText.ts';
import { PaySection } from './PaySection';
import { Refused } from './Refused';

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
  const [notTaken, setNotTaken] = useState('');
  const accepted = ticks.base === base ? ticks.accepted : NOTHING_ACCEPTED;
  const invalid = problemsOf(draft).some((p) => p.field === 'payMultiplierPct');
  const pay = invalid ? [] : presetPay(draft, preset);
  const next = applyPreset(draft, preset, accepted);
  const drops = invalid ? [] : presetDrops(draft);
  const losses = presetLosses(draft, preset, accepted);
  const kept = next.positions.filter((p) => !preset.document.positions.some((x) => x.id === p.id));
  const problems = invalid ? [PAY_TEXT.presetInvalid] : presetClashes(next, preset.document.positions, nameOf);
  const guardName = problems.length === 0 ? `org-preset-yes ${preset.key}` : '';
  const cooling = useGuardCooling(guardName);
  const showing = JSON.stringify([preset.key, [...accepted].sort(), losses.members, losses.departments]);
  const onChanged = useCallback(() => setNotTaken(''), []);
  const second = useSecondPress<string>(guardName ? [showing] : [], onChanged);
  return (
    <div role="group" aria-label={`换成「${preset.name}」模板`} data-testid="org-preset-confirm" data-focus-place {...oneClickPerBurst} className="mt-2 p-3 rounded-lg border border-amber-500/60 bg-amber-500/10 space-y-2">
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
      {problems.length > 0 && (
        <Refused refusal={problems.length === 1 ? plainRefusal(problems[0]) : { text: '按现在的勾选不能换，原因都在下面：', items: problems }} testId="org-preset-problem" />
      )}
      <div className="flex gap-2">
        <button
          type="button"
          data-testid="org-preset-yes"
          disabled={problems.length > 0}
          aria-disabled={problems.length > 0 || cooling || undefined}
          {...agreesTo(
            guardName,
            (waited) => {
              if (problems.length > 0) return false;
              if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
                setNotTaken(whyNot('just-changed', '没有换模板', '模板变更说明', '换成它'));
                return false;
              }
              setNotTaken('');
              onTake(next);
              return true;
            },
            (why) => setNotTaken(whyNot(why, '没有换模板', '模板变更说明', '换成它')),
          )}
          className={`${button}${cooling && problems.length === 0 ? ` ${GUARD_COOLING_CLASS}` : ''}`}
        >
          <GuardLabel label="换成它" cooling={cooling && problems.length === 0} />
        </button>
        <button type="button" data-testid="org-preset-no" onClick={onClose} className={button}>先不换</button>
      </div>
      {notTaken && <p role="alert" data-testid="org-preset-not-meant" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
    </div>
  );
};
