import React, { useEffect, useId, useRef, useState } from 'react';
import { ChevronDown, CircleAlert, CirclePause, CirclePlay, Plus, RefreshCw, X } from 'lucide-react';
import type { ScheduleRunView, ScheduleView } from '@agent-office/shared';
import { SCHEDULE_LIMITS } from '@agent-office/shared/schedule';
import { unreadRuns } from '../../schedule/runs.ts';
import { useScheduleStore } from '../../schedule/store';
import { useOfficeStore } from '../../store/useOfficeStore';
import { useSharedSecondClock } from '../../utils/useSharedClock';
import { FormFailure } from '../FormFailure';
import { focusOrPlace } from '../disabledFocus.ts';
import { KernelGate, useKernelVersion } from '../OtherKernel';
import { oneClickPerBurst } from '../oneClick';
import { useRefusal } from '../useRefusal';
import { ScheduleConfirm, type Question } from './ScheduleConfirm';
import { ScheduleForm } from './ScheduleForm';
import { RunLine, ScheduleRuns } from './ScheduleRuns';
import { draftOf, newDraft, type ScheduleDraft } from './scheduleDraft.ts';
import { LIMITS_TEXT, RULES, STANDING, missedText, nextText, shiftedText, specText, standingOf, type Conversation } from './scheduleText.ts';
import { useConversation } from './useConversation.ts';
import { useSupervisor } from './useSupervisor.ts';

/** A form that is open: for which conversation, the task as it was then (null: a new one), and what is written. */
export interface OpenForm {
  sessionId: string;
  task: ScheduleView | null;
  draft: ScheduleDraft;
}

const small = 'h-7 px-2 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer disabled:cursor-not-allowed disabled:opacity-50';

