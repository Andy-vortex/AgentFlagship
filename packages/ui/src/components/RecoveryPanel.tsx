import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { DeliveryBoard } from './DeliveryBoard';
import { ConflictDecide } from './ConflictDecide';
import { AlertCircle, Ban, Check, Clock, History, RefreshCw, TriangleAlert, type LucideIcon } from 'lucide-react';
import { revealInvisibleCommandCharacters, type RecoveryAction, type RecoveryCommandConsent, type RecoveryPreview, type RecoveryTask } from '@agent-office/shared';
import { ERROR_COPY } from '../api/errors';
import { recoveryConfirmSignature } from '../localFolder/conflictDecisions.ts';
import { shownFor } from '../store/recoverySlice';
import { useOfficeStore } from '../store/useOfficeStore';
import { focusOrPlace } from './disabledFocus';
import { GUARD_COOLING_CLASS, GuardLabel } from './GuardLabel.tsx';
import { KernelGate, useKernelVersion } from './OtherKernel';
import { Lineup, modelText, useEntryText } from './Lineup';
import { oneClickPerBurst } from './oneClick';
import { PositionNotice } from './PositionNotice';
import { PositionRefusals } from './PositionRefusals';
import { agreesTo, longestWhyNot, useGuardCooling, whyNot, type NotMeant, type WhyNotScene } from './pressOrigin.ts';
import { useSecondPress } from './secondPress.ts';
import { useMemberNames } from '../world/hooks';
import { memberNameText, type MemberName } from '../world/model.ts';

/**
 * A member as recovery text names it: with a world display name, 「小林（Claude Code）」 like everywhere else
 * (ruling 28); without one, the id as before.
 */
function useMemberLabel(): (agentId: string) => string {
  const nameOf = useMemberNames();
  return (agentId) => {
    const name = nameOf(agentId);
    return name.tool ? memberNameText(name) : agentId;
  };
}

const statusLabels = {
  reuse: '可复用', pending: '待执行', retry: '另开尝试', blocked: '需检查', waiting: '等待前置', running: '执行中',
};
const actionLabels = {
  prepare:'准备依赖并仅重验', resume: '继续剩余任务', publish: '合入候选提交', overwrite: '处理冲突的文件', end: '保留现场并结束',
  reassign: '改派成员', dismiss: '不采纳建议',
};
const confirmations = {
  prepare:'确认离线准备并重验', resume: '确认继续', publish: '确认合入', overwrite: '确认按以上选择处理冲突', end: '确认结束', reassign: '确认改派', dismiss: '确认不采纳',
};
/** A run on a local folder ends in the user's files, not in a Git branch. */
function actionText(preview: RecoveryPreview, action: RecoveryAction, confirming = false): string {
  if (action === 'publish' && preview.targetKind === 'localFolder') return confirming ? '确认写回' : '写回文件夹';
  if (action === 'resume' && preview.continues) return confirming ? '确认续做' : '续做';
  if (action === 'dismiss' && !preview.suggestion) return confirming ? '确认收起' : '收起，不续做';
  return (confirming ? confirmations : actionLabels)[action];
}
const button = 'ao-btn min-h-6 px-2 rounded-md text-ao-primary disabled:opacity-50 disabled:cursor-not-allowed';
const primary = 'ao-btn-primary min-h-6 px-3 rounded-md disabled:opacity-50 disabled:cursor-not-allowed';

/** What a task is called here: its title. The id is only added where two tasks have the same one, and stands in where there is none. */
export function taskNamer(tasks: readonly RecoveryTask[]): (id: string) => string {
  return (id) => {
    const title = tasks.find(t => t.id === id)?.title.trim();
    if (!title) return id;
    return tasks.some(t => t.id !== id && t.title.trim() === title) ? `${title}（${id}）` : title;
  };
}

/** How often a task can still be started. A member that breaks off uses up more than one that comes to its end. */
function triesText({ remaining, remainingRange: range }: RecoveryTask): string {
  return range ? `剩余 ${range[0]} 到 ${range[1]} 次（成员异常退出的话会少得更快）` : `剩余 ${remaining} 次`;
}

