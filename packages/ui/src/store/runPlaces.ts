import type { StateCreator } from 'zustand';
import { apiClient } from '../api/client';
import { unplaced, unplacedAmong, withRunsRead } from '../utils/threadBatches';
import type { OfficeStoreState } from './useOfficeStore';

export interface RunPlacesSlice {
  /** Reads the conversation once for all tasks that came without their run in the meantime. */
  askForRuns: () => void;
  /** The user asks once more, after it could not be read. */
  askForRunsAgain: () => void;
}

/** A kernel that says nothing for so long has not told it: that is said, and the next question is not kept waiting. */
const READ_LIMIT_MS = 10_000;

/** Of what is read only the runs are taken: everything else in it may be older than what the events have told since. */
export const createRunPlacesSlice: StateCreator<OfficeStoreState, [], [], RunPlacesSlice> = (set, get) => {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let reading = false;
  let more = false;

  async function read() {
    timer = undefined;
    const id = get().activeSession?.id;
    if (!id || !get().threads.some((t) => unplaced(t) === 'asked')) return;
    if (reading) {
      more = true;
      return;
    }
    reading = true;
    let limit: ReturnType<typeof setTimeout> | undefined;
    const answer = await Promise.race([
      apiClient.getSession(id).then((detail) => detail.threads, () => null),
      new Promise<null>((late) => { limit = setTimeout(() => late(null), READ_LIMIT_MS); }),
    ]);
    clearTimeout(limit);
    reading = false;
    if (get().activeSession?.id === id) set((s) => ({ threads: withRunsRead(s.threads, answer, more) }));
    if (more) {
      more = false;
      get().askForRuns();
    }
  }

  return {
    // The tasks of a plan come one after the other: one reading for them.
    askForRuns() {
      timer ??= setTimeout(() => void read(), 250);
    },
    askForRunsAgain() {
      if (unplacedAmong(get().threads) !== 'unread') return;
      set((s) => ({ threads: s.threads.map((t) => (unplaced(t) ? { ...t, runPlace: 'asked' } : t)) }));
      get().askForRuns();
    },
  };
};
