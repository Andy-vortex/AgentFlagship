import React, { useState } from 'react';
import { AlertTriangle, Info } from 'lucide-react';
import { useOrgStore } from '../../org/store.ts';
import { switchText } from './enforceText.ts';

const button = 'h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

/** Above whatever the tab shows: the limits were to be switched, and it is not certain that this did it. Nothing is tried again by itself. */
export const SwitchProblem: React.FC = () => {
  const problem = useOrgStore((s) => s.switchProblem);
  const load = useOrgStore((s) => s.load);
  const dismiss = useOrgStore((s) => s.dismissSwitch);
  const [reading, setReading] = useState(false);
  /** Read again, and still nothing: for the problem it was read for. */
  const [again, setAgain] = useState<typeof problem>(null);
  if (!problem) return null;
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
      {problem.now === 'unknown'
        ? <button type="button" data-testid="org-switch-read" disabled={reading} onClick={() => void onRead()} className={button}>{reading ? '正在读…' : '重新读一次'}</button>
        : <button type="button" data-testid="org-switch-seen" onClick={dismiss} className={button}>知道了</button>}
    </div>
  );
};