/** 图标和文字一起说检查命令的当前状态，不靠颜色。 */
const commandConsentStatus: Record<RecoveryCommandConsent['status'], { text: string; icon: LucideIcon; cls: string }> = {
  pending: { text: '等你确认', icon: Clock, cls: 'text-amber-700 dark:text-amber-300 border-amber-500/25 bg-amber-500/10' },
  approved: { text: '已允许执行', icon: Check, cls: 'text-emerald-700 dark:text-emerald-400 border-emerald-500/25 bg-emerald-500/10' },
  refused: { text: '已选择不执行', icon: Ban, cls: 'text-ao-secondary border-ao-hairline bg-ao-elevated' },
};

function CommandConsentSummary({ consent }: { consent: RecoveryCommandConsent }) {
  const openSettings = useOfficeStore(s => s.openSettings);
  const status = commandConsentStatus[consent.status];
  const Icon = status.icon;
  const lines = consent.commands.map(
    c => `${revealInvisibleCommandCharacters(c.name)}: ${revealInvisibleCommandCharacters(c.command)}`,
  );
  return (
    <section
      aria-label="待确认的工作区检查命令"
      data-testid="recovery-command-consent"
      className="rounded-lg border border-ao-hairline bg-ao-subtle p-2.5 space-y-1.5"
    >
      <div className="flex flex-wrap items-center gap-1.5 text-ao-caption">
        <span className={`inline-flex items-center gap-1 px-1.5 py-0.5 rounded border ${status.cls}`}>
          <Icon aria-hidden="true" className="w-3 h-3 shrink-0" />
          {status.text}
        </span>
        <span className="text-ao-secondary">共 {lines.length} 条命令</span>
        <span className="text-ao-secondary">来自 {consent.origin}</span>
      </div>
      <pre
        aria-label={`来自 ${consent.origin} 的检查命令`}
        style={{ direction: 'ltr', unicodeBidi: 'bidi-override' }}
        className="text-ao-caption font-mono text-ao-primary whitespace-break-spaces break-all bg-ao-canvas border border-ao-hairline rounded p-2"
      >
        {lines.join('\n')}
      </pre>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={button} onClick={() => openSettings('routing')}>
          {consent.status === 'approved' ? '查看工作区命令' : '前往设置确认命令'}
        </button>
      </div>
    </section>
  );
}

function RelaySummary({ tasks }: { tasks: RecoveryTask[] }) {
  const who = useMemberLabel();
  const exits = tasks.filter(t => t.checkpoint);
  if (!exits.length) return null;
  const retained = tasks.filter(t => t.status === 'reuse').length;
  const blocked = tasks.some(t => t.status === 'blocked');
  const called = taskNamer(tasks);
  return (
    <section aria-label="断点接力" className="rounded-lg border border-ao-hairline bg-ao-subtle px-3 py-2 space-y-1">
      <p className="font-medium text-ao-primary">已核对 {retained} 项 · {blocked ? '暂不能续做' : `待执行 ${tasks.length - retained} 项`}</p>
      {exits.map(t => (
        <p key={t.id}>
          {called(t.id)} · {who(t.checkpoint!.agentId)} 退出码 {t.checkpoint!.exitCode} · 接手人 {who(t.agentId)} ·
          {t.remaining ? ` ${triesText(t)}` : ' 已用尽 '+t.attempts+' 次尝试'}
        </p>
      ))}
      <p>只带入已核对的交付，旧工作树中的草稿不带入。换人不重置次数。</p>
    </section>
  );
}

