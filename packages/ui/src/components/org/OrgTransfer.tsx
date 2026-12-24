import React, { useEffect, useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { AlertTriangle, Check, Download, Info, Lock, ShieldAlert, Upload } from 'lucide-react';
import type { OrgCheckResponse, OrgImportChange, OrgImportField, OrgPayChange, OrgPayRow } from '@agent-office/shared';
import { describeFailure } from '../../api/errors.ts';
import { getOrgAdapter, type OrgApiError } from '../../org/api.ts';
import { useOrgStore } from '../../org/store.ts';
import { Dialog } from '../Dialog';
import {
  CHANGE_TEXT, EXPORT_FILE_NAME, SECTIONS, enforcementText, exportText, fieldLabel, fitsImport, introOf, limitsLost, markText, markedOnly, mayImport, placeText, readImportFile, toConfirm, valueLines,
} from './orgImport.ts';
import { NOTHING_ACCEPTED, PAY_TEXT, acceptedRows, heldText, payChangeText, payCount, payHolders, payKey, payMoveText, payStatusText, payWiderText, withPay } from './orgPay.ts';
import { ORG_TEXT } from './orgText.ts';

const button = 'h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

function download(text: string): void {
  const url = URL.createObjectURL(new Blob([text], { type: 'application/json' }));
  const a = document.createElement('a');
  a.download = EXPORT_FILE_NAME;
  a.href = url;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 2000);
}

/**
 * A checked file waiting for the user's yes. `text` is what was checked and what would be imported.
 * `preview` counts the comparisons shown: no two share a number, so no tick outlives the one it was made for.
 */
interface Pending { preview: number; fileName: string; text: string; check: OrgCheckResponse; problem: string | null }

/** Why a file cannot be imported: for a fault in it, the place and the kernel's words. */
function refusal(action: 'checkOrgFile' | 'importOrg', error: OrgApiError): string {
  if (error.kind === 'unavailable') return '本地服务现在没有组织架构功能。';
  // About the ticks, not about the file.
  if (error.code === 'INVALID_ORG' && error.path?.startsWith('acceptPay')) return `${error.error.serverMessage ?? PAY_TEXT.refused}。`;
  if (error.code === 'INVALID_ORG') return `这个文件不能导入。${placeText(error.path ?? '')}${error.error.serverMessage ?? '内容不符合要求'}。`;
  const copy = describeFailure(action, error.error);
  return `${copy.headline.replace(/。$/, '')}。${copy.hint}`;
}

