import React, { useCallback, useId, useState } from 'react';
import { CirclePause, CirclePlay, Play, X } from 'lucide-react';
import type { ChatMessage, PlanPayload } from '@agent-office/shared';
import { useOfficeStore } from '../../store/useOfficeStore';
import { GUARD_COOLING_CLASS, GuardLabel } from '../GuardLabel';
import { MemberMessage } from '../MemberMessage';
import { KernelGate, useKernelVersion } from '../OtherKernel';
import { oneClickPerBurst } from '../oneClick';
import { agreesTo, useGuardCooling, whyNot } from '../pressOrigin.ts';
import { useSecondPress } from '../secondPress.ts';
import { ScheduledPlanMark } from './ScheduledMark';
import { useSupervisor } from './useSupervisor.ts';

/**
 * A sentence of a scheduled task that was not begun: nobody was called, as the supervisor cannot be held to reading while the user is
 * away (orchestrator/unattended.rs). The click is the user's yes in person. The button is never focused by itself and
 * stands in no form, so Enter does not reach it; heldKeys.ts stops a key that is held, oneClick.ts a double click.
 */
export const HeldTurnCard: React.FC<{ message: ChatMessage; plan: PlanPayload }> = ({ message, plan }) => {
  const approvePlan = useOfficeStore((s) => s.approvePlan);
  const cancelPlan = useOfficeStore((s) => s.cancelPlan);
  const version = useKernelVersion();
  // Who leads now: the click starts the sentence as if the user had typed it at this moment.
  const supervisor = useSupervisor();
  const [busy, setBusy] = useState(false);
  const [notTaken, setNotTaken] = useState('');
  const gateId = useId();
  const pending = plan.status === 'PENDING';
  const held = plan.heldTurn?.supervisorName || '带队的成员';
  const guardName = pending ? `held-turn-start ${plan.planId} ${plan.revisionCount}` : '';
  const cooling = useGuardCooling(guardName);
  const showing = pending ? JSON.stringify([plan.planId, plan.revisionCount, plan.originalGoal]) : '';
  const onChanged = useCallback(() => setNotTaken(''), []);
  const second = useSecondPress<string>(pending ? [showing] : [], onChanged);
  const press = async (what: () => Promise<unknown>) => {
    if (busy || version !== 'same') return;
    setBusy(true);
    try {
      await what();
    } finally {
      setBusy(false);
    }
  };
  const Sign = plan.status === 'APPROVED' ? CirclePlay : CirclePause;
  // 立即运行 is the user's own click: then nothing fell due.
  const manual = plan.heldTurn?.trigger === 'manual';
  const word = pending ? '没有自动开始，等你点' : plan.status === 'APPROVED' ? '你点了开始' : '没有开始，你收起了';
  return (
    <MemberMessage
      senderId={message.senderId}
      name={message.senderName || held}
      timestamp={message.timestamp}
      mouse={oneClickPerBurst}
      testId="held-turn"
      pendingPlan={pending}
      status={(
        <>
          <ScheduledPlanMark originMessageId={plan.originMessageId} />
          <span data-testid="held-turn-state" className="inline-flex items-center gap-1 text-ao-caption text-ao-primary">
            <Sign className="w-3 h-3" aria-hidden="true" />{word}
          </span>
        </>
      )}
    >
      <div className={`mt-1 rounded-2xl rounded-tl-md bg-ao-surface border px-4 py-3 space-y-2 text-ao-body text-ao-primary ${pending ? 'border-ao-strong' : 'border-ao-hairline'}`}>
        {pending && <p className="text-ao-title leading-relaxed">{manual ? '你点了“立即运行”，这句话还没有开始：' : '到点了，这句话还没有开始：'}</p>}
        <blockquote className="pl-2 border-l-2 border-ao-strong text-ao-secondary whitespace-pre-wrap [overflow-wrap:anywhere]">{plan.originalGoal}</blockquote>
        {pending && (
          <>
            <p>应用没法保证「{held}」只读不改，所以在你点“现在开始”之前没有调用它，什么都没有做。</p>
            <div role="group" aria-label="要不要开始这句话" aria-describedby={version !== 'same' ? gateId : undefined} data-focus-place tabIndex={-1}
              className="space-y-2 rounded-lg outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--ao-focus-ring)]">
              <p className="text-ao-secondary">点“现在开始”，就和你自己现在发这句话一样，由「{supervisor.name || held}」处理，会调用模型，可能产生费用。</p>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  data-testid="held-turn-start"
                  disabled={busy || version !== 'same'}
                  aria-disabled={busy || version !== 'same' || cooling || undefined}
                  {...agreesTo(
                    guardName,
                    (waited) => {
                      if (busy || version !== 'same') return false;
                      if (!waited || second.press(showing, showing, false, waited) !== 'agree') {
                        setNotTaken(whyNot('just-changed', '没有开始', '这句话的内容', '现在开始'));
                        return false;
                      }
                      setNotTaken('');
                      void press(() => approvePlan(plan.planId, message.id, undefined, plan.revisionCount));
                      return true;
                    },
                    (why) => setNotTaken(whyNot(why, '没有开始', '这句话的内容', '现在开始')),
                  )}
                  className={`h-8 px-4 rounded-lg ao-btn text-ao-body font-medium text-ao-primary flex items-center gap-1 disabled:opacity-50 cursor-pointer ${
                    cooling && !busy && version === 'same' ? GUARD_COOLING_CLASS : ''
                  }`}
                >
                  <Play className="w-3 h-3" aria-hidden="true" />
                  <GuardLabel label="现在开始" cooling={cooling && !busy && version === 'same'} />
                </button>
                <button type="button" data-testid="held-turn-drop" disabled={busy}
                  onClick={() => void press(() => cancelPlan(plan.planId, message.id))}
                  className="h-8 px-3 rounded-lg ao-btn-quiet text-ao-body text-ao-primary flex items-center gap-1 disabled:opacity-50 cursor-pointer">
                  <X className="w-3 h-3" aria-hidden="true" /><span>不用了</span>
                </button>
              </div>
              {notTaken && <p role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{notTaken}</p>}
              <KernelGate id={gateId} version={version} />
              <p className="text-ao-caption text-ao-secondary">这张卡没处理之前，这段对话后面到点的定时任务都会跳过。</p>
            </div>
          </>
        )}
      </div>
    </MemberMessage>
  );
};
