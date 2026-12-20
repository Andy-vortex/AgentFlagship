// Reading and writing the 3D settings of 「布置办公室」 (/api/office3d/diy-config) safely (block B15 review
// fix 4). The kernel replaces the stored settings as a whole on every write, so:
// - nothing is written before they have been read successfully: a write then would replace everything the
//   user had arranged with what this view knows (nothing). While reading, or after reading failed, every
//   change is refused (commit returns false) and the panel says why; retry() reads again;
// - writes are batched (one PUT per pause of `delayMs`), and the last one is sent at once when the last view
//   goes away (dispose) instead of being dropped;
// - (review round 3, N4) the views of a page share one instance (hooks/useArrangement.ts), its reads and writes
//   run one after another (a view that opens while the last one's save is on its way reads after it lands),
//   and every save first reads what is stored and replays this page's changes onto it, so another tab's
//   arrangement is not overwritten. The route has no version or ETag (TS kernel server.ts, Rust kernel
//   settings_routes.rs): between that read and the PUT another tab can still write, and that write is lost.
// - (review round 4, Q5) a change can be refused when it is replayed onto what is stored (another tab filled the
//   list the kernel keeps): it is then listed in `notStored` with its reason, for the panel to say so;
// - (review round 4, Q5b) a save that fails is tried again by itself after growing pauses (`retryMs`), a few
//   times only; then `retrySave()` (the panel's 再试一次) tries again. A view that opens while changes wait
//   stores them after reading. `setScope` names the world the changes belong to: when it becomes another one
//   (a world reset, another kernel) the unsaved changes of the old one are dropped, never written into the new.
// No React here, so the rules are unit-tested (test/office3d/arrangementSync.test.ts); hooks/useArrangement.ts
// wraps it.
import type { Office3DDiyConfig } from '@agent-office/shared';
import { normalizeConfig } from './furniture.ts';

export type ArrangementPhase = 'loading' | 'ready' | 'failed';

export interface ArrangementState {
  config: Office3DDiyConfig;
  phase: ArrangementPhase;
  /** The last write did not go through; changes wait on this page (see retrying and retrySave). */
  saveFailed: boolean;
  /** After a failed save: another try is scheduled by itself. False once the automatic tries are used up. */
  retrying: boolean;
  /** Changes refused when they were replayed onto what is stored (Q5); cleared by the next change. */
  notStored: ReadonlyArray<{ what: string; reason: string }>;
}

/** A change may say it could not be applied (written: false) and why, in words for the user. */
export interface ChangeOutcome { config: Office3DDiyConfig; written: boolean; reason?: string }
export type ArrangementChange = (config: Office3DDiyConfig) => Office3DDiyConfig | ChangeOutcome;

function outcomeOf(result: Office3DDiyConfig | ChangeOutcome): ChangeOutcome {
  return 'written' in result && typeof (result as ChangeOutcome).written === 'boolean' && 'config' in result
    ? (result as ChangeOutcome) : { config: result as Office3DDiyConfig, written: true };
}

export interface ArrangementIo {
  /** GET: resolves to the kernel's answer ({ config }) or rejects. */
  load(): Promise<unknown>;
  /** PUT the whole config. */
  save(config: Office3DDiyConfig): Promise<unknown>;
}

export interface ArrangementSync {
  state(): ArrangementState;
  subscribe(listener: () => void): () => void;
  start(): void;
  retry(): void;
  /** Applies a change to the current config and schedules the write; false (nothing changed) until read. */
  commit(change: ArrangementChange, meta?: { what?: string }): boolean;
  /** Saves the waiting changes now (the panel's 再试一次), with a fresh round of automatic retries. */
  retrySave(): void;
  /** The world the changes belong to (null: not known yet). Another world drops the unsaved changes and reads again. */
  setScope(scope: string | null): void;
  /** A view goes away: the last one sends a pending write now (see the implementation). */
  dispose(): void;
}

/** Pauses before the automatic retries of a failed save: about 2 s, 5 s, 15 s, 30 s, then it waits for the user. */
export const RETRY_MS: readonly number[] = [2000, 5000, 15000, 30000];

interface Entry { change: ArrangementChange; what: string }