function TaskEvidence({ task, name }: { task: RecoveryTask; name: string }) {
  const who = useMemberLabel();
  return (
    <li className="py-2">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <span className="font-medium text-ao-primary">{name}</span>
        <span>{statusLabels[task.status]} · {task.agentId ? who(task.agentId) : '成员待定'} · 已尝试 {task.attempts} 次，{triesText(task)}</span>
      </div>
      <p>{task.reason}</p>
      {task.sha && <code className="select-text">{task.sha}</code>}
      <details className="mt-1">
        <summary className="w-fit cursor-pointer text-ao-primary">{task.diff ? '查看编号、路径与差异' : task.worktree || task.files.length > 0 ? '查看编号与路径' : '查看编号'}</summary>
        <div>任务编号 <code className="select-text">{task.id}</code></div>
        {task.worktree && <div>工作树 <code className="select-text">{task.worktree}</code></div>}
        {task.files.map(path => <code key={path} className="block select-text">{path}</code>)}
        {task.diff && <pre className="mt-1 max-h-48 overflow-auto p-2 rounded bg-ao-subtle select-text text-ao-caption">{task.diff}</pre>}
      </details>
    </li>
  );
}

/** A member to hand a task to: its world name with the tool name, else the name it came with and its id. */
function alternativeLabel(a: { id: string; name: string }, name: MemberName): string {
  if (name.tool) return memberNameText(name);
  return a.name === a.id ? a.name : `${a.name}（${a.id}）`;
}

interface Decision {
  preview: RecoveryPreview;
  action: RecoveryAction;
  agentId?: string;
}

