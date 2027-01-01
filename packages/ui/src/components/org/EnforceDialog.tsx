import React, { useCallback, useId, useState } from 'react';
import { AlertTriangle, CheckCircle2, Info } from 'lucide-react';
import type { OrgAcknowledge, OrgDiagnostic } from '@agent-office/shared';
import { Dialog } from '../Dialog';
import { agreesTo, longestWhyNot, whyNot, type NotMeant } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import { canEnforce, findingsToAcknowledge, hasFindingDigest } from './orgDraft.ts';
import { ENFORCE_WORDS, withoutPosition, type EnforceMode } from './enforceText.ts';
import { ORG_TEXT, findingText } from './orgText.ts';

const NO_DIGEST_NOTE = '这条问题本地服务没给出核对用的编号，现在没法确认；请更新本软件后再试。';

interface EnforceDialogProps {
  open: boolean;
  /** Turning the limits on or off, or saving a change that brings new serious findings while they are on. */
  mode: EnforceMode;
  /** In place of the mode's own words, where they would not be true. */
  told?: string;
  diagnostics: readonly OrgDiagnostic[];
  busy: boolean;
  /** Why the last try did not go through. */
  problem: string | null;
  /** Turning on: the names of the members without a position. */
  unplaced?: readonly string[];
  nameOf: (agentId: string) => string;
  onClose: () => void;
  /** With the code + digest of each finding that was ticked, and no others. */
  onConfirm: (acknowledge: OrgAcknowledge[]) => void;
}

/** The confirmation before limits take effect, or a change to them does: the findings, one tick per serious one, and what stays the user's. */
export const EnforceDialog: React.FC<EnforceDialogProps> = ({ open, ...body }) => {
  const titleId = useId();
  // Every opening starts with nothing ticked, also one while the last is still fading out.
  const [opening, setOpening] = useState({ open, count: 0 });
  if (opening.open !== open) setOpening({ open, count: opening.count + (open ? 1 : 0) });
  return (
    <Dialog
      open={open}
      onClose={body.onClose}
      labelledBy={titleId}
      portal
      layerClassName="z-[60]"
      testId="org-enforce-dialog"
      className="w-full max-w-[460px] max-h-[80vh] overflow-y-auto bg-ao-surface rounded-2xl shadow-ao-modal p-5"
    >
      <h2 id={titleId} className="text-ao-heading font-semibold text-ao-primary">{ENFORCE_WORDS[body.mode].title}</h2>
      <EnforceBody key={opening.count} {...body} />
    </Dialog>
  );
};

/** A tick is for the finding as it was read: the same code with another digest, other members/sessions, or other words has none. */
const asRead = (d: OrgDiagnostic) => JSON.stringify([d.code, d.digest ?? '', d.message, d.agentIds ?? [], d.sessionIds ?? []]);