export function createArrangementSync(io: ArrangementIo, options: { delayMs?: number; retryMs?: readonly number[] } = {}): ArrangementSync {
  const delay = options.delayMs ?? 400;
  const retryMs = options.retryMs ?? RETRY_MS;
  // The shared default (DEFAULT_OFFICE3D_DIY_CONFIG), written out: the unit tests cannot load the package index.
  let state: ArrangementState = { config: { lightingMode: 'auto', items: [] }, phase: 'loading', saveFailed: false, retrying: false, notStored: [] };
  /** What the kernel had when last read or written, and the changes made on top of it since (not yet stored). */
  let base: Office3DDiyConfig | null = null;
  let changes: Entry[] = [];
  let timer: ReturnType<typeof setTimeout> | null = null;
  /** Automatic retry after a failed save, and how many have been used since the last success. */
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let retries = 0;
  /** The world the changes belong to; bumping `epoch` makes jobs of an older world drop their results. */
  let scope: string | null = null;
  let epoch = 0;
  /** Reads and writes of this page go one after another, in order (a read never overtakes a save). */
  let queue: Promise<void> = Promise.resolve();
  let users = 0;
  let reading = 0;
  const listeners = new Set<() => void>();

  const update = (next: Partial<ArrangementState>) => {
    state = { ...state, ...next };
    for (const l of [...listeners]) l();
  };
  const fromAnswer = (res: unknown) => normalizeConfig((res as { config?: unknown } | null | undefined)?.config);
  const replay = (onto: Office3DDiyConfig, list: readonly Entry[]) => list.reduce((c, e) => outcomeOf(e.change(c)).config, onto);
  /** Replays for a save: also which changes were refused (with a reason) on what is stored now. */
  const replayForSave = (onto: Office3DDiyConfig, list: readonly Entry[]) => {
    const refused: Array<{ what: string; reason: string }> = [];
    const config = list.reduce((c, e) => {
      const r = outcomeOf(e.change(c));
      if (!r.written && r.reason) refused.push({ what: e.what, reason: r.reason });
      return r.config;
    }, onto);
    return { config, refused };
  };
  const clearRetry = () => {
    if (retryTimer !== null) clearTimeout(retryTimer);
    retryTimer = null;
  };
  const enqueue = (job: () => Promise<void>) => {
    queue = queue.then(job, job);
    return queue;
  };

  /**
   * One save: read what is stored now (another tab may have changed it: the route has no version to check),
   * replay this page's changes onto it, store that. The kernel replaces the whole list, so this is what
   * keeps the other tab's work. Changes made while the save runs wait for the next one.
   */
  const write = () => {
    timer = null;
    clearRetry();
    if (!changes.length) return;
    const mine = changes;
    changes = [];
    const at = epoch;
    void enqueue(async () => {
      if (at !== epoch) return; // another world since: these changes were dropped
      let fresh: Office3DDiyConfig | null = null;
      try { fresh = fromAnswer(await io.load()); } catch { /* not readable now: fresh stays null */ }
      // Reading failed: fall back to the last known stored state (this page's view of it).
      const { config: next, refused } = replayForSave(fresh ?? base ?? state.config, mine);
      try {
        if (at !== epoch) return;
        const answer = await io.save(next);
        if (at !== epoch) return;
        const stored = answer && typeof answer === 'object' && 'config' in (answer as object) ? fromAnswer(answer) : next;
        base = stored;
        retries = 0;
        update({ config: replay(stored, changes), saveFailed: false, retrying: false, notStored: refused.length ? [...state.notStored, ...refused] : state.notStored });
      } catch {
        if (at !== epoch) return;
        // Not stored: kept (these first, in order) and tried again by itself after a pause, a few times.
        changes = [...mine, ...changes];
        if (fresh) base = fresh;
        const pause = retryMs[retries];
        if (pause !== undefined && retryTimer === null && timer === null) {
          retries += 1;
          retryTimer = setTimeout(() => { retryTimer = null; write(); }, pause);
        }
        update({ config: replay(base ?? state.config, changes), saveFailed: true, retrying: retryTimer !== null || timer !== null });
      }
    });
  };

  const read = () => {
    const mine = ++reading;
    update({ phase: 'loading' });
    // After any save still on its way from this page (a view that just closed): never read stale data.
    void enqueue(async () => {
      try {
        const res = await io.load();
        if (mine !== reading) return;
        base = fromAnswer(res);
        update({ config: replay(base, changes), phase: 'ready' });
        // Changes left from a failed save (also the flush when the last view closed): store them now.
        if (changes.length && state.saveFailed && timer === null) {
          retries = 0;
          clearRetry();
          timer = setTimeout(write, 0);
        }
      } catch {
        if (mine !== reading) return;
        update({ phase: 'failed' });
      }
    });
  };

  return {
    state: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    /**
     * A view opens. Views share this one state: the first to open (again) reads; the others see what it has.
     * React's development double mount (dispose between two starts) is one more close and open.
     */
    start() {
      users += 1;
      if (users === 1) read();
    },
    retry() {
      if (users > 0 && state.phase === 'failed') read();
    },
    commit(change, meta) {
      if (users === 0 || state.phase !== 'ready') return false;
      changes.push({ change, what: meta?.what ?? '这次改动' });
      update({ config: outcomeOf(change(state.config)).config, notStored: [] });
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(write, delay);
      return true;
    },
    retrySave() {
      if (!changes.length) return;
      retries = 0;
      if (timer !== null) clearTimeout(timer);
      update({ retrying: true });
      write();
    },
    setScope(next) {
      if (next === null) return;
      const before = scope;
      scope = next;
      if (before === null || before === next) return;
      // Another world: what this page could not store belongs to the old one.
      epoch += 1;
      changes = [];
      if (timer !== null) clearTimeout(timer);
      timer = null;
      clearRetry();
      retries = 0;
      base = null;
      update({ saveFailed: false, retrying: false, notStored: [] });
      if (users > 0) read();
    },
    /** A view closes; when it was the last, a change still waiting for its delay is sent now. */
    dispose() {
      if (users === 0) return;
      users -= 1;
      if (users > 0) return;
      if (timer !== null) clearTimeout(timer);
      write();
    },
  };
}
