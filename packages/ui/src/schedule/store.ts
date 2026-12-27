// The scheduled tasks of the conversation on screen, with their latest runs. Never optimistic: what stands here was
// said by the local service, in an answer or over the socket. Events are not replayed, so everything is read again
// after a reconnect (components/schedule/ScheduleEntry.tsx).
import { create } from 'zustand';
import type { ScheduleCreateRequest, ScheduleRunView, ScheduleServerEvent, ScheduleUpdateRequest, ScheduleView } from '@agent-office/shared';
import { apiClient } from '../api/client';
import { KernelError, describeFailure, type UiError } from '../api/errors';
import { isProblem, mergeRuns, seenKey, unreadRuns, type Seen } from './runs.ts';

export interface RunList {
  runs: ScheduleRunView[];
  /** Older rows are left, from here on. */
  nextCursor: string | null;
}

interface ScheduleState {
  /** The conversation all of this is about. */
  sessionId: string | null;
  status: 'idle' | 'loading' | 'ready' | 'error';
  /** Why the last reading failed. What was read before stays, and may be out of date. */
  error: UiError | null;
  schedules: ScheduleView[];
  runs: Readonly<Record<string, RunList>>;
  /** Per task: the rows that did not work and were looked at (`seenKey`). Kept in this browser only. */
  seen: Seen;
  load(sessionId: string): Promise<void>;
  loadOlder(scheduleId: string): Promise<void>;
  create(sessionId: string, body: ScheduleCreateRequest): Promise<ScheduleView>;
  update(id: string, body: ScheduleUpdateRequest): Promise<ScheduleView>;
  remove(id: string): Promise<void>;
  run(id: string): Promise<ScheduleRunView>;
  /** The user has these rows before them. */
  look(scheduleId: string): void;
  receive(event: ScheduleServerEvent): void;
}

const SEEN_KEY = 'ao-schedule-seen';
/** Tasks whose looked-at rows are remembered; the longest unchanged go first. */
const SEEN_TASKS = 100;

function readSeen(): Seen {
  try {
    const value = JSON.parse(localStorage.getItem(SEEN_KEY) ?? '{}') as unknown;
    if (!value || typeof value !== 'object' || Array.isArray(value)) return {};
    return Object.fromEntries(Object.entries(value).filter(([, keys]) => Array.isArray(keys) && keys.every((k) => typeof k === 'string')));
  } catch {
    return {};
  }
}

function keepSeen(seen: Seen): Seen {
  const kept = Object.fromEntries(Object.entries(seen).slice(-SEEN_TASKS));
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(kept));
  } catch {
    // No storage: the marks last as long as the page.
  }
  return kept;
}

const isGone = (err: unknown) => err instanceof KernelError && err.code === 'SCHEDULE_NOT_FOUND';

