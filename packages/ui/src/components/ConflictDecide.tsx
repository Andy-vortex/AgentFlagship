import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArrowDownToLine,
  Ban,
  ChevronDown,
  ChevronRight,
  CircleDashed,
  CircleHelp,
  Eye,
  Info,
  Loader2,
  RefreshCw,
  Shield,
  TriangleAlert,
} from 'lucide-react';
import type { ConflictFileSide, OverwriteDecision, RecoveryPreview } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { explainAny } from '../api/errors';
import {
  INCOMPLETE_CONTENT_NOTE,
  INVALID_SUBMIT_NOTE,
  NOT_SUBMITTED_NOTE,
  SENT_UNTRACKED_NOTE,
  applyContentError,
  applyContentLoaded,
  applySubmitDetached,
  applySubmitRejection,
  buildOverwriteDecisions,
  canSelectUseMember,
  chooseAllKeepMine,
  chooseForRow,
  conflictConfirmSignature,
  confirmBlocker,
  confirmSummaryText,
  createConflictDecideState,
  hasIncompleteDisplay,
  positionNoticeSignature,
  startContentLoad,
  summarizeDecisions,
  syncConflictScope,
  toggleContentExpanded,
  type ConflictChoice,
  type ConflictDecideState,
  type ConflictEntry,
  type ConflictRowState,
} from '../localFolder/conflictDecisions.ts';
import { countText, sizeText, wholePath } from '../localFolder/model.ts';
import type { RecoveryConfirmOutcome } from '../store/recoverySlice';
import { useOfficeStore } from '../store/useOfficeStore';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel.tsx';
import { oneClickPerBurst } from './oneClick.ts';
import { PositionNotice } from './PositionNotice';
import { agreesTo, longestWhyNot, readFirst, useGuardCooling, whyNot, type NotMeant } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';
import { usePressGate } from './world/usePressGate.ts';

const BUTTON = 'ao-btn min-h-6 px-2 py-0.5 rounded-md text-ao-caption text-ao-primary cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const PRIMARY = 'ao-btn-primary border border-transparent min-h-7 px-3 py-1 rounded-md text-ao-body font-medium cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed';
const CONFIRM_LABEL = '确认按以上选择处理冲突';

const CHOICE_BADGE: Record<ConflictChoice, { label: string; Icon: typeof CircleDashed; cls: string }> = {
  undecided: {
    label: '还没决定',
    Icon: CircleDashed,
    cls: 'border-ao-strong bg-ao-surface text-ao-primary',
  },
  useMember: {
    label: '用成员的',
    Icon: ArrowDownToLine,
    cls: 'border-ao-strong bg-ao-subtle text-ao-primary font-medium',
  },
  keepMine: {
    label: '留我的',
    Icon: Shield,
    cls: 'border-ao-strong bg-ao-subtle text-ao-primary font-medium',
  },
};

function SideColumn({
  title,
  side,
  testId,
  absentFallback,
}: {
  title: string;
  side: ConflictFileSide;
  testId: string;
  absentFallback: string;
}) {
  return (
    <div
      data-testid={testId}
      className="min-w-0 rounded-md border border-ao-hairline bg-ao-surface p-2 space-y-1"
    >
      <div className="flex flex-wrap items-center justify-between gap-1 text-ao-caption">
        <span className="font-medium text-ao-primary">{title}</span>
        {side.size !== null && (
          <span className="font-mono-tabular text-ao-secondary">{sizeText(side.size)}</span>
        )}
      </div>
      {side.truncated && (
        <p data-testid="conflict-side-truncated" className="flex items-start gap-1 text-ao-caption text-ao-primary">
          <Info className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          <span>只显示了前 64 KiB</span>
        </p>
      )}
      {side.content !== null ? (
        <pre
          data-testid="conflict-side-content"
          className="max-h-48 overflow-auto whitespace-pre-wrap break-all font-mono text-ao-caption text-ao-primary bg-ao-canvas border border-ao-hairline rounded p-2 select-text"
        >
          {side.content}
        </pre>
      ) : (
        <p
          data-testid="conflict-side-reason"
          className="rounded border border-ao-hairline bg-ao-subtle p-2 text-ao-caption text-ao-primary break-words"
        >
          {side.reason || (side.status === 'absent' ? absentFallback : '无法显示这个文件的内容')}
        </p>
      )}
    </div>
  );
}

