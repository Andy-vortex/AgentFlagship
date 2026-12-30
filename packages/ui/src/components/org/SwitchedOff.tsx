import React, { useEffect, useRef, useSyncExternalStore } from 'react';
import { AlertTriangle, ChevronDown, Info, LockOpen } from 'lucide-react';
import type { OrgRules } from '@agent-office/shared';
import { useOrgStore } from '../../org/store.ts';
import { storedJson } from '../../utils/storedJson.ts';
import { fullTime } from '../world/ledgerText.ts';
import { RULE_NAME } from './orgText.ts';

/** `at` of the one the user has seen: it is folded up, and another one is told in full. Of this browser only; the kernel keeps telling it. */
const seen = storedJson<number>('ao.org.switched-off-seen', (raw) => (typeof raw === 'number' ? raw : 0));

/** Above whatever the tab shows, after the limits went off in spite of damage: that they are off, how to get them back, and which rules were lost. A reload does not take it away. Seen, it is one line that opens it again: it never goes by itself while the limits are off. */
export const SwitchedOff: React.FC = () => {
  const told = useOrgStore((s) => s.switchedOff);
  const page = useOrgStore((s) => s.org !== null);
  const enforceable = useOrgStore((s) => s.enforceable);
  const unsure = useOrgStore((s) => s.switchProblem?.now === 'unknown');
  const last = useSyncExternalStore(seen.subscribe, seen.get, seen.get);
  const folded = told?.at === last;
  const button = useRef<HTMLButtonElement | null>(null);
  /** The button that was pressed is gone: the focus goes to the one in its place. */
  const pressed = useRef(false);
  useEffect(() => {
    if (pressed.current) button.current?.focus();
    pressed.current = false;
  }, [folded]);
  if (!told || unsure) return null;
  const fold = (at: number) => { pressed.current = true; seen.set(at); };
  if (folded) {
    const count = told.rulesLost.length;
    const Sign = count ? AlertTriangle : LockOpen;
    return (
      <button ref={button} type="button" data-testid="org-switched-off-again" aria-expanded="false" onClick={() => fold(0)} className="mb-5 max-w-full min-h-7 px-3 py-1 rounded-md flex items-start gap-1.5 text-left text-ao-body text-ao-primary ao-btn cursor-pointer">
        <Sign className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
        <span className="min-w-0 break-words">{count ? `职位限制关着，关掉时有 ${count} 条全公司规则没读出来，要重新核对：看是哪几条` : '职位限制关着：看是什么时候、怎么关掉的'}</span>
        <ChevronDown className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
      </button>
    );
  }
  const lost = told.rulesLost.map((rule: keyof OrgRules) => `“${RULE_NAME[rule]}”`).join('和');
  const back = !enforceable ? '这一版还不能再打开。' : page ? '要再打开，用这一页的“让限制生效…”。' : '要再打开，得先把坏掉的数据修好，再用这一页的“让限制生效…”。';
  const Rules = lost ? AlertTriangle : Info;
  return (
    <div role="status" data-testid="org-switched-off" className="mb-5 rounded-xl border border-ao-strong bg-ao-canvas p-3 space-y-2 text-ao-body text-ao-primary">
      <p className="flex items-start gap-1.5">
        <LockOpen className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
        <span className="min-w-0 break-words">职位限制现在是关着的：{fullTime(told.at)} {told.repaired ? '你确认修好（或单独去关）总开关时关掉的' : '你在数据读不出来时关掉的'}。{back}</span>
      </p>
      <p className="flex items-start gap-1.5">
        <Rules className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
        <span className="min-w-0 break-words">
          {lost ? `全公司规则${lost}当时读不出来，已经记成关着；原来是开是关，不知道。再打开限制以前，请到“全公司规则”里重新核对。` : '全公司的两条规则没有因此改变。'}
        </span>
      </p>
      <button ref={button} type="button" data-testid="org-switched-off-seen" onClick={() => fold(told.at)} className="h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">知道了</button>
    </div>
  );
};