/** The scheduled tasks of the conversation on screen: the list, or the form in its place. */
export const SchedulePanel: React.FC<{ titleId: string; form: OpenForm | null; onForm: (form: OpenForm | null) => void; onClose: () => void }> = ({ titleId, form, onForm, onClose }) => {
  const session = useOfficeStore((s) => s.activeSession);
  const { sessionId, status, error, schedules, load } = useScheduleStore();
  const supervisor = useSupervisor();
  const conversation = useConversation();
  const version = useKernelVersion();
  const now = useSharedSecondClock(true);
  const [question, setQuestion] = useState<{ what: Question; id: string } | null>(null);
  const gateId = useId();
  const place = useRef<HTMLDivElement>(null);
  // The list and the form take each other's place, and what was pressed goes with it: the focus follows, into the form
  // or back to the button that opened it. When the panel itself opens, the dialog does that.
  const written = form && form.sessionId === session?.id ? form.task?.id ?? 'new' : null;
  const before = useRef(written);
  useEffect(() => {
    const left = before.current;
    if (left === written) return;
    before.current = written;
    const page = place.current;
    focusOrPlace((written ? page?.querySelector<HTMLElement>('[data-autofocus]')
      : left === 'new' ? page?.querySelector<HTMLElement>('[data-testid="schedule-new"]')
        : page?.querySelector(`[data-schedule-id="${left}"]`)?.querySelector<HTMLElement>('[data-testid="schedule-edit"]')) ?? page);
  }, [written]);
  if (!session) return null;
  const { approval } = conversation;
  const mine = sessionId === session.id;
  const tasks = mine ? schedules : [];
  const known = mine && (status === 'ready' || tasks.length > 0);
  const full = tasks.length >= SCHEDULE_LIMITS.perSession;
  const editing = form?.sessionId === session.id ? form : null;
  const asked = tasks.find((t) => t.id === question?.id) ?? null;
  const answer = async () => {
    const { remove, update } = useScheduleStore.getState();
    if (!question) return;
    if (question.what === 'delete') await remove(question.id);
    else await update(question.id, question.what === 'disable' ? { enabled: false } : { enabled: true, costAck: true });
  };

  return (
    <>
      <header className="shrink-0 px-5 py-3 flex items-start gap-3 border-b border-ao-hairline">
        <div className="min-w-0 flex-1">
          <h2 id={titleId} className="text-ao-heading font-semibold text-ao-primary">{editing ? (editing.task ? '编辑定时任务' : '新建定时任务') : '定时任务'}</h2>
          <p className="text-ao-caption text-ao-secondary truncate">对话「{session.title || '未命名对话'}」</p>
        </div>
        <button type="button" aria-label="关闭定时任务" title="关闭" onClick={onClose} className="h-7 w-7 rounded-md flex items-center justify-center text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer">
          <X className="w-4 h-4" aria-hidden="true" />
        </button>
      </header>

      <div ref={place} data-focus-place tabIndex={-1} role="group" aria-labelledby={titleId} {...oneClickPerBurst} className="min-h-0 flex-1 overflow-y-auto px-5 py-4 space-y-4 outline-none">
        <KernelGate id={gateId} version={version} />
        {!approval && (
          <p data-testid="schedule-approval-off" className="flex items-start gap-2 rounded-lg border border-amber-500/60 bg-amber-500/10 px-3 py-2 text-ao-body text-ao-primary">
            <CircleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />{STANDING.approval_off.note}
          </p>
        )}
        {!editing && tasks.some((task) => standingOf(task, conversation) === 'plan') && (
          <p data-testid="schedule-plan-waits" className="flex items-start gap-2 rounded-lg border border-amber-500/60 bg-amber-500/10 px-3 py-2 text-ao-body text-ao-primary">
            <CircleAlert className="mt-0.5 w-4 h-4 shrink-0" aria-hidden="true" />{STANDING.plan.note}
          </p>
        )}
        {editing ? (
          <ScheduleForm key={editing.task?.id ?? 'new'} task={editing.task} sessionId={session.id} draft={editing.draft} supervisor={supervisor}
            onChange={(draft) => onForm({ ...editing, draft })} onDone={() => onForm(null)} />
        ) : (
          <>
            {mine && status === 'error' && error && (
              <FormFailure testId="schedule-load-failed" headline={error.headline} hint={tasks.length ? `下面是之前读到的，可能已经变了。${error.hint}` : error.hint} detail={error}>
                <button type="button" onClick={() => void load(session.id)} className={`${small} inline-flex items-center gap-1`}><RefreshCw className="w-3.5 h-3.5" aria-hidden="true" />重新读取</button>
              </FormFailure>
            )}
            {!known && (!mine || status !== 'error') && <p role="status" className="text-ao-body text-ao-secondary">正在读取定时任务…</p>}
            {known && tasks.length === 0 && <p data-testid="schedule-empty" className="text-ao-body text-ao-secondary">这段对话还没有定时任务。写一句话、选好时间，到点就会发到这里。</p>}
            {tasks.length > 0 && (
              <ul className="space-y-3">
                {tasks.map((task) => (
                  <li key={task.id}>
                    <TaskCard task={task} conversation={conversation} now={now} usable={version === 'same'} gateId={gateId}
                      onEdit={() => onForm({ sessionId: session.id, task, draft: draftOf(task) })} onAsk={(what) => setQuestion({ what, id: task.id })} />
                  </li>
                ))}
              </ul>
            )}
            {known && (
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
                <button type="button" data-testid="schedule-new" disabled={full || version !== 'same'} onClick={() => onForm({ sessionId: session.id, task: null, draft: newDraft() })}
                  className="h-8 px-3 rounded-lg flex items-center gap-1 text-ao-body font-medium ao-btn-primary cursor-pointer disabled:cursor-not-allowed">
                  <Plus className="w-3.5 h-3.5" aria-hidden="true" />新建定时任务
                </button>
                {full && <span className="text-ao-body text-ao-primary">这段对话已经有 {tasks.length} 个，到上限了。删掉一个不用的再新建。</span>}
              </div>
            )}
            <section aria-label="定时任务的规矩" data-testid="schedule-rules" className="rounded-lg border border-ao-hairline bg-ao-subtle px-3 py-2">
              <h3 className="text-ao-body font-medium text-ao-primary">定时任务会怎么运行</h3>
              <ul className="mt-1 pl-4 list-disc space-y-0.5 text-ao-body text-ao-secondary">
                {RULES.map((rule) => <li key={rule}>{rule}</li>)}
                <li>{LIMITS_TEXT}</li>
              </ul>
            </section>
          </>
        )}
      </div>
      <ScheduleConfirm question={question?.what ?? null} task={asked} supervisor={supervisor} onClose={() => setQuestion(null)} onYes={answer} />
    </>
  );
};