function ConflictRow({
  row,
  busy,
  onLoad,
  onToggleExpand,
  onChoose,
}: {
  row: ConflictRowState;
  busy: boolean;
  onLoad: (path: string) => void;
  onToggleExpand: (path: string) => void;
  onChoose: (path: string, choice: 'useMember' | 'keepMine') => void;
}) {
  const badge = CHOICE_BADGE[row.choice];
  const BadgeIcon = badge.Icon;
  const useMemberGate = canSelectUseMember(row);
  const loaded = row.content.status === 'loaded' ? row.content : null;
  const loading = row.content.status === 'loading';
  const failed = row.content.status === 'error' ? row.content : null;
  const incomplete = loaded ? hasIncompleteDisplay(loaded.data) : false;
  const sidesId = useId();
  const fullPath = wholePath(row.path);

  return (
    <li
      data-testid="conflict-row"
      data-conflict-path={row.path}
      data-choice={row.choice}
      className="rounded-lg border border-ao-hairline bg-ao-surface p-2.5 space-y-2"
    >
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 flex-1 space-y-0.5">
          <div className="flex flex-wrap items-center gap-1.5">
            <bdi
              data-testid="conflict-row-path"
              className="font-mono text-ao-body font-medium text-ao-primary break-all select-text"
            >
              {fullPath}
            </bdi>
          </div>
          <p data-testid="conflict-row-reason" className="text-ao-caption text-ao-secondary break-words">
            {row.text}
          </p>
        </div>
        <span
          data-testid="conflict-row-status"
          data-status-choice={row.choice}
          className={`shrink-0 inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-ao-caption ${badge.cls}`}
        >
          <BadgeIcon className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span>{badge.label}</span>
        </span>
      </div>

      {row.notice && (
        <p
          role="alert"
          data-testid="conflict-row-notice"
          className="flex items-start gap-1.5 text-ao-caption text-amber-800 dark:text-amber-200 break-words"
        >
          <TriangleAlert className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          <span className="min-w-0 flex-1">{row.notice}</span>
        </p>
      )}

      {!row.canUseMember && (
        <p
          data-testid="conflict-row-not-allowed"
          className="flex items-start gap-1.5 text-ao-caption text-ao-primary break-words"
        >
          <Ban className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          <span className="min-w-0 flex-1">{useMemberGate.reason}</span>
        </p>
      )}

      {row.canUseMember && loaded && !loaded.data.seen && (
        <p
          data-testid="conflict-row-no-seen"
          className="flex items-start gap-1.5 text-ao-caption text-ao-primary break-words"
        >
          <Ban className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          <span className="min-w-0 flex-1">
            {loaded.data.seenUnavailableReason || '暂时无法核对内容，不能改用成员的版本'}
          </span>
        </p>
      )}

      {incomplete && (
        <p
          data-testid="conflict-row-incomplete"
          className="flex items-start gap-1.5 text-ao-caption text-amber-800 dark:text-amber-200 break-words"
        >
          <Info className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          <span className="min-w-0 flex-1">{INCOMPLETE_CONTENT_NOTE}</span>
        </p>
      )}

      <div className="flex flex-wrap items-center gap-1.5">
        {!loaded ? (
          <button
            type="button"
            data-testid="conflict-view-btn"
            aria-expanded={false}
            aria-controls={sidesId}
            aria-label={loading ? `正在读取 ${fullPath} 的两边内容` : `查看 ${fullPath} 的两边内容`}
            disabled={busy || loading}
            onClick={() => onLoad(row.path)}
            className={`${BUTTON} inline-flex items-center gap-1`}
          >
            {loading ? (
              <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" aria-hidden="true" />
            ) : (
              <Eye className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
            )}
            <span>{loading ? '正在读取…' : '查看两边内容'}</span>
          </button>
        ) : (
          <>
            <button
              type="button"
              data-testid="conflict-toggle-btn"
              aria-expanded={loaded.expanded}
              aria-controls={sidesId}
              aria-label={loaded.expanded ? `收起 ${fullPath} 的两边内容` : `查看 ${fullPath} 的两边内容`}
              disabled={busy}
              onClick={() => onToggleExpand(row.path)}
              className={`${BUTTON} inline-flex items-center gap-1`}
            >
              {loaded.expanded ? (
                <ChevronDown className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
              ) : (
                <ChevronRight className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
              )}
              <span>{loaded.expanded ? '收起内容' : '查看两边内容'}</span>
            </button>
            <button
              type="button"
              data-testid="conflict-reload-btn"
              aria-label={`重新读取 ${fullPath} 的两边内容`}
              disabled={busy}
              onClick={() => onLoad(row.path)}
              className={`${BUTTON} inline-flex items-center gap-1`}
            >
              <RefreshCw className="w-3 h-3 shrink-0" aria-hidden="true" />
              <span>重新读取</span>
            </button>
          </>
        )}

        <button
          type="button"
          data-testid="conflict-keep-mine-btn"
          aria-pressed={row.choice === 'keepMine'}
          aria-label={`留我的：${fullPath}`}
          disabled={busy}
          onClick={() => onChoose(row.path, 'keepMine')}
          className={`${BUTTON} inline-flex items-center gap-1 ${
            row.choice === 'keepMine' ? 'border-ao-strong font-medium underline' : ''
          }`}
        >
          <Shield className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span>留我的</span>
        </button>

        <button
          type="button"
          data-testid="conflict-use-member-btn"
          aria-pressed={row.choice === 'useMember'}
          aria-label={`用成员的：${fullPath}`}
          disabled={busy || !useMemberGate.allowed}
          onClick={() => onChoose(row.path, 'useMember')}
          className={`${BUTTON} inline-flex items-center gap-1 ${
            row.choice === 'useMember' ? 'border-ao-strong font-medium underline' : ''
          }`}
        >
          <ArrowDownToLine className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span>用成员的</span>
        </button>
      </div>

      {loading && (
        <p role="status" data-testid="conflict-loading" className="flex items-center gap-1.5 text-ao-caption text-ao-secondary">
          <Loader2 className="w-3.5 h-3.5 shrink-0 animate-spin" aria-hidden="true" />
          <span>正在读取两边内容…</span>
        </p>
      )}

      {failed && (
        <div
          role="alert"
          data-testid="conflict-load-error"
          className="rounded-md border border-ao-hairline bg-ao-subtle p-2 flex flex-wrap items-center justify-between gap-2 text-ao-caption text-ao-primary"
        >
          <span className="flex items-start gap-1.5 min-w-0 flex-1 break-words">
            {failed.unsure ? (
              <CircleHelp className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
            ) : (
              <TriangleAlert className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
            )}
            <span>{failed.message}</span>
          </span>
          <button
            type="button"
            data-testid="conflict-retry-load-btn"
            disabled={busy}
            onClick={() => onLoad(row.path)}
            className={`${BUTTON} inline-flex items-center gap-1 shrink-0`}
          >
            <RefreshCw className="w-3 h-3 shrink-0" aria-hidden="true" />
            <span>重新读取</span>
          </button>
        </div>
      )}

      {loaded && loaded.expanded && (
        <div id={sidesId} data-testid="conflict-sides" className="grid grid-cols-2 gap-2">
          <SideColumn
            title="你的文件夹里现在的"
            side={loaded.data.user}
            testId="conflict-side-user"
            absentFallback="你的文件夹里现在没有这个文件"
          />
          <SideColumn
            title="成员交回的"
            side={loaded.data.member}
            testId="conflict-side-member"
            absentFallback="成员删除了这个文件"
          />
        </div>
      )}
    </li>
  );
}

