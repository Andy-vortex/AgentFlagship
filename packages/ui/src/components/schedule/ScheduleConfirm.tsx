import React, { useCallback, useId, useState } from 'react';
import type { ScheduleView } from '@agent-office/shared';
import type { ActionId } from '../../api/errors.ts';
import { Dialog } from '../Dialog';
import { GUARD_COOLING_CLASS, GuardLabel } from '../GuardLabel';
import { oneClickPerBurst } from '../oneClick.ts';
import { agreesTo, useGuardCooling, whyNot } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import { useRefusal } from '../useRefusal';
import { costText } from './scheduleText.ts';
import type { Supervisor } from './useSupervisor.ts';

/** `cost`: the user's yes to what each run costs, again; it also switches a task on that is off. */
export type Question = 'delete' | 'disable' | 'cost';

const WORDS: Record<Question, { title: (name: string) => string; yes: string; no: string; busy: string; action: ActionId; kept: string }> = {
  delete: { title: (n) => `删除定时任务「${n}」？`, yes: '删除', no: '先留着', busy: '正在删除…', action: 'deleteSchedule', kept: '任务还在。' },
  disable: { title: (n) => `停用定时任务「${n}」？`, yes: '停用', no: '先不停用', busy: '正在停用…', action: 'disableSchedule', kept: '任务还启用着。' },
  cost: { title: (n) => `确认「${n}」到点运行的费用？`, yes: '我知道，确认费用', no: '先不确认', busy: '正在保存…', action: 'enableSchedule', kept: '费用还没有确认。' },
};

interface ScheduleConfirmProps {
  question: Question | null;
  task: ScheduleView | null;
  supervisor: Supervisor;
  onClose: () => void;
  onYes: () => Promise<unknown>;
}

/** The question before a task is deleted, switched off, or let run at a cost again. The focus is on the button that changes nothing. */
export const ScheduleConfirm: React.FC<ScheduleConfirmProps> = ({ question, task, supervisor, onClose, onYes }) => {
  const titleId = useId();
  return (
    <Dialog
      open={!!question && !!task}
      onClose={onClose}
      labelledBy={titleId}
      portal
      layerClassName="z-[60]"
      testId="schedule-confirm"
      className="w-full max-w-[420px] bg-ao-surface rounded-2xl shadow-ao-modal p-5"
    >
      {question && task && (
        <>
          <h2 id={titleId} className="text-ao-heading font-semibold text-ao-primary break-words">{WORDS[question].title(task.name)}</h2>
          <ConfirmBody question={question} task={task} supervisor={supervisor} onClose={onClose} onYes={onYes} />
        </>
      )}
    </Dialog>
  );
};

/** Mounted with the dialog, so every opening starts afresh. */
const ConfirmBody: React.FC<ScheduleConfirmProps & { question: Question; task: ScheduleView }> = ({ question, task, supervisor, onClose, onYes }) => {
  const words = WORDS[question];
  const [busy, setBusy] = useState(false);
  const [notTaken, setNotTaken] = useState('');
  // The yes is about the supervisor that was named when the question was put.
  const [asked] = useState(supervisor.id);
  const changed = question === 'cost' && asked !== supervisor.id;
  const { attempt, refusal } = useRefusal();
  const guardName = `schedule-confirm ${question} ${task.id}`;
  const cooling = useGuardCooling(guardName);
  const showing = JSON.stringify([question, task.id, asked]);
  const onChanged = useCallback(() => setNotTaken(''), []);
  const second = useSecondPress<string>([showing], onChanged);
  const yes = async () => {
    if (busy || changed) return;
    setBusy(true);
    setNotTaken('');
    const done = await attempt(question, words.action, onYes);
    if (done) onClose();
    else setBusy(false);
  };
  const notDone = question === 'delete' ? '没有删除' : question === 'disable' ? '没有停用' : '没有确认';
  const scene = question === 'delete' ? 'delete' : 'allow';
  return (
    <div data-focus-place {...oneClickPerBurst}>
      <div className="mt-1 space-y-1 text-ao-body text-ao-secondary">
        {question === 'delete' && <p>以后不再运行，运行记录一起删掉，不能恢复。已经发到对话里的消息和方案都留着。</p>}
        {question === 'disable' && <p>停用后到点不会运行，随时可以再启用。已经发出去的那一次不受影响。</p>}
        {question === 'cost' && (
          <>
            <p>{costText(supervisor.agent, supervisor.name)}</p>
            <p>{task.enabled ? '确认后，到点就会照常发送。' : '确认后会同时启用这个任务。'}方案仍然每次都等你亲自确认。</p>
            {changed && <p role="alert" className="text-ao-primary">主控刚刚换了。请先关掉，看过现在的费用再确认。</p>}
          </>
        )}
      </div>
      {notTaken && <p role="alert" className="mt-2 text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
      {refusal(question, words.kept, 'mt-3')}
      <div className="mt-4 flex justify-end gap-2">
        <button type="button" data-autofocus="" data-testid="schedule-confirm-no" onClick={onClose} className="h-7 px-3 rounded-md text-ao-body text-ao-primary ao-btn cursor-pointer">{words.no}</button>
        <button
          type="button"
          data-testid="schedule-confirm-yes"
          disabled={busy || changed}
          aria-disabled={busy || changed || cooling || undefined}
          {...agreesTo(
            guardName,
            (waited) => {
              if (busy || changed) return false;
              if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
                setNotTaken(whyNot('just-changed', notDone, '确认内容', words.yes, scene));
                return false;
              }
              void yes();
              return true;
            },
            (why) => setNotTaken(whyNot(why, notDone, '确认内容', words.yes, scene)),
          )}
          className={`h-7 px-3 rounded-md text-ao-body font-medium ao-btn-primary border border-transparent cursor-pointer disabled:cursor-not-allowed ${
            cooling && !busy && !changed ? GUARD_COOLING_CLASS : ''
          }`}
        >
          {busy ? words.busy : <GuardLabel label={words.yes} cooling={cooling && !changed} />}
        </button>
      </div>
    </div>
  );
};