/** 导出、导入组织架构：导入先列出每一处改动，用户确认后才保存。 */
export const OrgTransfer: React.FC<{
  enforced: boolean;
  /** Unsaved edits: they are neither exported nor compared with, so both wait. */
  dirty: boolean;
  nameOf: (agentId: string) => string;
  onImported: () => void;
}> = ({ enforced, dirty, nameOf, onImported }) => {
  const check = useOrgStore((s) => s.check);
  const importFile = useOrgStore((s) => s.importFile);
  const input = useRef<HTMLInputElement>(null);
  const importButton = useRef<HTMLButtonElement>(null);
  const previews = useRef(0);
  // As it is when an answer arrives, not when the question was asked.
  const dirtyNow = useRef(dirty);
  useLayoutEffect(() => { dirtyNow.current = dirty; });
  const [members, setMembers] = useState(true);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);

  const run = async (work: () => Promise<void>) => {
    if (busy) return;
    setBusy(true);
    setProblem(null);
    try { await work(); } finally { setBusy(false); }
  };
  const onExport = () => run(async () => {
    const result = await getOrgAdapter().exportOrg(members);
    if (result.ok) {
      const text = exportText(result.value);
      download(text);
      return fitsImport(text) ? undefined : setProblem(ORG_TEXT.exportTooLarge);
    }
    const copy = result.error.kind === 'failed' ? describeFailure('exportOrg', result.error.error) : null;
    setProblem(copy ? `${copy.headline.replace(/。$/, '')}。${copy.hint}` : '没有导出：本地服务现在没有组织架构功能。');
  });
  const onChoose = (file: File) => run(async () => {
    const read = await readImportFile(file);
    if ('problem' in read) return setProblem(`${read.problem}没有改动任何内容。`);
    const result = await check(read.text);
    if (!result.ok) return setProblem(`${refusal('checkOrgFile', result.error)}没有改动任何内容。`);
    // The page stays editable during the check; an import would drop what was typed meanwhile.
    if (dirtyNow.current) return setProblem('没有导入：核对文件的时候，页面上又有了没保存的改动。先保存或放弃它，再选一次文件。');
    setPending({ preview: ++previews.current, fileName: file.name, text: read.text, check: result.value, problem: null });
  });
  const onConfirm = (held: Pending, acceptPay: OrgPayRow[]) => run(async () => {
    const outcome = dirtyNow.current ? null : await importFile(held.check.revision, held.text, acceptPay);
    if (!outcome) return setPending({ ...held, problem: '没有导入：页面上有没保存的改动。先关掉这个窗口，保存或放弃改动，再来导入。' });
    if (outcome.ok) {
      setPending(null);
      return onImported();
    }
    if (outcome.reason === 'conflict') {
      // What was read is no longer what would happen: compare again and ask again.
      const again = await check(held.text);
      if (again.ok) return setPending({ ...held, preview: ++previews.current, check: again.value, problem: '没有导入：组织架构刚在别处被改过。下面是重新核对的结果，请再看一遍。' });
      return setPending({ ...held, problem: `没有导入。${refusal('checkOrgFile', again.error)}` });
    }
    const error: OrgApiError = outcome.reason === 'failed'
      ? { kind: 'failed', code: outcome.error.code ?? null, error: outcome.error, path: outcome.path }
      : { kind: 'unavailable' };
    setPending({ ...held, problem: `没有导入。${refusal('importOrg', error)}` });
  });

  return (
    <section aria-label="导出和导入组织架构" data-testid="org-transfer" className="pt-4 border-t border-ao-hairline">
      <h3 className="text-ao-body font-medium text-ao-primary">导出和导入</h3>
      <p className="text-ao-caption text-ao-muted">{ORG_TEXT.exportNote}</p>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <button type="button" data-testid="org-export" disabled={dirty || busy} onClick={() => void onExport()} className={`${button} inline-flex items-center gap-1.5`}>
          <Download className="w-3.5 h-3.5" aria-hidden="true" />导出到文件
        </button>
        <button ref={importButton} type="button" data-testid="org-import" disabled={dirty || busy} onClick={() => input.current?.click()} className={`${button} inline-flex items-center gap-1.5`}>
          <Upload className="w-3.5 h-3.5" aria-hidden="true" />从文件导入…
        </button>
        <input
          ref={input} type="file" accept="application/json,.json" className="hidden" tabIndex={-1} aria-label="选择组织架构文件" data-testid="org-import-file"
          onChange={(e) => { const file = e.target.files?.[0]; e.currentTarget.value = ''; if (file) void onChoose(file); }}
        />
        <label className="flex items-center gap-1.5 text-ao-body text-ao-secondary cursor-pointer">
          <input type="checkbox" data-testid="org-export-members" checked={members} onChange={(e) => setMembers(e.target.checked)} className="w-3 h-3 accent-sky-500 cursor-pointer" />
          导出时带上谁担任什么
        </label>
      </div>
      {dirty && <p className="mt-1 text-ao-caption text-ao-muted">先保存或放弃改动，再来导出或导入。</p>}
      {problem && (
        <p role="alert" data-testid="org-transfer-problem" className="mt-2 flex items-start gap-1.5 text-ao-body text-red-600 dark:text-red-400 break-words">
          <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />{problem}
        </p>
      )}
      <ImportDialog pending={pending} opener={importButton} enforced={enforced} busy={busy} nameOf={nameOf} onClose={() => { if (!busy) setPending(null); }} onConfirm={onConfirm} />
    </section>
  );
};

interface ImportDialogProps {
  pending: Pending | null;
  enforced: boolean;
  busy: boolean;
  nameOf: (agentId: string) => string;
  onClose: () => void;
  onConfirm: (held: Pending, acceptPay: OrgPayRow[]) => Promise<void>;
}