export async function runConflictSubmit(args: {
  conflicts: readonly ConflictEntry[];
  state: ConflictDecideState;
  preview: RecoveryPreview;
  confirmRecovery: (
    preview: RecoveryPreview,
    action: 'overwrite',
    agentId: undefined,
    decisions: OverwriteDecision[],
  ) => Promise<RecoveryConfirmOutcome | void>;
  onClose: () => void;
  onRejected: (next: ConflictDecideState) => void;
  onNotSubmitted: (notice: string) => void;
  onDetached: (next: ConflictDecideState, notice: string) => void;
  onInvalid?: (notice: string) => void;
}): Promise<'invalid' | 'closed' | 'rejected' | 'not-submitted' | 'detached'> {
  const decisions = buildOverwriteDecisions(args.conflicts, args.state);
  if (!decisions) {
    args.onInvalid?.(INVALID_SUBMIT_NOTE);
    return 'invalid';
  }
  const outcome = await args.confirmRecovery(args.preview, 'overwrite', undefined, decisions);
  if (!outcome) {
    args.onNotSubmitted(NOT_SUBMITTED_NOTE);
    return 'not-submitted';
  }
  if (outcome.ok === null) {
    args.onDetached(applySubmitDetached(args.state), SENT_UNTRACKED_NOTE);
    return 'detached';
  }
  if (outcome.ok) {
    args.onClose();
    return 'closed';
  }
  const displayMsg =
    outcome.code === 'SHOWN_CHANGED' || outcome.code === 'SHOWN_MISSING'
      ? outcome.message
      : outcome.serverMessage || outcome.message;
  args.onRejected(applySubmitRejection(args.state, outcome.code, displayMsg, outcome.unsure));
  return 'rejected';
}