export const useScheduleStore = create<ScheduleState>((set, get) => {
  /** The latest reading; an older one that answers later is dropped. */
  let reading = 0;
  /** What the socket said while a reading was under way: it may be newer than the answer. */
  let meanwhile: ScheduleServerEvent[] | null = null;
  /** How often the socket told about a task: an answer that is older than such news is not used. */
  const told = new Map<string, number>();

  const drop = (id: string) => set((s) => {
    const { [id]: _runs, ...runs } = s.runs;
    const { [id]: marks, ...seen } = s.seen;
    return { schedules: s.schedules.filter((x) => x.id !== id), runs, seen: marks ? keepSeen(seen) : s.seen };
  });

  const put = (schedule: ScheduleView) => set((s) => {
    if (s.sessionId !== schedule.sessionId) return s;
    const known = s.schedules.some((x) => x.id === schedule.id);
    return {
      schedules: known ? s.schedules.map((x) => (x.id === schedule.id ? schedule : x)) : [...s.schedules, schedule],
      runs: s.runs[schedule.id] ? s.runs : { ...s.runs, [schedule.id]: { runs: [], nextCursor: null } },
    };
  });

  const putRun = (run: ScheduleRunView) => set((s) => {
    const list = s.runs[run.scheduleId];
    return list ? { runs: { ...s.runs, [run.scheduleId]: { ...list, runs: mergeRuns(list.runs, [run]) } } } : s;
  });

  const apply = (event: ScheduleServerEvent) => {
    if (event.type === 'SCHEDULE_RUN_ADDED') putRun(event.run);
    else if (event.schedule) put(event.schedule);
    else drop(event.scheduleId);
  };

  /** Asks for a change of `id`, and takes the answer over unless the socket has told of something since. */
  const changing = async <T>(id: string, ask: () => Promise<T>, take: (answer: T) => void): Promise<T> => {
    const before = told.get(id) ?? 0;
    const answer = await ask();
    if ((told.get(id) ?? 0) === before) take(answer);
    return answer;
  };

  return {
    sessionId: null,
    status: 'idle',
    error: null,
    schedules: [],
    runs: {},
    seen: readSeen(),

    async load(sessionId) {
      const mine = ++reading;
      meanwhile = [];
      set((s) => (s.sessionId === sessionId
        ? { status: s.status === 'ready' ? 'ready' : 'loading' }
        : { sessionId, status: 'loading', error: null, schedules: [], runs: {} }));
      try {
        const { schedules } = await apiClient.listSchedules(sessionId);
        const lists = await Promise.all(schedules.map((s) => apiClient.listScheduleRuns(s.id).catch((err: unknown) => {
          // Deleted since the list was read: its event is on the way, or among those of `meanwhile`.
          if (isGone(err)) return { runs: [], nextCursor: null };
          throw err;
        })));
        if (mine !== reading) return;
        set({ status: 'ready', error: null, schedules, runs: Object.fromEntries(schedules.map((s, i) => [s.id, lists[i]])) });
      } catch (err) {
        if (mine !== reading) return;
        set({ status: 'error', error: describeFailure('loadSchedules', err) });
      }
      const missed = meanwhile ?? [];
      meanwhile = null;
      missed.forEach(apply);
    },

    async loadOlder(scheduleId) {
      const cursor = get().runs[scheduleId]?.nextCursor;
      if (!cursor) return;
      const page = await apiClient.listScheduleRuns(scheduleId, cursor);
      set((s) => {
        const list = s.runs[scheduleId];
        // Read from the start meanwhile, or asked twice: this page does not follow what stands here.
        if (list?.nextCursor !== cursor) return s;
        return { runs: { ...s.runs, [scheduleId]: { runs: mergeRuns(page.runs, list.runs), nextCursor: page.nextCursor } } };
      });
    },

    async create(sessionId, body) {
      const { schedule } = await apiClient.createSchedule(sessionId, body);
      if (!get().schedules.some((s) => s.id === schedule.id) && !told.has(schedule.id)) put(schedule);
      return schedule;
    },

    async update(id, body) {
      return (await changing(id, () => apiClient.updateSchedule(id, body), (answer) => put(answer.schedule))).schedule;
    },

    async remove(id) {
      try {
        await apiClient.deleteSchedule(id);
      } catch (err) {
        // Deleted elsewhere: what was asked for is so.
        if (!isGone(err)) throw err;
      }
      drop(id);
    },

    async run(id) {
      const { run } = await changing(id, () => apiClient.runSchedule(id), (answer) => putRun(answer.run));
      return run;
    },

    look(scheduleId) {
      const { runs, seen } = get();
      const list = runs[scheduleId]?.runs ?? [];
      if (!unreadRuns(list, seen[scheduleId]).length) return;
      const { [scheduleId]: _old, ...others } = seen;
      set({ seen: keepSeen({ ...others, [scheduleId]: list.filter(isProblem).map(seenKey) }) });
    },

    receive(event) {
      const id = event.type === 'SCHEDULE_RUN_ADDED' ? event.run.scheduleId : event.scheduleId;
      told.set(id, (told.get(id) ?? 0) + 1);
      if (event.sessionId !== get().sessionId) return;
      if (meanwhile) meanwhile.push(event);
      else apply(event);
    },
  };
});

/** Hands the two events of scheduled tasks to the store. True when the event is one of them, also a malformed one, which is dropped. */
export function routeScheduleEvent(event: { type: string }): boolean {
  if (event.type !== 'SCHEDULE_UPDATED' && event.type !== 'SCHEDULE_RUN_ADDED') return false;
  const { sessionId, scheduleId, schedule, run } = event as { sessionId?: unknown; scheduleId?: unknown; schedule?: { id?: unknown } | null; run?: { id?: unknown; scheduleId?: unknown } };
  const whole = event.type === 'SCHEDULE_RUN_ADDED'
    ? typeof run?.id === 'string' && typeof run.scheduleId === 'string'
    : typeof scheduleId === 'string' && (schedule === null || typeof schedule?.id === 'string');
  if (typeof sessionId === 'string' && whole) useScheduleStore.getState().receive(event as ScheduleServerEvent);
  return true;
}

/** How many rows that did not work the user has not looked at, over all tasks of the conversation. */
export const unreadCount = (s: Pick<ScheduleState, 'schedules' | 'runs' | 'seen'>): number =>
  s.schedules.reduce((sum, task) => sum + unreadRuns(s.runs[task.id]?.runs ?? [], s.seen[task.id]).length, 0);