export function RecoveryConfirmation({ preview, action, agentId, onCancel, disabled }: Decision & {
  onCancel: () => void;
  disabled: boolean;
}) {
  const confirm = useOfficeStore(s => s.confirmRecovery);
  const who = useMemberLabel();
  const nameOf = useMemberNames();
  const { tasks, suggestion } = preview;
  const called = taskNamer(tasks);
  const target = tasks.find(t => t.id === suggestion?.taskId);
  const member = suggestion?.alternatives.find(a => a.id === agentId);
  const memberName = member ? nameOf(member.id) : null;
  const goesOn = (id: string) => preview.continues?.tasks.includes(id);
  const reviewOnly = !preview.continues && tasks.every(t => t.status === 'reuse');
  const entryText = useEntryText();
  const cancel = useRef<HTMLButtonElement>(null);
  const [notTaken, setNotTaken] = useState<NotMeant | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const publishUnfinished = action === 'publish' ? preview.unfinished : undefined;
  const hasPositionNotice = action === 'publish' && Boolean(preview.positionNotice?.length);
  const [guardedEver, setGuardedEver] = useState(hasPositionNotice);
  if (hasPositionNotice && !guardedEver) setGuardedEver(true);
  const guarded = hasPositionNotice || guardedEver;
  const shown = shownFor(preview, action, agentId).shown;
  const { shows, guardName } = useMemo(
    () =>
      recoveryConfirmSignature({
        action,
        runId: preview.runId,
        revision: preview.revision,
        expectedSha: preview.expectedSha,
        targetKind: preview.targetKind,
        goal: preview.goal,
        workspace: preview.workspace,
        candidateBranch: preview.candidateBranch,
        agentId,
        shown,
        positionNotice: preview.positionNotice,
        unfinishedNote: publishUnfinished,
      }),
    [
      action,
      preview.runId,
      preview.revision,
      preview.expectedSha,
      preview.targetKind,
      preview.goal,
      preview.workspace,
      preview.candidateBranch,
      agentId,
      shown,
      preview.positionNotice,
      publishUnfinished,
    ],
  );
  const [seenShows, setSeenShows] = useState(shows);
  if (seenShows !== shows) {
    setSeenShows(shows);
    if (guarded) setNotTaken('changed');
  }
  const onSecondChanged = useCallback(() => {
    setNotTaken('changed');
  }, [setNotTaken]);
  const second = useSecondPress([shows], onSecondChanged);
  const confirmDisabled = disabled || submitting || (action === 'reassign' && (!member || !target));
  const cooling = useGuardCooling(guarded && !confirmDisabled && action !== 'overwrite' ? guardName : '');
  const showCooling = guarded && cooling && !confirmDisabled;
  // The button that opened this is gone. The focus goes to what changes nothing, never to the yes.
  useEffect(() => {
    if (action === 'resume') cancel.current?.focus({ preventScroll: true });
  }, [action]);
  if (action === 'overwrite') {
    return <ConflictDecide preview={preview} disabled={disabled} onClose={onCancel} unfinishedNote={preview.unfinished} />;
  }
  const confirmLabel = actionText(preview, action, true);
  // What is drawn is what is signed: pressOrigin.ts reads the words on the page, blanks around them too.
  const drawn = (text: string) => (guarded ? text.trim() : text);
  const notDone = action === 'publish' ? (preview.targetKind === 'localFolder' ? '没有写回' : '没有合入') : '没有提交';
  const scene: WhyNotScene = action === 'publish' && preview.targetKind === 'localFolder' ? 'overwrite' : 'allow';
  const submitGuarded = async () => {
    setSubmitting(true);
    setNotTaken(null);
    try {
      const outcome = await confirm(preview, action, agentId);
      if (!outcome) return;
      if (outcome.ok === true) {
        onCancel();
        return;
      }
      if (outcome.ok === false && (outcome.code === 'SHOWN_CHANGED' || outcome.code === 'SHOWN_MISSING')) {
        setNotTaken('changed');
        return;
      }
      onCancel();
    } finally {
      setSubmitting(false);
    }
  };
  const handleConfirmPress = (waited: boolean): boolean => {
    if (confirmDisabled) return false;
    const pressed = second.press(shows, shows, false, waited);
    if (!waited || pressed !== 'agree') {
      setNotTaken(pressed === 'asked' ? 'not-all-seen' : 'just-changed');
      return false;
    }
    setNotTaken(null);
    void submitGuarded();
    return true;
  };
  return (
    <section
      aria-label={confirmLabel}
      {...(guarded ? { 'data-focus-place': '', ...oneClickPerBurst } : {})}
      className="rounded-lg bg-ao-subtle p-3 space-y-2"
    >
      <strong className="text-ao-primary">{actionText(preview, action)} · {drawn(preview.goal)}</strong>
      <div>工作区 <code>{drawn(preview.workspace)}</code></div>
      {preview.expectedSha && <div>{drawn(preview.candidateBranch ?? '') || '核对基线'} · <code>{preview.expectedSha}</code></div>}
      {action === 'prepare' && <p>在临时副本运行 npm ci --offline --ignore-scripts，再执行已授权的项目脚本并请求主控复核（可能计费）。副本不是沙箱。不会召回工作成员或自动合入。</p>}
      {action === 'resume' && (
        <>
          <RelaySummary tasks={tasks} />
          {preview.continues ? (
            <>
              {preview.unfinished && <p className="whitespace-pre-line font-medium text-ao-primary">{preview.unfinished}</p>}
              <p>会重新启动标着“续做”的成员，从现在这份改动往下做，已有的改动不会丢。每个任务最多启动一次，做完复核一次，复核不通过也不会自动返工。会用到成员的额度或费用，启动过的任务会用掉一次尝试；账号还没恢复的话，很可能又会马上停下。</p>
              <p>没做成的话（复核没通过、又碰到用量限制、成员出错都算），会回到现在这样：这份交付还在，可以再决定，只是启动过的任务少一次剩余次数。这次新做出来的改动也会留着，并告诉你在哪里。中途点停止，或中止其中一个任务，会结束这一轮，之后不能再从这里{preview.targetKind === 'localFolder' ? '写回' : '合入'}或续做；原来那份和做到一半的都留着，也会告诉你在哪里。</p>
              <p>做完会重新验收，{preview.targetKind === 'localFolder' ? '写回你的文件夹' : '合入'}还要你另外确认。</p>
            </>
          ) : <p>{reviewOnly ? '仅重新验收，保留已核对的交付。' : '按原授权继续。另开尝试会消耗剩余次数，模型调用可能计费。'}合入需要单独确认。</p>}
          <ul className="space-y-1">
            {tasks.map(t => {
              const reused = t.status === 'reuse' && !goesOn(t.id);
              return (
                <li key={t.id}>
                  {goesOn(t.id) ? '续做' : statusLabels[t.status]} · {called(t.id)} · {t.agentId ? who(t.agentId) : '成员待定'} · {triesText(t)}
                  {reused && t.sha && <code className="block select-text">{t.sha}</code>}
                  {t.agreed && <p data-testid="lineup-changed" className="font-medium text-ao-primary">和你上次同意的不一样：原来{t.agreed.length ? `是 ${t.agreed.map(entryText).join('；')}` : '没有记下用谁、用什么模型'}。现在换成：</p>}
                  {t.routes && reused && <p>{preview.continues ? '这次不会启动它，以后要重做时才会用到：' : '验收要求返工时才会用到：'}</p>}
                  {t.routes && <Lineup entries={t.routes} className="pl-4" />}
                </li>
              );
            })}
          </ul>
        </>
      )}
      {action === 'publish' && preview.targetKind === 'localFolder' && <p>把成员改好的内容写进你的文件夹。你也改过的文件不会被覆盖，遇到就停下来告诉你；写回以后可以撤销。</p>}
      {action === 'publish' && preview.targetKind !== 'localFolder' && <p>仅将上述已验收的候选提交合入原目标分支。若目标已变化，将停止合入。</p>}
      {action === 'publish' && <PositionNotice notices={preview.positionNotice} />}
      {publishUnfinished && <p data-testid="unfinished" className="whitespace-pre-line font-medium text-ao-primary">{drawn(publishUnfinished)}</p>}
      {action === 'end' && <p>保留现有提交和工作树，结束此批次。结束后无法继续剩余任务。{preview.writeBack?.state === 'unfinished' && !preview.writeBack.unconfirmed && '写到一半的文件，会先把内容恢复成写回之前的。'}</p>}
      {action === 'reassign' && target && member && (
        <p>
          「{called(target.id)}」将从 {who(target.agentId)} 改派给 {memberName?.tool ? memberNameText(memberName) : `${member.name}（${member.id}）`}，{member.remaining !== undefined ? `剩余 ${member.remaining} 次` : triesText(target)}。
          {preview.phase === 'RUNNING' ? '确认后将按原授权立即继续调度。' : '改派后仍需另行确认续做。'}
        </p>
      )}
      {action === 'reassign' && member && <Lineup entries={member.routes} />}
      {action === 'dismiss' && <p>{suggestion ? '忽略本次调整建议，原计划与成员分配不变。' : '收起这张卡片，不续做也不合入。成员交回的改动留在候选分支里，之后不能再从这里续做。'}</p>}
      <div className={guarded ? 'flex flex-wrap gap-2 justify-end items-center' : 'flex flex-wrap gap-2 justify-end'}>
        <button ref={cancel} type="button" className={button} disabled={submitting} onClick={onCancel}>取消</button>
        {guarded ? (
          <>
            <button
              type="button"
              data-testid="recovery-confirm-submit"
              className={`${primary} border border-transparent${showCooling ? ` ${GUARD_COOLING_CLASS}` : ''}`}
              disabled={confirmDisabled}
              aria-disabled={confirmDisabled || cooling || undefined}
              {...agreesTo(
                guardName,
                (waited) => handleConfirmPress(waited),
                (why) => setNotTaken(why),
              )}
            >
              <span
                data-submitting-room="正在提交…"
                className="inline-grid items-center justify-items-center whitespace-nowrap [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:content-[attr(data-submitting-room)]"
              >
                <span className={submitting ? 'invisible' : undefined} aria-hidden={submitting || undefined}>
                  {confirmLabel}
                </span>
                {submitting && <span>正在提交…</span>}
              </span>
            </button>
            <span data-seen-count="" className="w-full flex justify-end text-ao-caption text-ao-secondary order-last">
              <GuardLabel label="" cooling={showCooling} />
            </span>
          </>
        ) : (
          <button
            type="button"
            className={primary}
            disabled={confirmDisabled}
            onClick={() => { onCancel(); void confirm(preview, action, agentId); }}
          >
            {confirmLabel}
          </button>
        )}
      </div>
      {guarded && (
        <div
          data-room={longestWhyNot(notDone, '要确认的内容', confirmLabel, scene)}
          className="grid text-ao-caption [&>*]:[grid-area:1/1] before:[grid-area:1/1] before:invisible before:pl-5 before:content-[attr(data-room)]"
        >
          {notTaken && (
            <p role="alert" data-testid="recovery-not-meant" className="flex items-start gap-1.5 text-red-700 dark:text-red-300">
              <TriangleAlert className="w-3.5 h-3.5 shrink-0 mt-0.5" aria-hidden="true" />
              <span className="min-w-0 flex-1">{whyNot(notTaken, notDone, '要确认的内容', confirmLabel, scene)}</span>
            </p>
          )}
        </div>
      )}
    </section>
  );
}

