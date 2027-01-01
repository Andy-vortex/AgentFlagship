import React from 'react';
import { Check, Lock, ShieldAlert } from 'lucide-react';
import type { OrgImportChange, OrgPayChange } from '@agent-office/shared';
import { limitsLost } from './orgImport.ts';
import { IMPORT_WORDS, PAY_TEXT, payChangeText, payHolders, payKey, payMoveText, payStatusText, payWiderText, type PayWords } from './orgPay.ts';

interface PaySectionProps {
  pay: readonly OrgPayChange[];
  changes: readonly OrgImportChange[];
  accepted: ReadonlySet<string>;
  busy: boolean;
  nameOf: (agentId: string) => string;
  onTick: (row: OrgPayChange, on: boolean) => void;
  /** Of an import unless said otherwise; the test ids start with `name`. */
  words?: PayWords;
  name?: string;
}

export const Warned: React.FC<{ children: string }> = ({ children }) => (
  <span className="flex items-start gap-1.5 text-ao-body text-ao-primary">
    <ShieldAlert className="mt-0.5 w-3.5 h-3.5 text-amber-600 dark:text-amber-400 shrink-0" aria-hidden="true" />
    <span className="min-w-0 [overflow-wrap:anywhere]">{children}</span>
  </span>
);

/** The salary multipliers, apart from every other change. Keys held down tick nothing: ../heldKeys.ts, for the whole page. */
export const PaySection: React.FC<PaySectionProps> = ({ pay, changes, accepted, busy, nameOf, onTick, words = IMPORT_WORDS, name = 'org-import-pay' }) => (
  <section aria-label={PAY_TEXT.title} data-testid={name} className="space-y-2">
    <h3 className="text-ao-body font-medium text-ao-primary">{PAY_TEXT.title}（{pay.length} 处）</h3>
    <p className="text-ao-body text-ao-primary">{PAY_TEXT.note}</p>
    <p className="text-ao-body text-ao-secondary">{words.rules}</p>
    {pay.map((row) => {
      const yes = accepted.has(payKey(row));
      const move = payMoveText(row);
      const wider = payWiderText(row);
      const change = row.subject === 'member' && changes.find((c) => c.subject === 'member' && c.id === row.id);
      const lost = change ? limitsLost(change) : null;
      return (
        <label key={payKey(row)} data-testid={`${name}-${row.id}`} data-accepted={yes} className="flex items-start gap-2 rounded-lg border border-ao-hairline bg-ao-surface p-3 text-ao-body text-ao-primary cursor-pointer">
          <input type="checkbox" checked={yes} disabled={busy} onChange={(e) => onTick(row, e.target.checked)} className="mt-0.5 w-3 h-3 accent-[var(--ao-accent)] cursor-pointer shrink-0" />
          <span className="min-w-0 flex-1 space-y-0.5">
            <span className="block font-medium break-words">{row.subject === 'member' ? `成员 ${nameOf(row.id)}` : `职位「${row.name}」`}</span>
            <span className="block">{payChangeText(row, words)}</span>
            {move && <span className="block text-ao-secondary break-words">{move}</span>}
            {payHolders(row, pay, accepted, nameOf, words).map((line, i) => <span key={i} className="block [overflow-wrap:anywhere]">{line}</span>)}
            {wider && <Warned>{wider}</Warned>}
            {lost && <Warned>{lost}</Warned>}
            <span className="flex items-start gap-1.5 text-ao-secondary">
              {yes ? <Check className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" /> : <Lock className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />}
              <span className="min-w-0 break-words">{payStatusText(row, pay, accepted, words)}</span>
            </span>
          </span>
        </label>
      );
    })}
  </section>
);
