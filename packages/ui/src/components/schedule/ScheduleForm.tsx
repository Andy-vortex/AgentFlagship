import React, { useEffect, useId, useRef, useState } from 'react';
import { CircleAlert } from 'lucide-react';
import type { ScheduleKind, ScheduleView } from '@agent-office/shared';
import { SCHEDULE_LIMITS, type ScheduleEveryHoursStep } from '@agent-office/shared/schedule';
import { KernelError, describeFailure, unansweredHeadline, type UiError } from '../../api/errors.ts';
import { useScheduleStore } from '../../schedule/store';
import { FormFailure } from '../FormFailure';
import { createBody, draftProblems, needsAck, updateBody, type DraftField, type ScheduleDraft } from './scheduleDraft.ts';
import { COST_YES, STEPS, WEEKDAYS, costText } from './scheduleText.ts';
import type { Supervisor } from './useSupervisor.ts';

const KINDS: ReadonlyArray<[ScheduleKind, string]> = [['daily', '每天'], ['weekdays', '周一到周五'], ['weekly', '每周几'], ['every_hours', '每几小时']];
const FIELDS: readonly DraftField[] = ['name', 'content', 'spec', 'graceMinutes', 'costAck'];
const input = 'rounded-md bg-ao-canvas border border-ao-strong text-ao-body text-ao-primary';
const label = 'block text-ao-body font-medium text-ao-primary';

/** A refusal about one part of the form, else about the whole. */
const fieldOf = (err: unknown): DraftField | null => {
  if (!(err instanceof KernelError)) return null;
  if (err.code === 'SCHEDULE_CONTENT_REFUSED') return 'content';
  return FIELDS.find((f) => f === err.path) ?? null;
};

const Problem: React.FC<{ id: string; text?: string }> = ({ id, text }) => (text ? (
  <p id={id} data-testid="schedule-problem" className="mt-1 flex items-start gap-1 text-ao-body text-red-700 dark:text-red-300">
    <CircleAlert className="mt-0.5 w-3.5 h-3.5 shrink-0" aria-hidden="true" />
    <span className="min-w-0 break-words">{text}</span>
  </p>
) : null);