const EnforceBody: React.FC<Omit<EnforceDialogProps, 'open'>> = ({ mode, told, diagnostics, busy, problem, unplaced = [], nameOf, onClose, onConfirm }) => {
  const [ticked, setTicked] = useState<ReadonlySet<string>>(new Set());
  const [notTaken, setNotTaken] = useState<NotMeant | null>(null);
  const words = ENFORCE_WORDS[mode];
  const errors = findingsToAcknowledge(diagnostics);
  const warnings = diagnostics.filter((d) => d.severity === 'warn');
  const accepted: OrgAcknowledge[] = errors.filter((d) => hasFindingDigest(d) && ticked.has(asRead(d))).map((d) => ({ code: d.code, digest: d.digest! }));
  /** Nothing to acknowledge: the limits go off. */
  const isOff = mode === 'off' || mode === 'repair' || mode === 'apart';
  const allowed = isOff || canEnforce(diagnostics, accepted);
  const ready = allowed && !busy;
  const errorsKey = errors.map(asRead).join('\n');
  const shows = JSON.stringify([mode, told ?? words.body, errorsKey]);
  const onChanged = useCallback(() => setNotTaken('changed'), []);
  const second = useSecondPress([shows], onChanged);
  const confirm = (waited: boolean) => {
    if (!ready) return false;
    const pressed = second.press(shows, shows, false, waited);
    if (!waited || pressed !== 'agree') {
      setNotTaken(pressed === 'asked' ? 'not-all-seen' : 'just-changed');
      return false;
    }
    setNotTaken(null);
    onConfirm(accepted);
    return true;
  };
  const toggle = (finding: string) => setTicked((old) => {
    const next = new Set(old);
    if (!next.delete(finding)) next.add(finding);
    return next;
  });
  // Not where the sentence names them already.
  const about = (d: OrgDiagnostic) => (d.agentIds?.length && findingText(d, nameOf) === d.message ? `涉及：${d.agentIds.map(nameOf).join('、')}` : null);
  const notDone = mode === 'save' ? '没有保存' : isOff ? '没有关掉' : '没有生效';
  const aboutWhat = isOff ? '说明' : '体检结果';

  return (
    <div data-focus-place>
      <p className="mt-1 text-ao-body text-ao-secondary">{told ?? words.body}</p>
      {!isOff && (
        <div className="mt-3 space-y-2">
          {mode === 'on' && <p data-testid="org-enforce-unplaced" className="text-ao-body text-ao-secondary break-words">{withoutPosition(unplaced)}</p>}
          {errors.length === 0 && warnings.length === 0 && (
            <p className="flex items-center gap-1.5 text-ao-body text-ao-secondary">
              <CheckCircle2 className="w-3.5 h-3.5 text-emerald-600 dark:text-emerald-400 shrink-0" aria-hidden="true" />体检没有发现问题。
            </p>
          )}
          {errors.length > 0 && <p className="text-ao-body font-medium text-ao-primary">{words.findings(errors.length)}</p>}
          {errors.map((d) => {
            const confirmable = hasFindingDigest(d);
            return (
              <label key={d.code} className={`flex items-start gap-2 p-2.5 rounded-lg border border-amber-500/60 bg-amber-500/10 text-ao-body text-ao-primary ${confirmable ? 'cursor-pointer' : 'cursor-not-allowed'}`}>
                <input
                  type="checkbox"
                  data-testid={`org-ack-${d.code}`}
                  disabled={!confirmable}
                  checked={confirmable && ticked.has(asRead(d))}
                  onChange={() => { if (confirmable) toggle(asRead(d)); }}
                  className="mt-0.5 w-3 h-3 accent-[var(--ao-accent)] cursor-pointer disabled:cursor-not-allowed shrink-0"
                />
                <span className="min-w-0 break-words">
                  {findingText(d, nameOf)}
                  {about(d) && <span className="block">{about(d)}</span>}
                  {confirmable ? (
                    <span className="block text-ao-caption text-ao-secondary">{words.yes}</span>
                  ) : (
                    <span data-testid="org-enforce-no-digest" className="mt-1 flex items-start gap-1 text-ao-caption text-red-600 dark:text-red-400">
                      <AlertTriangle className="mt-0.5 w-3 h-3 shrink-0" aria-hidden="true" />{NO_DIGEST_NOTE}
                    </span>
                  )}
                </span>
              </label>
            );
          })}
          {warnings.map((d, i) => (
            <p key={`${d.code}-${i}`} className="flex items-start gap-1.5 text-ao-body text-ao-secondary">
              <Info className="mt-0.5 w-3.5 h-3.5 text-ao-muted shrink-0" aria-hidden="true" /><span className="min-w-0 break-words">{findingText(d, nameOf)}{about(d) && <span className="block">{about(d)}</span>}</span>
            </p>
          ))}
          {mode === 'on' && <p className="text-ao-caption text-ao-muted">{ORG_TEXT.onlyYou}{ORG_TEXT.yourSwitches}</p>}
        </div>
      )}
      {problem && (
        <p role="alert" data-testid="org-enforce-problem" className="mt-3 flex items-start gap-1.5 text-ao-body text-red-600 dark:text-red-400">
          <AlertTriangle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />{problem}
        </p>
      )}
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" data-autofocus="" data-testid="org-enforce-cancel" onClick={onClose} className="h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">{words.no}</button>
        <button
          type="button"
          data-testid="org-enforce-confirm"
          disabled={!allowed || busy}
          {...agreesTo(`org-enforce ${mode} ${errorsKey}`, (waited) => confirm(waited), (why) => setNotTaken(why))}
          className="h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary cursor-pointer disabled:cursor-not-allowed"
        >
          {busy ? '正在保存…' : words.confirm}
        </button>
      </div>
      <div
        data-room={longestWhyNot(notDone, aboutWhat, words.confirm)}
        className="mt-2 grid text-ao-caption [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:content-[attr(data-room)]"
      >
        {notTaken && (
          <p role="alert" data-testid="org-enforce-not-meant" className="text-red-600 dark:text-red-400">
            {whyNot(notTaken, notDone, aboutWhat, words.confirm)}
          </p>
        )}
      </div>
    </div>
  );
};
