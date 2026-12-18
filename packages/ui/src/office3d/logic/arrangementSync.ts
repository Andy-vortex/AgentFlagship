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
// No React here, so the rules are unit-tested (test/office3d/arrangementSync.test.ts); hooks/useArrangement.ts
// wraps it.
import type { Office3DDiyConfig } from '@agent-office/shared';
import { normalizeConfig } from './furniture.ts';

export type ArrangementPhase = 'loading' | 'ready' | 'failed';

export interface ArrangementState {
  config: Office3DDiyConfig;
  phase: ArrangementPhase;
  /** The last write did not go through (the next change tries again). */
  saveFailed: boolean;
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
  commit(change: (config: Office3DDiyConfig) => Office3DDiyConfig): boolean;
  /** A view goes away: the last one sends a pending write now (see the implementation). */
  dispose(): void;
}

export function createArrangementSync(io: ArrangementIo, options: { delayMs?: number } = {}): ArrangementSync {
  const delay = options.delayMs ?? 400;
  // The shared default (DEFAULT_OFFICE3D_DIY_CONFIG), written out: the unit tests cannot load the package index.
  let state: ArrangementState = { config: { lightingMode: 'auto', items: [] }, phase: 'loading', saveFailed: false };
  /** What the kernel had when last read or written, and the changes made on top of it since (not yet stored). */
  let base: Office3DDiyConfig | null = null;
  let changes: Array<(c: Office3DDiyConfig) => Office3DDiyConfig> = [];
  let timer: ReturnType<typeof setTimeout> | null = null;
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
  const replay = (onto: Office3DDiyConfig, list: ReadonlyArray<(c: Office3DDiyConfig) => Office3DDiyConfig>) => list.reduce((c, f) => f(c), onto);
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
    if (!changes.length) return;
    const mine = changes;
    changes = [];
    void enqueue(async () => {
      let fresh: Office3DDiyConfig | null = null;
      try { fresh = fromAnswer(await io.load()); } catch { /* not readable now: fresh stays null */ }
      // Reading failed: fall back to the last known stored state (this page's view of it).
      const next = replay(fresh ?? base ?? state.config, mine);
      try {
        const answer = await io.save(next);
        const stored = answer && typeof answer === 'object' && 'config' in (answer as object) ? fromAnswer(answer) : next;
        base = stored;
        update({ config: replay(stored, changes), saveFailed: false });
      } catch {
        // Not stored: try again with the next change (these first, in order).
        changes = [...mine, ...changes];
        if (fresh) base = fresh;
        update({ config: replay(base ?? state.config, changes), saveFailed: true });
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
    commit(change) {
      if (users === 0 || state.phase !== 'ready') return false;
      changes.push(change);
      update({ config: change(state.config) });
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(write, delay);
      return true;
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