export function RecoveryCard({ preview }: { preview: RecoveryPreview }) {
  const { tasks, suggestion, actions } = preview;
  const called = taskNamer(tasks);
  const refresh = useOfficeStore(s => s.refreshRecoveries);
  const loading = useOfficeStore(s => s.recoveryLoading);
  const pending = useOfficeStore(s => s.recoveryPending);
  const connected = useOfficeStore(s => s.wsStatus === 'connected');
  const [decision, setDecision] = useState<Decision | null>(null);
  const [publishGuarded, setPublishGuarded] = useState(false);
  const [member, setMember] = useState('');
  const version = useKernelVersion();
  const disabled = loading || !!pending || !connected || version !== 'same';
  const nameOf = useMemberNames();
  const keepPublishOpen =
    decision?.action === 'publish' &&
    decision.preview.runId === preview.runId &&
    preview.actions.includes('publish') &&
    (publishGuarded || Boolean(decision.preview.positionNotice?.length) || Boolean(preview.positionNotice?.length));
  // Only these two are kept open across a new preview, so only they could come back by themselves: once closed, they are
  // forgotten, and take a new click. The others hang on this very preview object, which never comes back.
  const closedByItself =
    (decision?.action === 'publish' && !keepPublishOpen && !(decision.preview === preview && preview.actions.includes('publish'))) ||
    (decision?.action === 'overwrite' && !(decision.preview.runId === preview.runId && preview.actions.includes('overwrite')));
  if (closedByItself) {
    setDecision(null);
    if (publishGuarded) setPublishGuarded(false);
  } else if (keepPublishOpen && !publishGuarded) {
    setPublishGuarded(true);
  }
  const closeDecision = () => {
    setDecision(null);
    setPublishGuarded(false);
  };
  const counts = Object.entries(statusLabels).flatMap(([status, label]) => {
    const count = tasks.filter(task => task.status === status).length;
    return count > 0 ? [`${count} 项${label}`] : [];
  });
  const reviewOnly = !preview.continues && tasks.length > 0 && tasks.every(task => task.status === 'reuse');
  // 「取消」 of the question goes with it: the focus goes back to the button that asked.
  const resume = useRef<HTMLButtonElement>(null);
  const asked = useRef(false);
  useEffect(() => {
    if (asked.current && !decision && document.activeElement === document.body) focusOrPlace(resume.current);
    asked.current = decision?.action === 'resume';
  }, [decision]);
  return (
    <article className="rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-card p-3 space-y-2 text-ao-body leading-5 text-ao-secondary [overflow-wrap:anywhere]">
      <header className="flex items-start gap-2">
        <History className="mt-0.5 w-3.5 h-3.5 shrink-0 text-amber-600 dark:text-amber-400" />
        <div className="min-w-0 flex-1">
          <h3 className="font-semibold text-ao-body text-ao-primary">{preview.goal || '任务批次'} · {tasks.some(t => t.checkpoint) ? '断点接力' : suggestion ? '调整建议' : preview.commandConsent ? (preview.commandConsent.status === 'approved' ? '检查命令已允许' : '等待确认检查命令') : preview.phase === 'INTERRUPTED' ? '上次执行中断' : '恢复核对'}</h3>
          {tasks.length > 0 && <p>{tasks.length} 项任务中，{counts.join('，')}</p>}
        </div>
        <button type="button" disabled={loading || !!pending} onClick={() => void refresh()}
          className="flex items-center gap-1 shrink-0 hover:text-ao-primary disabled:opacity-60">
          <RefreshCw className={`w-2.5 h-2.5 ${loading ? 'animate-spin' : ''}`} />{loading ? '核对中' : '重新核对'}
        </button>
      </header>
      {decision?.action !== 'resume' && <RelaySummary tasks={tasks} />}
      {preview.commandConsent && <CommandConsentSummary consent={preview.commandConsent} />}
      {preview.reason !== suggestion?.reason && <p className="whitespace-pre-line">{preview.reason}</p>}
      <details>
        <summary className="cursor-pointer w-fit text-ao-primary">核对详情与文件 · {preview.runId} · 修订 {preview.revision}</summary>
        <div>工作区 <code className="select-text">{preview.workspace}</code></div>
        {preview.expectedSha && <div>{preview.candidateBranch || '核对基线'} · <code className="select-text">{preview.expectedSha}</code></div>}
        <ul className="divide-y divide-ao-hairline">{tasks.map(task => <TaskEvidence key={task.id} task={task} name={called(task.id)} />)}</ul>
      </details>
      {suggestion && (
        <section className="rounded-lg bg-ao-subtle p-2">
          <p className="text-ao-primary">{{ exit: '选择接手人', offline: '核对成员状态', dependency: '检查前置交付', evidence: '补充验收证据' }[suggestion.kind]} · {suggestion.reason}</p>
          {suggestion.taskId && suggestion.kind === 'exit' && <p>本次可改派：{called(suggestion.taskId)}</p>}
          <p>受影响任务 {suggestion.affected.map(called).join('、') || '待核对'} · 保留成果 {suggestion.preserved.map(called).join('、') || '暂无'}</p>
          {actions.includes('reassign') && suggestion.alternatives.length > 0 && (
            <select aria-label="选择改派成员" value={member} onChange={event => { setMember(event.target.value); closeDecision(); }}
              disabled={disabled} className="mt-2 max-w-full min-h-6 bg-ao-surface border border-ao-hairline rounded-md p-1">
              <option value="">选择改派成员</option>
              {suggestion.alternatives.map(a => <option key={a.id} value={a.id}>{alternativeLabel(a, nameOf(a.id))}{a.routes[0] && ` · ${modelText(a.routes[0])}`}</option>)}
            </select>
          )}
          <PositionRefusals heading="被职位挡住，不能接手" reasons={suggestion.refused?.map(r => r.message)} />
        </section>
      )}
      {pending === preview && decision?.action !== 'overwrite' && !keepPublishOpen ? <p role="status">正在提交确认…</p> : decision?.action === 'overwrite' && decision.preview.runId === preview.runId && preview.actions.includes('overwrite') ? (
        <RecoveryConfirmation preview={preview} action="overwrite" disabled={disabled} onCancel={closeDecision} />
      ) : keepPublishOpen ? (
        <RecoveryConfirmation preview={preview} action="publish" disabled={disabled} onCancel={closeDecision} />
      ) : decision?.preview === preview ? (
        <RecoveryConfirmation {...decision} disabled={disabled} onCancel={closeDecision} />
      ) : actions.length > 0 ? (
        <div className="flex flex-wrap gap-2">
          {member && actions.includes('resume') && <p className="w-full">请先确认改派，或清空选择后由原成员重试。</p>}
          {actions.map(action => (
            <button key={action} ref={action === 'resume' ? resume : undefined} type="button" className={(action === 'resume' && !preview.continues) || action === 'publish' ? primary : button}
              disabled={disabled || (action === 'resume' && !!member) || (action === 'reassign' && !suggestion?.alternatives.some(a => a.id === member))}
              onClick={() => { setPublishGuarded(action === 'publish' && Boolean(preview.positionNotice?.length)); setDecision({ preview, action, agentId: action === 'reassign' ? member : undefined }); }}>
              {action === 'resume' && reviewOnly ? '仅重新验收' : actionText(preview, action)}
            </button>
          ))}
        </div>
      ) : <p>仅供查看</p>}
      {connected && actions.length > 0 && <KernelGate version={version} />}
    </article>
  );
}