const ImportDialog: React.FC<ImportDialogProps & { opener: RefObject<HTMLElement | null> }> = ({ pending, opener, ...rest }) => {
  const titleId = useId();
  return (
    <Dialog
      open={pending !== null} onClose={rest.onClose} labelledBy={titleId} portal layerClassName="z-[60]" testId="org-import-dialog" closeOnBackdrop={false}
      // The button is disabled while the file is checked and loses focus: the dialog cannot find it by itself.
      returnFocus={() => opener.current} reclaimFocus
      className="w-full max-w-[640px] max-h-[85vh] flex flex-col bg-ao-surface rounded-2xl shadow-ao-modal"
    >
      {/* A new comparison starts with nothing ticked, also when it takes the place of one still fading out. */}
      {pending && <ImportBody key={pending.preview} titleId={titleId} pending={pending} {...rest} />}
    </Dialog>
  );
};

const ImportBody: React.FC<ImportDialogProps & { pending: Pending; titleId: string }> = ({ pending, titleId, enforced, busy, nameOf, onClose, onConfirm }) => {
  const [seen, setSeen] = useState({ duties: false, permissions: false });
  // Salary multipliers: row by row, and none is accepted for the user.
  const [accepted, setAccepted] = useState(NOTHING_ACCEPTED);
  const [short, setShort] = useState(false);
  const list = useRef<HTMLDivElement>(null);
  // A comparison that takes the place of another took the focused control away: start at its text, never at a button.
  useEffect(() => { list.current?.focus({ preventScroll: true }); }, []);
  const { changes, pay, diagnostics } = pending.check;
  const ask = toConfirm(changes, pay);
  const listed = short ? markedOnly(changes) : changes;
  const ready = mayImport(pending.check, seen, accepted, enforced);
  const tick = (key: 'duties' | 'permissions', text: string) => (
    <label className="flex items-start gap-2 text-ao-body text-ao-primary cursor-pointer">
      <input
        type="checkbox" data-testid={`org-import-seen-${key}`} checked={seen[key]} onChange={(e) => setSeen({ ...seen, [key]: e.target.checked })}
        className="mt-0.5 w-3 h-3 accent-sky-500 cursor-pointer shrink-0"
      />
      {text}
    </label>
  );
  return (
    <>
      <div className="px-5 pt-5 pb-3 space-y-2">
        <h2 id={titleId} className="text-ao-heading font-semibold text-ao-primary">核对要导入的组织架构</h2>
        <p className="text-ao-body text-ao-secondary break-words">{pending.fileName}：{introOf(changes, pay)}</p>
        <p data-testid="org-import-enforcement" className="flex items-start gap-1.5 text-ao-body text-ao-primary">
          <Info className="mt-0.5 w-3.5 h-3.5 text-ao-accent shrink-0" aria-hidden="true" />
          <span>{enforcementText(enforced)}</span>
        </p>
        {ask.wider > 0 && (
          <label className="flex items-start gap-2 text-ao-body text-ao-secondary cursor-pointer">
            <input
              type="checkbox" data-testid="org-import-marked-only" checked={short} onChange={(e) => setShort(e.target.checked)}
              className="mt-0.5 w-3 h-3 accent-sky-500 cursor-pointer shrink-0"
            />
            {short ? `只看标出的 ${ask.wider} 处（其余改动没有显示，导入时一样会改）` : `只看标出的 ${ask.wider} 处`}
          </label>
        )}
        {pending.problem && (
          <p role="alert" data-testid="org-import-problem" className="flex items-start gap-1.5 text-ao-body text-red-600 dark:text-red-400 break-words">
            <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />{pending.problem}
          </p>
        )}
      </div>
      <div
        ref={list} role="region" aria-label="将要改动的内容" data-autofocus="" data-testid="org-import-changes"
        // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex -- a scrolling text: the arrow keys need it focused
        tabIndex={0}
        className="min-h-0 flex-1 overflow-y-auto border-y border-ao-hairline bg-ao-canvas px-5 py-3 space-y-4"
      >
        {pay.length > 0 && (
          <PaySection pay={pay} changes={changes} accepted={accepted} busy={busy} nameOf={nameOf} onTick={(row, on) => setAccepted((now) => withPay(now, row, on))} />
        )}
        {SECTIONS.map(({ subject, title }) => {
          const rows = listed.filter((c) => c.subject === subject);
          return rows.length > 0 && (
            <section key={subject} aria-label={title} className="space-y-2">
              <h3 className="text-ao-body font-medium text-ao-primary">{title}</h3>
              {rows.map((row) => <ChangeCard key={row.id ?? subject} row={row} held={heldText(row, pay, accepted)} title={row.subject === 'member' ? nameOf(row.id ?? '') : row.name ?? title} nameOf={nameOf} />)}
            </section>
          );
        })}
        <section aria-label="导入后的体检" className="space-y-1.5">
          <h3 className="text-ao-body font-medium text-ao-primary">导入后的体检</h3>
          <p data-testid="org-import-findings-if" className="text-ao-body text-ao-secondary">{ORG_TEXT.importFindings}</p>
          {pay.some((row) => row.subject === 'member') && <p data-testid="org-import-findings-note" className="text-ao-body text-ao-secondary">{PAY_TEXT.findings}</p>}
          {diagnostics.length === 0 && <p className="text-ao-body text-ao-secondary">没有发现问题。</p>}
          {diagnostics.map((d, i) => (
            <p key={`${d.code}-${i}`} data-severity={d.severity} className="flex items-start gap-1.5 text-ao-body text-ao-secondary">
              {d.severity === 'error'
                ? <AlertTriangle className="mt-0.5 w-3.5 h-3.5 text-red-600 dark:text-red-400 shrink-0" aria-label="严重" />
                : <Info className="mt-0.5 w-3.5 h-3.5 text-ao-muted shrink-0" aria-label="提醒" />}
              <span className="min-w-0 break-words">{d.message}</span>
            </p>
          ))}
        </section>
      </div>
      <div className="px-5 py-4 space-y-2">
        {ask.duties && tick('duties', ORG_TEXT.importDuties)}
        {ask.permissions && tick('permissions', `权限和人员安排我都看过了${ask.wider ? `，包括标出的 ${ask.wider} 处（放宽了或要留意的）` : ''}`)}
        {pay.length > 0 && <p data-testid="org-import-pay-count" className="text-ao-body text-ao-secondary">{payCount(pay, accepted)}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" data-testid="org-import-cancel" disabled={busy} onClick={onClose} className={button}>不导入</button>
          <button
            type="button" data-testid="org-import-confirm" disabled={!ready || busy} onClick={() => void onConfirm(pending, acceptedRows(pay, accepted))}
            className="h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:cursor-not-allowed"
          >
            {busy ? '正在导入…' : '确认导入'}
          </button>
        </div>
      </div>
    </>
  );
};

interface PaySectionProps {
  pay: readonly OrgPayChange[];
  changes: readonly OrgImportChange[];
  accepted: ReadonlySet<string>;
  busy: boolean;
  nameOf: (agentId: string) => string;
  onTick: (row: OrgPayChange, on: boolean) => void;
}

const Warned: React.FC<{ children: string }> = ({ children }) => (
  <span className="flex items-start gap-1.5 text-ao-body text-ao-primary">
    <ShieldAlert className="mt-0.5 w-3.5 h-3.5 text-amber-600 dark:text-amber-400 shrink-0" aria-hidden="true" />
    <span className="min-w-0 [overflow-wrap:anywhere]">{children}</span>
  </span>
);

/** The salary multipliers, apart from every other change. Keys held down tick nothing: ../heldKeys.ts, for the whole page. */
const PaySection: React.FC<PaySectionProps> = ({ pay, changes, accepted, busy, nameOf, onTick }) => (
  <section aria-label={PAY_TEXT.title} data-testid="org-import-pay" className="space-y-2">
    <h3 className="text-ao-body font-medium text-ao-primary">{PAY_TEXT.title}（{pay.length} 处）</h3>
    <p className="text-ao-body text-ao-primary">{PAY_TEXT.note}</p>
    <p className="text-ao-body text-ao-secondary">{PAY_TEXT.rules}</p>
    {pay.map((row) => {
      const yes = accepted.has(payKey(row));
      const move = payMoveText(row);
      const wider = payWiderText(row);
      const change = row.subject === 'member' && changes.find((c) => c.subject === 'member' && c.id === row.id);
      const lost = change ? limitsLost(change) : null;
      return (
        <label key={payKey(row)} data-testid={`org-import-pay-${row.id}`} data-accepted={yes} className="flex items-start gap-2 rounded-lg border border-ao-hairline bg-ao-surface p-3 text-ao-body text-ao-primary cursor-pointer">
          <input type="checkbox" checked={yes} disabled={busy} onChange={(e) => onTick(row, e.target.checked)} className="mt-0.5 w-3 h-3 accent-sky-500 cursor-pointer shrink-0" />
          <span className="min-w-0 flex-1 space-y-0.5">
            <span className="block font-medium break-words">{row.subject === 'member' ? `成员 ${nameOf(row.id)}` : `职位「${row.name}」`}</span>
            <span className="block">{payChangeText(row)}</span>
            {move && <span className="block text-ao-secondary break-words">{move}</span>}
            {payHolders(row, pay, accepted, nameOf).map((line, i) => <span key={i} className="block [overflow-wrap:anywhere]">{line}</span>)}
            {wider && <Warned>{wider}</Warned>}
            {lost && <Warned>{lost}</Warned>}
            <span className="flex items-start gap-1.5 text-ao-secondary">
              {yes ? <Check className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" /> : <Lock className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />}
              <span className="min-w-0 break-words">{payStatusText(row, pay, accepted)}</span>
            </span>
          </span>
        </label>
      );
    })}
  </section>
);

const ChangeCard: React.FC<{ row: OrgImportChange; held: string | null; title: string; nameOf: (agentId: string) => string }> = ({ row, held, title, nameOf }) => {
  const lost = limitsLost(row);
  return (
    <article aria-label={`${CHANGE_TEXT[row.change]}：${title}`} data-testid={`org-import-change-${row.id ?? row.subject}`} data-change={row.change} className="rounded-lg border border-ao-hairline bg-ao-surface p-3">
      <h4 className="flex items-center gap-2 text-ao-body font-medium text-ao-primary">
        <span className="shrink-0 px-1.5 rounded border border-ao-hairline text-ao-caption text-ao-secondary">{CHANGE_TEXT[row.change]}</span>
        <span className="min-w-0 break-words">{title}</span>
      </h4>
      {held && <p data-testid="org-import-held" className="mt-1 flex items-start gap-1.5 text-ao-body text-ao-primary"><Lock className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />{held}</p>}
      {lost && <div data-testid="org-import-limits-lost" className="mt-1"><Warned>{lost}</Warned></div>}
      <dl className="mt-1.5 space-y-1.5">
        {row.fields.map((f) => <FieldRow key={f.field} row={row} field={f} nameOf={nameOf} />)}
      </dl>
    </article>
  );
};

const FieldRow: React.FC<{ row: OrgImportChange; field: OrgImportField; nameOf: (agentId: string) => string }> = ({ row, field, nameOf }) => {
  const side = (label: string, value: OrgImportField['before'], muted: boolean) => (
    <div className="flex items-start gap-1.5">
      <span className="shrink-0 text-ao-muted">{label}</span>
      <div className={`min-w-0 flex-1 ${muted ? 'text-ao-secondary' : 'text-ao-primary'}`}>
        {valueLines(field.field, value, nameOf).map((line, i) => <p key={i} className="break-words">{line}</p>)}
      </div>
    </div>
  );
  return (
    <div data-testid={`org-import-field-${field.field}`} data-wider={field.wider} className={`text-ao-body ${field.wider ? 'rounded-md border border-amber-500/60 bg-amber-500/10 px-2 py-1' : ''}`}>
      <dt className="flex items-center gap-1.5 text-ao-secondary">
        <span className="min-w-0">{fieldLabel(field.field)}</span>
        {field.wider && (
          <span className="shrink-0 inline-flex items-center gap-1 text-ao-caption text-ao-primary">
            <ShieldAlert className="w-3 h-3 text-amber-600 dark:text-amber-400" aria-hidden="true" />{markText(row, field)}
          </span>
        )}
      </dt>
      <dd className="mt-0.5 pl-2 space-y-0.5">
        {row.change === 'added' ? side('是', field.after, false) : side('现在', field.before, true)}
        {row.change === 'changed' && side('改成', field.after, false)}
      </dd>
    </div>
  );
};
