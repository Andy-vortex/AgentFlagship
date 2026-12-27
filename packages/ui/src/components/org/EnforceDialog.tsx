import React, { useId, useState } from 'react';
import { AlertTriangle, CheckCircle2, Info } from 'lucide-react';
import type { OrgDiagnostic, OrgDiagnosticCode } from '@agent-office/shared';
import { Dialog } from '../Dialog';
import { canEnforce, findingsToAcknowledge } from './orgDraft.ts';
import { ORG_TEXT, findingText } from './orgText.ts';

interface EnforceDialogProps {
  open: boolean;
  /** true: turning the limits on; false: turning them off. */
  turnOn: boolean;
  diagnostics: readonly OrgDiagnostic[];
  nameOf: (agentId: string) => string;
  busy: boolean;
  /** Why the last try did not go through. */
  problem: string | null;
  onClose: () => void;
  onConfirm: (acknowledge: OrgDiagnosticCode[]) => void;
}

/** The confirmation before limits take effect: the findings, one tick per serious one, and what stays the user's. */
export const EnforceDialog: React.FC<EnforceDialogProps> = ({ open, turnOn, diagnostics, nameOf, busy, problem, onClose, onConfirm }) => {
  const titleId = useId();
  return (
    <Dialog
      open={open}
      onClose={onClose}
      labelledBy={titleId}
      portal
      layerClassName="z-[60]"
      testId="org-enforce-dialog"
      className="w-full max-w-[460px] max-h-[80vh] overflow-y-auto bg-ao-surface rounded-2xl shadow-ao-modal p-5"
    >
      <h2 id={titleId} className="text-ao-heading font-semibold text-ao-primary">{turnOn ? '让职位限制生效？' : '关掉职位限制？'}</h2>
      <EnforceBody turnOn={turnOn} diagnostics={diagnostics} nameOf={nameOf} busy={busy} problem={problem} onClose={onClose} onConfirm={onConfirm} />
    </Dialog>
  );
};

/** Mounted with the dialog, so every opening starts with nothing ticked. */
const EnforceBody: React.FC<Omit<EnforceDialogProps, 'open'>> = ({ turnOn, diagnostics, nameOf, busy, problem, onClose, onConfirm }) => {
  const [ticked, setTicked] = useState<ReadonlySet<OrgDiagnosticCode>>(new Set());
  const errors = findingsToAcknowledge(diagnostics);
  const warnings = diagnostics.filter((d) => d.severity === 'warn');
  const allowed = !turnOn || canEnforce(diagnostics, ticked);
  const toggle = (code: OrgDiagnosticCode) => setTicked((old) => {
    const next = new Set(old);
    if (!next.delete(code)) next.add(code);
    return next;
  });

  return (
    <>
      <p className="mt-1 text-ao-body text-ao-secondary">
        {turnOn
          ? '之后派工和复核会按职位权限执行，做不到就拒绝。正在跑的任务从这时起也按限制走。随时可以关掉。'
          : '派工和复核回到没有职位时的样子，小世界里的工资仍按职位的工资系数算。设好的权限会留着。'}
      </p>
      {turnOn && (
        <div className="mt-3 space-y-2">
          {errors.length === 0 && warnings.length === 0 && (
            <p className="flex items-center gap-1.5 text-ao-body text-ao-secondary">
              <CheckCircle2 className="w-3.5 h-3.5 text-emerald-600 dark:text-emerald-400 shrink-0" aria-hidden="true" />体检没有发现问题。
            </p>
          )}
          {errors.length > 0 && <p className="text-ao-body font-medium text-ao-primary">体检发现 {errors.length} 个会让活卡住的问题，确认知道了才能继续：</p>}
          {errors.map((d) => (
            <label key={d.code} className="flex items-start gap-2 p-2.5 rounded-lg border border-amber-500/60 bg-amber-500/10 text-ao-body text-ao-primary cursor-pointer">
              <input
                type="checkbox"
                data-testid={`org-ack-${d.code}`}
                checked={ticked.has(d.code)}
                onChange={() => toggle(d.code)}
                className="mt-0.5 w-3 h-3 accent-sky-500 cursor-pointer shrink-0"
              />
              <span>{findingText(d, nameOf)}<span className="block text-ao-caption text-ao-secondary">我知道，仍然要生效</span></span>
            </label>
          ))}
          {warnings.map((d, i) => (
            <p key={`${d.code}-${i}`} className="flex items-start gap-1.5 text-ao-body text-ao-secondary">
              <Info className="mt-0.5 w-3.5 h-3.5 text-ao-muted shrink-0" aria-hidden="true" />{findingText(d, nameOf)}
            </p>
          ))}
          <p className="text-ao-caption text-ao-muted">{ORG_TEXT.onlyYou}{ORG_TEXT.yourSwitches}</p>
        </div>
      )}
      {problem && (
        <p role="alert" className="mt-3 flex items-start gap-1.5 text-ao-body text-red-600 dark:text-red-400">
          <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />{problem}
        </p>
      )}
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" data-autofocus="" onClick={onClose} className="h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">先不改</button>
        <button
          type="button"
          data-testid="org-enforce-confirm"
          disabled={!allowed || busy}
          onClick={() => onConfirm(errors.map((d) => d.code))}
          className="h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:cursor-not-allowed"
        >
          {busy ? '正在保存…' : turnOn ? '让限制生效' : '关掉限制'}
        </button>
      </div>
    </>
  );
};
