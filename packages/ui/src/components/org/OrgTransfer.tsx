import React, { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { AlertTriangle, Download, Info, Lock, ShieldAlert, Upload } from 'lucide-react';
import type { OrgCheckResponse, OrgImportChange, OrgImportField, OrgPayRow } from '@agent-office/shared';
import { describeFailure } from '../../api/errors.ts';
import { getOrgAdapter, type OrgApiError } from '../../org/api.ts';
import { useOrgStore } from '../../org/store.ts';
import { Dialog } from '../Dialog';
import { GUARD_COOLING_CLASS, GuardLabel } from '../GuardLabel';
import { oneClickPerBurst } from '../oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import {
  CHANGE_TEXT, EXPORT_FILE_NAME, SECTIONS, enforcementText, exportText, fieldLabel, fitsImport, introOf, limitsLost, markText, markedOnly, mayImport, plainRefusal, readImportFile, refusalOf, toConfirm, valueLines,
  type Refusal,
} from './orgImport.ts';
import { NOTHING_ACCEPTED, PAY_TEXT, acceptedRows, heldText, payCount, withPay } from './orgPay.ts';
import { ORG_TEXT } from './orgText.ts';
import { doubtText } from './doubtText.ts';
import { PaySection, Warned } from './PaySection';
import { Refused } from './Refused';
import { ReadAgain } from './WriteDoubt';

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
interface Pending { preview: number; fileName: string; text: string; check: OrgCheckResponse; problem: Refusal | null }

function notImported(action: 'checkOrgFile' | 'importOrg', error: OrgApiError, nameOf: (agentId: string) => string): Refusal {
  const refusal = refusalOf(action, error, nameOf);
  return { ...refusal, text: `没有导入。${refusal.text}` };
}