export function RecoveryPanel({ flow = false, runId }: { flow?: boolean; runId?: string }) {
  const snapshots = useOfficeStore(s => s.recoveries);
  const error = useOfficeStore(s => s.recoveryError);
  const errorCode = useOfficeStore(s => s.recoveryErrorCode);
  const refresh = useOfficeStore(s => s.refreshRecoveries);
  const askedAgain = useOfficeStore(s => s.recoveryAskedAgain);
  const told = useRef<HTMLDivElement>(null);
  // The button that was pressed is gone. Who went on to something else is left there.
  useEffect(() => {
    if (askedAgain && document.activeElement === document.body) focusOrPlace(told.current);
  }, [askedAgain]);
  const items = snapshots.filter(item => !runId || runId === 'all' || item.runId === runId);
  const deliveries = useOfficeStore(s => s.deliveries).filter(d => !runId || runId === 'all' || d.runId === runId);
  // Before the first answer an empty list is not「没有」. Later checks, one per burst of events, say nothing here.
  const checking = useOfficeStore(s => s.recoveryLoading && !s.recoveriesKnown) && !error;
  if (!deliveries.length && !items.length && !error && !checking) return null;
  const content = (
    <div className="space-y-2" {...oneClickPerBurst}>
      {error && (
        <div ref={told} role="alert" data-focus-place className="bg-ao-surface rounded-md p-2 text-ao-body text-ao-primary break-words">
          {errorCode === 'ORG_ASSIGNMENT_REFUSED' ? (
            <div className="space-y-1">
              <PositionRefusals heading="被职位限制拒绝" reasons={[error]} />
              <button className={button} type="button" onClick={() => void refresh()}>重新核对</button>
            </div>
          ) : errorCode === 'ORG_UNREADABLE' || errorCode === 'ORG_NOT_READ' ? (
            <div className="space-y-1">
              <div className="flex items-start gap-1.5">
                <AlertCircle className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
                <div className="min-w-0 space-y-0.5">
                  <p className="font-medium">{error}</p>
                  <p className="text-ao-secondary">{ERROR_COPY[errorCode].hint}</p>
                </div>
              </div>
              <button className={button} type="button" onClick={() => void refresh()}>重新核对</button>
            </div>
          ) : (
            <>恢复核对提示 · {error} <button className={button} type="button" onClick={() => void refresh()}>重新核对</button></>
          )}
        </div>
      )}
      {checking && <p role="status" data-testid="recovery-checking" className="p-2 text-ao-body text-ao-secondary">正在核对有没有没做完的任务和交付回执…</p>}
      <DeliveryBoard rows={deliveries} />
      {items.map(item => <RecoveryCard key={`${item.sessionId}:${item.runId}:${item.revision}`} preview={item} />)}
    </div>
  );
  if (!flow) return content;
  return (
    <details className="absolute top-12 right-11 z-10 max-w-[calc(100%-4rem)] max-h-[calc(100%-6rem)] overflow-auto rounded-lg shadow-ao-card open:w-[460px] bg-ao-surface border border-ao-hairline">
      <summary className="cursor-pointer px-2 py-1 text-ao-body text-ao-primary">交付回执 · {deliveries.length || items.length || (checking ? '正在核对' : '异常')}</summary>
      {content}
    </details>
  );
}
