import React, { useState } from 'react';
import { AlertCircle, Lock, LockOpen } from 'lucide-react';
import { useOrgStore } from '../../org/store.ts';
import { EnforceDialog } from './EnforceDialog';
import { REPAIR_BUTTON, needsRepair, offUnreadBody, switchText } from './enforceText.ts';
import { ORG_TEXT } from './orgText.ts';

const button = 'h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

/**
 * In place of the page while the stored organization is damaged, or something else the page needs is: what is damaged,
 * whether the limits hold, and a way to turn them off. In the second case (`apart`) that is the switch alone. Nothing is turned off unless the user confirms it here.
 */
export const UnreadableOrg: React.FC<{ limits: 'on' | 'off'; what?: string }> = ({ limits, what }) => {
  const load = useOrgStore((s) => s.load);
  const readable = useOrgStore((s) => s.readable);
  const switchOff = useOrgStore((s) => s.switchOff);
  const unsure = useOrgStore((s) => s.switchProblem?.now === 'unknown');
  const apart = useOrgStore((s) => s.error?.code === 'ORG_NEEDS_UNREADABLE');
  /** SwitchProblem above offers the same already. */
  const offered = useOrgStore((s) => needsRepair(s.switchProblem) !== null);
  const [asking, setAsking] = useState(false);
  const [working, setBusy] = useState(false);
  const writing = useOrgStore((s) => s.writing !== null);
  const busy = working || writing;
  const [problem, setProblem] = useState<string | null>(null);
  const on = limits === 'on';
  const State = on ? Lock : LockOpen;

  const confirm = async () => {
    setBusy(true);
    const error = await switchOff(apart);
    setBusy(false);
    const open = useOrgStore.getState().switchProblem;
    setProblem(open && switchText(open));
    // Off, though not by a yes to this: there is nothing left to ask, and the tab says how it came.
    // And pressing again does not help a switch that takes no writing: the way out of that stands above (SwitchProblem).
    if (!error || open?.now === 'off' || needsRepair(open)) setAsking(false);
  };

  return (
    <div role="alert" data-testid="org-unreadable" className="rounded-lg border border-ao-hairline p-3 space-y-2">
      <p className="flex items-center gap-1.5 text-ao-body font-medium text-ao-primary">
        <AlertCircle className="w-3.5 h-3.5 text-red-600 dark:text-red-400 shrink-0" aria-hidden="true" />{apart ? ORG_TEXT.needsUnread : ORG_TEXT.unreadable}
      </p>
      {what && <p className="text-ao-body text-ao-secondary break-words">{what}</p>}
      <p data-testid="org-unreadable-limits" className="flex items-start gap-1.5 text-ao-body text-ao-primary">
        <State className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />{unsure ? `${ORG_TEXT.limitsUnknown}。${ORG_TEXT.limitsUnknownBody}` : apart ? (on ? ORG_TEXT.needsOn : ORG_TEXT.needsOff) : on && readable?.switch === false ? ORG_TEXT.unreadableUnsure : on ? ORG_TEXT.unreadableOn : ORG_TEXT.unreadableOff}
      </p>
      <p className="text-ao-body text-ao-secondary">{ORG_TEXT.unreadableKept}</p>
      <div className="flex flex-wrap gap-2">
        <button type="button" onClick={() => void load()} className={button}>重新加载</button>
        {on && !(apart && offered) && <button type="button" data-testid="org-unreadable-off" onClick={() => { setProblem(null); setAsking(true); }} className={button}>{apart ? REPAIR_BUTTON.apart : '关掉限制…'}</button>}
      </div>
      <EnforceDialog open={asking} mode={apart ? 'apart' : 'off'} told={apart ? undefined : offUnreadBody(readable)} diagnostics={[]} nameOf={(id) => id} busy={busy} problem={problem} onClose={() => setAsking(false)} onConfirm={() => void confirm()} />
    </div>
  );
};