/** 导出、导入组织架构：导入先列出每一处改动，用户确认后才保存。 */
export const OrgTransfer: React.FC<{
  enforced: boolean;
  /** Unsaved edits: they are neither exported nor compared with, so both wait. */
  dirty: boolean;
  nameOf: (agentId: string) => string;
  /** About to be sent; the page has no unsaved edits. */
  onImporting?: () => void;
  /** After a yes. `changed`: whether anything is stored now that was not before; `enforced`: whether the limits hold after it, as the answer says. */
  onImported: (changed: boolean, enforced: boolean) => void;
}> = ({ enforced, dirty, nameOf, onImporting, onImported }) => {
  const check = useOrgStore((s) => s.check);
  const importFile = useOrgStore((s) => s.importFile);
  const input = useRef<HTMLInputElement>(null);
  const importButton = useRef<HTMLButtonElement>(null);
  const previews = useRef(0);
  // As it is when an answer arrives, not when the question was asked.
  const dirtyNow = useRef(dirty);
  useLayoutEffect(() => { dirtyNow.current = dirty; });
  const [members, setMembers] = useState(true);
  const [working, setBusy] = useState(false);
  const writing = useOrgStore((s) => s.writing !== null);
  const busy = working || writing;
  const [refused, setRefused] = useState<Refusal | null>(null);
  const setProblem = (text: string | null) => setRefused(text === null ? null : plainRefusal(text));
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
    if (!result.ok) {
      const { text, items } = refusalOf('checkOrgFile', result.error, nameOf);
      return setRefused(items.length ? { text: `没有改动任何内容。${text}`, items } : plainRefusal(`${text}没有改动任何内容。`));
    }
    // The page stays editable during the check; an import would drop what was typed meanwhile.
    if (dirtyNow.current) return setProblem('没有导入：核对文件的时候，页面上又有了没保存的改动。先保存或放弃它，再选一次文件。');
    setPending({ preview: ++previews.current, fileName: file.name, text: read.text, check: result.value, problem: null });
  });
  const onConfirm = (held: Pending, acceptPay: OrgPayRow[]) => run(async () => {
    const outcome = dirtyNow.current ? null : await importFile(held.check.revision, held.text, acceptPay);
    if (!outcome) return setPending({ ...held, problem: plainRefusal('没有导入：页面上有没保存的改动。先关掉这个窗口，保存或放弃改动，再来导入。') });
    if (outcome.ok) {
      setPending(null);
      if (outcome.reread) return;
      // The kernel raises the revision with every change, and only then.
      return onImported(outcome.org.revision !== held.check.revision, outcome.org.enforced);
    }
    if (outcome.reason === 'conflict') {
      // What was read is no longer what would happen: compare again and ask again.
      const again = await check(held.text);
      if (again.ok) return setPending({ ...held, preview: ++previews.current, check: again.value, problem: plainRefusal('没有导入：组织架构刚在别处被改过。下面是重新核对的结果，请再看一遍。') });
      return setPending({ ...held, problem: notImported('checkOrgFile', again.error, nameOf) });
    }
    // What is known of it is told in the dialog, and on the page behind it.
    if (outcome.reason === 'failed' && outcome.unanswered) return setPending({ ...held, problem: null });
    const error: OrgApiError = outcome.reason === 'failed'
      ? { kind: 'failed', code: outcome.error.code ?? null, error: outcome.error, path: outcome.path, problems: outcome.problems }
      : { kind: 'unavailable' };
    setPending({ ...held, problem: notImported('importOrg', error, nameOf) });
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
          <input type="checkbox" data-testid="org-export-members" checked={members} onChange={(e) => setMembers(e.target.checked)} className="w-3 h-3 accent-[var(--ao-accent)] cursor-pointer" />
          导出时带上谁担任什么
        </label>
      </div>
      {dirty && <p className="mt-1 text-ao-caption text-ao-muted">先保存或放弃改动，再来导出或导入。</p>}
      {refused && <Refused refusal={refused} testId="org-transfer-problem" className="mt-2" />}
      <ImportDialog pending={pending} opener={importButton} enforced={enforced} busy={busy} nameOf={nameOf} onClose={() => { if (!busy) setPending(null); }} onStored={() => setPending(null)} onConfirm={(held, yes) => { if (!dirty) onImporting?.(); return onConfirm(held, yes); }} />
    </section>
  );
};