const TaskCard: React.FC<{
  task: ScheduleView; conversation: Conversation; now: number; usable: boolean; gateId: string;
  onEdit: () => void; onAsk: (what: Question) => void;
}> = ({ task, conversation, now, usable, gateId, onEdit, onAsk }) => {
  const { approval } = conversation;
  const runs = useScheduleStore((s) => s.runs[task.id]?.runs);
  const seen = useScheduleStore((s) => s.seen[task.id]);
  const unread = unreadRuns(runs ?? [], seen).length;
  // Opened with something the user has not seen: it stands there without another click.
  const [open, setOpen] = useState(unread > 0);
  const [busy, setBusy] = useState<'run' | 'enable' | null>(null);
  const [told, setTold] = useState<ScheduleRunView | null>(null);
  const { attempt, refusal, clear } = useRefusal();
  const nameId = useId();
  const runsId = useId();
  const standing = standingOf(task, conversation);
  const { word, note } = STANDING[standing];
  const shifted = shiftedText(task);
  const Sign = standing === 'on' ? CirclePlay : standing === 'off' ? CirclePause : CircleAlert;
  const off = { disabled: !usable || busy !== null, 'aria-describedby': usable ? undefined : gateId };

  const runNow = async () => {
    setBusy('run');
    setTold(null);
    await attempt('run', 'runSchedule', async () => {
      const run = await useScheduleStore.getState().run(task.id);
      setTold(run);
      // It stands right here: the history has nothing new to tell about it.
      useScheduleStore.getState().look(task.id);
    });
    setBusy(null);
  };
  const enable = async () => {
    // The yes to the cost does not hold any more: switched on, it would only skip.
    if (task.costAckAt === null) return onAsk('cost');
    setBusy('enable');
    await attempt('enable', 'enableSchedule', () => useScheduleStore.getState().update(task.id, { enabled: true }));
    setBusy(null);
  };

  return (
    <article data-testid="schedule-card" data-schedule-id={task.id} data-standing={standing} aria-labelledby={nameId} className="rounded-xl border border-ao-strong bg-ao-surface px-4 py-3">
      <div className="flex items-start gap-2">
        <h3 id={nameId} className="min-w-0 flex-1 text-ao-title font-semibold text-ao-primary break-words">{task.name}</h3>
        <span data-testid="schedule-standing" className={`shrink-0 h-6 px-2 rounded-md border inline-flex items-center gap-1 text-ao-caption text-ao-primary ${standing === 'off' ? 'border-dashed border-ao-strong' : 'border-ao-strong'}`}>
          <Sign className="w-3.5 h-3.5" aria-hidden="true" />{word}
        </span>
      </div>
      <p className="mt-1 text-ao-body text-ao-primary">{specText(task.spec)}</p>
      <p data-testid="schedule-next" className="text-ao-body text-ao-secondary">{nextText(task, standing, now, conversation.working)}</p>
      {shifted && <p data-testid="schedule-shifted" className="text-ao-caption text-ao-secondary">{shifted}</p>}
      <p className="text-ao-caption text-ao-secondary">{missedText(task)}</p>
      <p className="mt-2 pl-2 border-l-2 border-ao-strong text-ao-body text-ao-secondary whitespace-pre-wrap break-words line-clamp-3" title={task.content}>{task.content}</p>
      {note && standing === 'cost' && (
        <div data-testid="schedule-cost-again" className="mt-2 rounded-lg border border-amber-500/60 bg-amber-500/10 px-3 py-2 space-y-1">
          <p className="flex items-start gap-1.5 text-ao-body text-ao-primary"><CircleAlert className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />{note}</p>
          <button type="button" data-testid="schedule-cost-confirm" {...off} onClick={() => onAsk('cost')} className={small}>重新确认费用</button>
        </div>
      )}

      <div className="mt-3 flex flex-wrap items-center gap-2">
        {task.enabled
          ? <button type="button" data-testid="schedule-disable" {...off} onClick={() => onAsk('disable')} className={small}>停用</button>
          : <button type="button" data-testid="schedule-enable" {...off} onClick={() => void enable()} className={small}>{busy === 'enable' ? '正在启用…' : '启用'}</button>}
        <button type="button" data-testid="schedule-edit" {...off} onClick={onEdit} className={small}>编辑</button>
        <button type="button" data-testid="schedule-run-now" title="现在就发一次；和到点一样会调用模型，可能不止一次" {...off} onClick={() => void runNow()} className={small}>{busy === 'run' ? '正在发送…' : '立即运行'}</button>
        <button type="button" data-testid="schedule-delete" {...off} onClick={() => onAsk('delete')} className={small}>删除</button>
        <button type="button" data-testid="schedule-history" aria-expanded={open} aria-controls={open ? runsId : undefined} onClick={() => setOpen(!open)}
          className="ml-auto h-7 px-2 rounded-md flex items-center gap-1 text-ao-body text-ao-primary ao-btn-quiet cursor-pointer">
          运行记录
          {unread > 0 && !open && <span data-testid="schedule-card-unread" className="px-1.5 rounded-full bg-red-600 text-white text-ao-caption font-medium">{unread} 条没看过</span>}
          <ChevronDown className={`w-3.5 h-3.5 transition-transform duration-ao-fast ${open ? 'rotate-180' : ''}`} aria-hidden="true" />
        </button>
      </div>
      {refusal('enable', '任务还停用着。', 'mt-2')}
      {refusal('run', '', 'mt-2')}
      {told && (
        <div role="status" data-testid="schedule-told" className="mt-2 rounded-lg border border-ao-hairline bg-ao-subtle px-3 py-2 flex items-start gap-2">
          <div className="min-w-0 flex-1"><RunLine run={told} task={task} approval={approval} now={now} /></div>
          <button type="button" aria-label="收起这次的结果" onClick={() => { setTold(null); clear(); }} className="h-6 w-6 shrink-0 rounded-md flex items-center justify-center text-ao-secondary ao-btn-quiet cursor-pointer"><X className="w-3.5 h-3.5" aria-hidden="true" /></button>
        </div>
      )}
      {open && <ScheduleRuns id={runsId} task={task} approval={approval} now={now} />}
    </article>
  );
};
