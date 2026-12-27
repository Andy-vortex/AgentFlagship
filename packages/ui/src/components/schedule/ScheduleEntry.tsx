import React, { useEffect, useId, useState } from 'react';
import { CalendarClock } from 'lucide-react';
import { unreadCount, useScheduleStore } from '../../schedule/store';
import { useOfficeStore } from '../../store/useOfficeStore';
import { Dialog } from '../Dialog';
import { SchedulePanel, type OpenForm } from './SchedulePanel';

/**
 * The button in the conversation's header, with how many runs did not work and were not looked at, and the panel it opens.
 * Reads the tasks when the conversation changes, after every reconnect (events are not replayed) and when the supervisor
 * changes (the yes to the cost was about the one before).
 */
export const ScheduleEntry: React.FC = () => {
  const sessionId = useOfficeStore((s) => s.activeSession?.id);
  const supervisorId = useOfficeStore((s) => s.activeSession?.supervisorAgentId);
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');
  const load = useScheduleStore((s) => s.load);
  const unread = useScheduleStore((s) => (s.sessionId === sessionId ? unreadCount(s) : 0));
  const [open, setOpen] = useState(false);
  const [form, setForm] = useState<OpenForm | null>(null);
  const titleId = useId();
  useEffect(() => {
    if (sessionId && connected) void load(sessionId);
  }, [sessionId, supervisorId, connected, load]);
  if (!sessionId) return null;
  const show = () => {
    setOpen(true);
    const { sessionId: held, status } = useScheduleStore.getState();
    if (held !== sessionId || status === 'idle' || status === 'error') void load(sessionId);
  };
  const name = unread ? `定时任务，有 ${unread} 条没看过的跳过或失败` : '定时任务';
  return (
    <>
      <button
        type="button"
        data-testid="schedule-entry"
        aria-label={name}
        title={name}
        aria-haspopup="dialog"
        onClick={show}
        className="relative h-8 w-8 rounded-lg flex items-center justify-center shrink-0 text-ao-secondary hover:text-ao-primary ao-btn-quiet cursor-pointer"
      >
        <CalendarClock className="w-4 h-4" aria-hidden="true" />
        {unread > 0 && (
          <span data-testid="schedule-unread" aria-hidden="true" className="absolute top-0 right-0 min-w-4 h-4 px-1 rounded-full bg-red-600 text-white text-ao-caption leading-4 font-semibold text-center">
            {unread > 9 ? '9+' : unread}
          </span>
        )}
      </button>
      <Dialog
        open={open}
        onClose={() => setOpen(false)}
        labelledBy={titleId}
        placement="right"
        as="aside"
        portal
        testId="schedule-panel"
        className="h-full w-full max-w-[500px] bg-ao-surface border-l border-ao-hairline shadow-ao-drawer flex flex-col"
      >
        <SchedulePanel titleId={titleId} form={form} onForm={setForm} onClose={() => setOpen(false)} />
      </Dialog>
    </>
  );
};