/** New task and edit. The draft is kept by the panel, so closing it by accident loses nothing. */
export const ScheduleForm: React.FC<{
  task: ScheduleView | null;
  sessionId: string;
  draft: ScheduleDraft;
  supervisor: Supervisor;
  onChange: (draft: ScheduleDraft) => void;
  /** `saved`: the task as it is now; null when nothing was saved. */
  onDone: (saved: ScheduleView | null) => void;
}> = ({ task: opened, sessionId, draft, supervisor, onChange, onDone }) => {
  const id = useId();
  const form = useRef<HTMLFormElement>(null);
  // What was changed is measured against the task as it was opened. Whether the yes to the cost holds is not: another
  // supervisor since then took it back (the service says so in what is read again).
  const held = useScheduleStore((s) => s.schedules.find((x) => x.id === opened?.id)?.costAckAt);
  const task = opened && held !== undefined ? { ...opened, costAckAt: held } : opened;
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<{ error: UiError; field: DraftField | null; n: number } | null>(null);
  const problems = draftProblems(draft, task, supervisor.id);
  const asksCost = needsAck(draft, task);
  const set = (part: Partial<ScheduleDraft>) => { onChange({ ...draft, ...part }); setRefused(null); };
  const said = (field: DraftField) => (tried ? problems[field] : undefined);
  const wrong = (field: DraftField) => (said(field) || refused?.field === field ? { 'aria-invalid': true, 'aria-describedby': `${id}-${field}-problem` } : {});
  const goTo = (field: DraftField) => form.current?.querySelector<HTMLElement>(`[data-field="${field}"]`)?.focus();
  // The place that was refused, once it can be written in again.
  useEffect(() => { if (refused?.field) form.current?.querySelector<HTMLElement>(`[data-field="${refused.field}"]`)?.focus(); }, [refused]);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy) return;
    setTried(true);
    setRefused(null);
    const first = FIELDS.find((f) => problems[f]);
    if (first) return goTo(first);
    setBusy(true);
    const store = useScheduleStore.getState();
    try {
      onDone(task ? await store.update(task.id, updateBody(draft, task, supervisor.id)) : await store.create(sessionId, createBody(draft, supervisor.id)));
    } catch (err) {
      setRefused((last) => ({ error: describeFailure('saveSchedule', err), field: fieldOf(err), n: (last?.n ?? 0) + 1 }));
      setBusy(false);
      // Perhaps it was saved all the same: the list shows it then.
      void store.load(sessionId);
    }
  };

  const unsure = refused?.error.unsure;
  return (
    <form ref={form} onSubmit={(e) => void submit(e)} noValidate data-testid="schedule-form" aria-label={task ? '编辑定时任务' : '新建定时任务'} className="space-y-4">
      <div>
        <label htmlFor={`${id}-name`} className={label}>名字</label>
        <input id={`${id}-name`} data-field="name" data-autofocus="" type="text" value={draft.name} onChange={(e) => set({ name: e.target.value })} {...wrong('name')}
          placeholder="比如：早会汇总" className={`mt-1 w-full h-8 px-2 ${input}`} />
        <Problem id={`${id}-name-problem`} text={said('name')} />
      </div>

      <div>
        <label htmlFor={`${id}-content`} className={label}>到点发到对话里的话</label>
        <textarea id={`${id}-content`} data-field="content" rows={4} value={draft.content} onChange={(e) => set({ content: e.target.value })} {...wrong('content')}
          placeholder="说清要做什么。比如：汇总昨天的进展，列出今天先处理的三件事。" className={`mt-1 w-full p-2 resize-y ${input}`} />
        <p className="text-ao-caption text-ao-secondary">不能 @ 成员，也不能写“确认方案”。最多 {SCHEDULE_LIMITS.contentMaxChars} 个字。</p>
        <Problem id={`${id}-content-problem`} text={said('content')} />
      </div>

      <fieldset>
        <legend className={label}>什么时候</legend>
        <div className="mt-1 flex flex-wrap gap-x-4 gap-y-1">
          {KINDS.map(([kind, name]) => (
            <label key={kind} className="flex items-center gap-1.5 text-ao-body text-ao-primary cursor-pointer">
              <input type="radio" name={`${id}-kind`} data-testid={`schedule-kind-${kind}`} checked={draft.kind === kind} onChange={() => set({ kind })} className="cursor-pointer" />{name}
            </label>
          ))}
        </div>
        {draft.kind === 'weekly' && (
          <div role="group" aria-label="星期几" className="mt-2 flex flex-wrap gap-x-3 gap-y-1">
            {WEEKDAYS.map(({ day, name }) => (
              <label key={day} className="flex items-center gap-1 text-ao-body text-ao-primary cursor-pointer">
                <input type="checkbox" data-testid={`schedule-day-${day}`} checked={draft.days.includes(day)} onChange={(e) => set({ days: e.target.checked ? [...draft.days, day] : draft.days.filter((d) => d !== day) })} className="cursor-pointer" />{name}
              </label>
            ))}
          </div>
        )}
        <div className="mt-2 flex flex-wrap items-center gap-2 text-ao-body text-ao-primary">
          {draft.kind === 'every_hours' ? (
            <>
              <span>每</span>
              <select aria-label="每几小时" value={draft.n} onChange={(e) => set({ n: Number(e.target.value) as ScheduleEveryHoursStep })} className={`h-8 px-1 ${input}`}>
                {STEPS.map((n) => <option key={n} value={n}>{n}</option>)}
              </select>
              <span>小时一次（从 0 点算起），整点后第</span>
              <input data-field="spec" aria-label="整点后第几分钟" type="text" inputMode="numeric" value={draft.minute} onChange={(e) => set({ minute: e.target.value })} {...wrong('spec')} className={`w-12 h-8 px-2 ${input}`} />
              <span>分钟</span>
            </>
          ) : (
            <input data-field="spec" aria-label="几点几分" type="time" value={draft.time} onChange={(e) => set({ time: e.target.value })} {...wrong('spec')} className={`h-8 px-2 ${input}`} />
          )}
        </div>
        <p className="mt-1 text-ao-caption text-ao-secondary">按这台电脑的时钟和时区；为了错开，到点后几分钟内才发出。不看节假日。</p>
        <Problem id={`${id}-spec-problem`} text={said('spec')} />
      </fieldset>

      <fieldset>
        <legend className={label}>应用没打开或电脑在睡眠，错过了怎么办</legend>
        <div className="mt-1 space-y-1">
          <label className="flex items-center gap-1.5 text-ao-body text-ao-primary cursor-pointer">
            <input type="radio" name={`${id}-missed`} data-testid="schedule-missed-skip" checked={!draft.makeUp} onChange={() => set({ makeUp: false })} className="cursor-pointer" />不补，等下一次
          </label>
          <label className="flex items-center gap-1.5 text-ao-body text-ao-primary cursor-pointer">
            <input type="radio" name={`${id}-missed`} data-testid="schedule-missed-latest" checked={draft.makeUp} onChange={() => set({ makeUp: true })} className="cursor-pointer" />只补最近一次
          </label>
        </div>
        {draft.makeUp && (
          <div className="mt-2 flex items-center gap-2 text-ao-body text-ao-primary">
            <span>最多晚</span>
            <input data-field="graceMinutes" aria-label="最多晚几分钟" type="text" inputMode="numeric" value={draft.grace} onChange={(e) => set({ grace: e.target.value })} {...wrong('graceMinutes')} className={`w-16 h-8 px-2 ${input}`} />
            <span>分钟，再晚就不补了</span>
          </div>
        )}
        <Problem id={`${id}-graceMinutes-problem`} text={said('graceMinutes')} />
      </fieldset>

      <div data-testid="schedule-cost" className="rounded-lg border border-ao-hairline bg-ao-subtle px-3 py-2 space-y-1">
        <p className="text-ao-body text-ao-primary">{costText(supervisor.agent, supervisor.name)}</p>
        <p className="text-ao-caption text-ao-secondary">方案每次都等你亲自确认，确认之后成员才动手。</p>
        {asksCost ? (
          <label className="flex items-start gap-2 text-ao-body text-ao-primary cursor-pointer">
            <input type="checkbox" data-field="costAck" data-testid="schedule-cost-ack" checked={draft.ackFor === supervisor.id} onChange={(e) => set({ ackFor: e.target.checked ? supervisor.id : null })} {...wrong('costAck')} className="mt-0.5 cursor-pointer" />
            <span>{COST_YES}</span>
          </label>
        ) : <p className="text-ao-caption text-ao-secondary">你已经确认过费用；改内容或时间要重新确认。</p>}
        <Problem id={`${id}-costAck-problem`} text={said('costAck')} />
      </div>

      {refused && (
        <div id={refused.field ? `${id}-${refused.field}-problem` : undefined}>
          <FormFailure key={refused.n} testId="schedule-form-failed" detail={refused.error}
            headline={unsure ? unansweredHeadline(refused.error) : refused.error.headline}
            hint={unsure ? '可能已经保存了。先返回列表看一眼，再决定要不要再存一次。' : `你填的内容还在。${refused.error.hint}`} />
        </div>
      )}
      <div className="flex justify-end gap-2">
        <button type="button" data-testid="schedule-form-cancel" onClick={() => onDone(null)} className="h-8 px-3 rounded-lg text-ao-body text-ao-primary ao-btn cursor-pointer">放弃，返回列表</button>
        <button type="submit" data-testid="schedule-form-save" disabled={busy} className="h-8 px-3 rounded-lg text-ao-body font-medium ao-btn-primary cursor-pointer disabled:cursor-not-allowed">
          {busy ? '正在保存…' : task ? '保存' : '新建并启用'}
        </button>
      </div>
    </form>
  );
};