export function ConflictDecide({
  preview,
  disabled,
  onClose,
  unfinishedNote: rawUnfinishedNote,
}: {
  preview: RecoveryPreview;
  disabled: boolean;
  onClose: () => void;
  unfinishedNote?: string;
}) {
  const confirmRecovery = useOfficeStore((s) => s.confirmRecovery);
  // Drawn, signed and compared without the blanks around it: they are nothing the user can see change.
  const unfinishedNote = rawUnfinishedNote?.trim();
  const conflicts = useMemo(() => preview.writeBack?.conflicts ?? [], [preview.writeBack?.conflicts]);

  const [state, setState] = useState<ConflictDecideState>(() =>
    createConflictDecideState(preview.runId, preview.revision, conflicts),
  );
  const [submitting, setSubmitting] = useState(false);
  const [notTaken, setNotTaken] = useState<NotMeant | null>(null);
  const [notSubmitted, setNotSubmitted] = useState<string | null>(null);

  const containerRef = useRef<HTMLElement>(null);
  const scopeGenRef = useRef(0);
  const loadSeqRef = useRef<Map<string, number>>(new Map());
  const abortControllersRef = useRef<Map<string, AbortController>>(new Map());

  usePressGate(containerRef);

  // Sync state when (runId, revision, conflicts) changes: invalidate prior decisions and abort stale reads.
  useEffect(() => {
    setState((prev) => {
      const next = syncConflictScope(prev, preview.runId, preview.revision, conflicts);
      if (next !== prev) {
        scopeGenRef.current += 1;
        for (const ctrl of abortControllersRef.current.values()) ctrl.abort();
        abortControllersRef.current.clear();
        setNotTaken(null);
        setNotSubmitted(null);
      }
      return next;
    });
  }, [preview.runId, preview.revision, conflicts]);

  useEffect(() => {
    const controllers = abortControllersRef.current;
    containerRef.current?.focus({ preventScroll: true });
    return () => {
      for (const ctrl of controllers.values()) ctrl.abort();
      controllers.clear();
    };
  }, []);

  const summary = useMemo(() => summarizeDecisions(state), [state]);
  const blocker = useMemo(() => confirmBlocker(conflicts, state), [conflicts, state]);
  const canConfirm = blocker === null;
  const summaryLine = useMemo(
    () =>
      canConfirm
        ? confirmSummaryText(summary.useMemberCount, summary.keepMineCount)
        : blocker,
    [canConfirm, blocker, summary.useMemberCount, summary.keepMineCount],
  );

  const decisionsKey = useMemo(
    () =>
      JSON.stringify(
        state.rows.map((r) => [r.path, r.choice, r.choice === 'useMember' ? r.seenForChoice : null]),
      ),
    [state.rows],
  );
  const { shows, guardName } = useMemo(
    () =>
      conflictConfirmSignature({
        runId: preview.runId,
        revision: preview.revision,
        summaryLine,
        decisionsKey,
        shown: preview.shown,
        positionNotice: preview.positionNotice,
        unfinishedNote,
      }),
    [preview.runId, preview.revision, summaryLine, decisionsKey, preview.shown, preview.positionNotice, unfinishedNote],
  );
  const externalSig = useMemo(
    () => JSON.stringify([preview.shown ?? '', positionNoticeSignature(preview.positionNotice), unfinishedNote ?? '']),
    [preview.shown, preview.positionNotice, unfinishedNote],
  );
  const currentScope = `${preview.runId}:${preview.revision}`;
  const [seenExternal, setSeenExternal] = useState({ scope: currentScope, sig: externalSig });
  if (seenExternal.scope !== currentScope) {
    setSeenExternal({ scope: currentScope, sig: externalSig });
  } else if (seenExternal.sig !== externalSig) {
    setSeenExternal({ scope: currentScope, sig: externalSig });
    setNotSubmitted(null);
    setNotTaken('changed');
  }

  const onSecondChanged = useCallback(() => {
    setNotSubmitted(null);
    setNotTaken('changed');
  }, []);
  const second = useSecondPress([shows], onSecondChanged);

  const handleLoad = useCallback(
    (path: string) => {
      const prevCtrl = abortControllersRef.current.get(path);
      if (prevCtrl) prevCtrl.abort();
      const ctrl = new AbortController();
      abortControllersRef.current.set(path, ctrl);
      const gen = scopeGenRef.current;
      const seq = (loadSeqRef.current.get(path) ?? 0) + 1;
      loadSeqRef.current.set(path, seq);

      setState((prev) => startContentLoad(prev, path));
      void apiClient
        .conflictContent(preview.sessionId, preview.runId, path, ctrl.signal)
        .then((data) => {
          if (scopeGenRef.current !== gen || loadSeqRef.current.get(path) !== seq) return;
          abortControllersRef.current.delete(path);
          setState((prev) => applyContentLoaded(prev, path, data));
        })
        .catch((err) => {
          if (scopeGenRef.current !== gen || loadSeqRef.current.get(path) !== seq) return;
          abortControllersRef.current.delete(path);
          const explained = explainAny(err);
          setState((prev) => applyContentError(prev, path, explained.reason, explained.unsure));
        });
    },
    [preview.sessionId, preview.runId],
  );

  const handleToggleExpand = useCallback((path: string) => {
    setState((prev) => toggleContentExpanded(prev, path));
  }, []);

  const handleChoose = useCallback((path: string, choice: 'useMember' | 'keepMine') => {
    setNotTaken(null);
    setNotSubmitted(null);
    setState((prev) => chooseForRow(prev, path, choice));
  }, []);

  const handleKeepAllMine = useCallback(() => {
    setNotTaken(null);
    setNotSubmitted(null);
    setState((prev) => chooseAllKeepMine(prev));
  }, []);

  const submitConfirmed = useCallback(async () => {
    setSubmitting(true);
    setNotTaken(null);
    setNotSubmitted(null);
    try {
      await runConflictSubmit({
        conflicts,
        state,
        preview,
        confirmRecovery,
        onClose,
        onRejected: (next) => setState(next),
        onNotSubmitted: (notice) => setNotSubmitted(notice),
        onDetached: (next) => {
          setNotSubmitted(null);
          setState(next);
        },
        onInvalid: (notice) => setNotSubmitted(notice),
      });
    } finally {
      setSubmitting(false);
    }
  }, [conflicts, state, confirmRecovery, preview, onClose]);

  const handleConfirmPress = (waited: boolean): boolean => {
    if (disabled || submitting || !canConfirm) return false;
    const pressed = second.press(shows, shows, false, waited);
    if (!waited || pressed !== 'agree') {
      setNotSubmitted(null);
      setNotTaken(pressed === 'asked' ? 'not-all-seen' : 'just-changed');
      return false;
    }
    setNotTaken(null);
    setNotSubmitted(null);
    void submitConfirmed();
    return true;
  };

  const busy = disabled || submitting;
  const cooling = useGuardCooling(!busy && canConfirm ? guardName : '');
  const showCooling = cooling && !busy && canConfirm;

  return (
    <section
      ref={containerRef}
      tabIndex={-1}
      aria-label="处理冲突的文件"
      data-focus-place
      data-testid="conflict-decide"
      className="rounded-lg border border-ao-hairline bg-ao-subtle p-3 space-y-2.5"
      {...oneClickPerBurst}
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <h4 className="text-ao-body font-semibold text-ao-primary">处理冲突的文件</h4>
          <p
            data-testid="conflict-progress-count"
            aria-live="polite"
            aria-atomic="true"
            className="text-ao-caption text-ao-secondary"
          >
            共 {countText(summary.total)} 个，已决定 {countText(summary.decided)} 个
          </p>
        </div>
        <button
          type="button"
          data-testid="conflict-keep-all-mine"
          disabled={busy || summary.total === 0}
          onClick={handleKeepAllMine}
          className={`${BUTTON} inline-flex items-center gap-1`}
        >
          <Shield className="w-3.5 h-3.5 shrink-0" aria-hidden="true" />
          <span>全部留我的</span>
        </button>
      </div>

      {state.banner && (
        <div
          role="alert"
          data-testid="conflict-banner"
          data-banner-kind={state.banner.kind}
          className="rounded-md border border-ao-strong bg-ao-surface p-2 flex items-start gap-1.5 text-ao-caption text-ao-primary whitespace-pre-line break-words"
        >
          {state.banner.kind === 'unsure' ? (
            <CircleHelp className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          ) : (
            <TriangleAlert className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
          )}
          <span className="min-w-0 flex-1">{state.banner.text}</span>
        </div>
      )}

      <PositionNotice notices={preview.positionNotice} />

      {unfinishedNote && (
        <p data-testid="unfinished" className="whitespace-pre-line font-medium text-ao-primary text-ao-caption">
          {unfinishedNote}
        </p>
      )}

      <ul
        data-testid="conflict-list"
        className="max-h-[45vh] overflow-y-auto space-y-2 pr-0.5"
      >
        {state.rows.map((row) => (
          <ConflictRow
            key={row.path}
            row={row}
            busy={busy}
            onLoad={handleLoad}
            onToggleExpand={handleToggleExpand}
            onChoose={handleChoose}
          />
        ))}
      </ul>

      <div
        data-testid="conflict-confirm-bar"
        className="border-t border-ao-hairline pt-2.5 space-y-2 bg-ao-subtle"
      >
        <p
          data-agreed-text
          data-testid="conflict-confirm-summary"
          aria-live="polite"
          aria-atomic="true"
          className="text-ao-body text-ao-primary break-words"
        >
          {summaryLine}
        </p>
        <div className="flex flex-wrap items-center justify-end gap-2">
          <button
            type="button"
            data-testid="conflict-cancel-btn"
            disabled={submitting}
            onClick={onClose}
            className="ao-btn min-h-7 px-3 py-1 rounded-md text-ao-body text-ao-primary cursor-pointer disabled:opacity-50"
          >
            取消
          </button>
          <button
            type="button"
            data-testid="conflict-confirm-submit"
            disabled={busy || !canConfirm}
            aria-disabled={busy || !canConfirm || cooling || undefined}
            {...readFirst}
            {...agreesTo(
              guardName,
              (waited) => handleConfirmPress(waited),
              (why) => {
                setNotSubmitted(null);
                setNotTaken(why);
              },
            )}
            className={`${PRIMARY}${showCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
          >
            <span
              data-submitting-room="正在提交…"
              className="inline-grid items-center justify-items-center whitespace-nowrap [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:content-[attr(data-submitting-room)]"
            >
              <span className={submitting ? 'invisible' : undefined} aria-hidden={submitting || undefined}>
                <GuardLabel label={CONFIRM_LABEL} cooling={showCooling} />
              </span>
              {submitting && <span>正在提交…</span>}
            </span>
          </button>
        </div>
        <div
          data-room={longestWhyNot('没有写回', '处理摘要', CONFIRM_LABEL, 'overwrite')}
          className="grid text-ao-caption [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:pl-5 before:content-[attr(data-room)]"
        >
          {notTaken ? (
            <p role="alert" data-testid="conflict-not-meant" className="flex items-start gap-1.5 text-red-700 dark:text-red-300">
              <TriangleAlert className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
              <span className="min-w-0 flex-1">{whyNot(notTaken, '没有写回', '处理摘要', CONFIRM_LABEL, 'overwrite')}</span>
            </p>
          ) : notSubmitted ? (
            <p
              role="alert"
              data-testid="conflict-not-submitted"
              className="flex items-start gap-1.5 text-amber-800 dark:text-amber-200"
            >
              <TriangleAlert className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
              <span>{notSubmitted}</span>
            </p>
          ) : null}
        </div>
      </div>
    </section>
  );
}