interface ImportDialogProps {
  pending: Pending | null;
  enforced: boolean;
  busy: boolean;
  nameOf: (agentId: string) => string;
  onClose: () => void;
  /** Reading it again showed that it is stored; the page says so. */
  onStored: () => void;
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

const ImportBody: React.FC<ImportDialogProps & { pending: Pending; titleId: string }> = ({ pending, titleId, enforced, busy, nameOf, onClose, onStored, onConfirm }) => {
  const [seen, setSeen] = useState({ duties: false, permissions: false });
  // Salary multipliers: row by row, and none is accepted for the user.
  const [accepted, setAccepted] = useState(NOTHING_ACCEPTED);
  const [short, setShort] = useState(false);
  const [notTaken, setNotTaken] = useState('');
  const list = useRef<HTMLDivElement>(null);
  // A comparison that takes the place of another took the focused control away: start at its text, never at a button.
  useEffect(() => { list.current?.focus({ preventScroll: true }); }, []);
  const { changes, pay, diagnostics, renamedMembers: renamed = [] } = pending.check;
  const ask = toConfirm(changes, pay);
  const listed = short ? markedOnly(changes) : changes;
  const doubt = useOrgStore((s) => (s.doubt?.kind === 'import' ? s.doubt : null));
  const writing = useOrgStore((s) => s.writing);
  const said = doubt && doubt.now !== 'stored' ? doubtText({ ...doubt, now: doubt.now }, false) : null;
  const problem = pending.problem ?? (said && plainRefusal(`${said.headline}${said.hint}`));
  const ready = mayImport(pending.check, seen, accepted, enforced);
  const guardName = ready && !busy && doubt?.now !== 'unknown' ? `org-import-confirm ${pending.preview} ${pending.check.revision}` : '';
  const cooling = useGuardCooling(guardName);
  const showing = JSON.stringify([pending.preview, pending.check.revision, seen, [...accepted].sort()]);
  const onChanged = useCallback(() => setNotTaken(''), []);
  const second = useSecondPress<string>(guardName ? [showing] : [], onChanged);
  const tick = (key: 'duties' | 'permissions', text: string) => (
    <label className="flex items-start gap-2 text-ao-body text-ao-primary cursor-pointer">
      <input
        type="checkbox" data-testid={`org-import-seen-${key}`} checked={seen[key]} onChange={(e) => setSeen({ ...seen, [key]: e.target.checked })}
        className="mt-0.5 w-3 h-3 accent-[var(--ao-accent)] cursor-pointer shrink-0"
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
        {renamed.length > 0 && (
          <p data-testid="org-import-renamed" className="flex items-start gap-1.5 text-ao-body text-ao-secondary">
            <Info className="mt-0.5 w-3.5 h-3.5 text-ao-muted shrink-0" aria-hidden="true" />
            <span className="min-w-0 break-words">{ORG_TEXT.importRenamed(renamed.map((r) => `「${r.from.trim()}」（${nameOf(r.to)}）`))}</span>
          </p>
        )}
        {ask.wider > 0 && (
          <label className="flex items-start gap-2 text-ao-body text-ao-secondary cursor-pointer">
            <input
              type="checkbox" data-testid="org-import-marked-only" checked={short} onChange={(e) => setShort(e.target.checked)}
              className="mt-0.5 w-3 h-3 accent-[var(--ao-accent)] cursor-pointer shrink-0"
            />
            {short ? `只看标出的 ${ask.wider} 处（其余改动没有显示，导入时一样会改）` : `只看标出的 ${ask.wider} 处`}
          </label>
        )}
        {problem && <Refused refusal={problem} testId="org-import-problem" bounded />}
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
      <div {...oneClickPerBurst} className="px-5 py-4 space-y-2">
        {ask.duties && tick('duties', ORG_TEXT.importDuties)}
        {ask.permissions && tick('permissions', `权限和人员安排我都看过了${ask.wider ? `，包括标出的 ${ask.wider} 处（放宽了或要留意的）` : ''}`)}
        {pay.length > 0 && <p data-testid="org-import-pay-count" className="text-ao-body text-ao-secondary">{payCount(pay, accepted)}</p>}
        <div className="flex justify-end gap-2">
          <button type="button" data-testid="org-import-cancel" disabled={busy} onClick={onClose} className={button}>不导入</button>
          {/* Not known to be imported or not: first it is read again. */}
          {doubt?.now === 'unknown' ? <ReadAgain testId="org-import-read" onStored={onStored} /> : (
            <button
              type="button"
              data-testid="org-import-confirm"
              disabled={!ready || busy}
              aria-disabled={!ready || busy || cooling || undefined}
              {...agreesTo(
                guardName,
                (waited) => {
                  if (!ready || busy) return false;
                  if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
                    setNotTaken(whyNot('just-changed', '没有导入', '导入内容', '确认导入', 'import'));
                    return false;
                  }
                  setNotTaken('');
                  void onConfirm(pending, acceptedRows(pay, accepted));
                  return true;
                },
                (why) => setNotTaken(whyNot(why, '没有导入', '导入内容', '确认导入', 'import')),
              )}
              className={`h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary border border-transparent cursor-pointer disabled:cursor-not-allowed${
                cooling && ready && !busy ? ` ${GUARD_COOLING_CLASS}` : ''
              }`}
            >
              {writing === 'reading' ? '正在重新读取…' : busy ? '正在导入…' : <GuardLabel label="确认导入" cooling={cooling && ready} />}
            </button>
          )}
        </div>
        {notTaken && <p role="alert" data-testid="org-import-not-meant" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
      </div>
    </>
  );
};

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
