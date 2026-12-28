import React, { useState } from 'react';
import { AlertTriangle, Info } from 'lucide-react';
import { useOrgStore } from '../../org/store.ts';
import { EnforceDialog } from './EnforceDialog';
import { REPAIR_BUTTON, needsRepair, switchText } from './enforceText.ts';

const button = 'h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

/** Above whatever the tab shows: the limits were to be switched, and it is not certain that this did it. Nothing is tried again by itself. `onOff`: the user had the switch mended, and the limits are off. */
export const SwitchProblem: React.FC<{ onOff?: () => void }> = ({ onOff }) => {
  const problem = useOrgStore((s) => s.switchProblem);
  const load = useOrgStore((s) => s.load);
  const dismiss = useOrgStore((s) => s.dismissSwitch);
  const [reading, setReading] = useState(false);
  /** Read again, and still nothing: for the problem it was read for. */
  const [again, setAgain] = useState<typeof problem>(null);
  const switchOff = useOrgStore((s) => s.switchOff);
  const writing = useOrgStore((s) => s.writing !== null);
  const [asking, setAsking] = useState(false);
  const way = needsRepair(problem);
  if (!problem) return null;
  const onRepair = async () => {
    const error = await switchOff(true);
    setAsking(false);
    if (!error) onOff?.();
  };
  const Mark = problem.now === problem.wanted ? Info : AlertTriangle;
  const onRead = async () => {
    setReading(true);
    setAgain(null);
    await load();
    setReading(false);
    setAgain(useOrgStore.getState().switchProblem);
  };
  return (
    <div role="alert" data-testid="org-switch-problem" data-now={problem.now} className="mb-5 rounded-xl border border-ao-strong bg-ao-canvas p-3 space-y-2">
      <p className="flex items-start gap-1.5 text-ao-body text-ao-primary">
        <Mark className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" /><span className="min-w-0 break-words">{switchText(problem)}</span>
      </p>
      {problem.now === 'unknown' && again === problem && <p className="text-ao-body text-ao-secondary">又读了一次，还是没有读到。</p>}
      <div className="flex flex-wrap gap-2">
        {way && <button type="button" data-testid="org-switch-repair" disabled={writing} onClick={() => setAsking(true)} className={button}>{REPAIR_BUTTON[way]}</button>}
        {problem.now === 'unknown'
          ? <button type="button" data-testid="org-switch-read" disabled={reading} onClick={() => void onRead()} className={button}>{reading ? '正在读…' : '重新读一次'}</button>
          : <button type="button" data-testid="org-switch-seen" onClick={dismiss} className={button}>知道了</button>}
      </div>
      <EnforceDialog open={asking} mode={way ?? 'repair'} diagnostics={[]} nameOf={(id) => id} busy={writing} problem={null} onClose={() => setAsking(false)} onConfirm={() => void onRepair()} />
    </div>
  );
};
