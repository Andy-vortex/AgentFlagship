// Shared virtual clock for UI tests that wait on setTimeout / Date / performance.now / requestAnimationFrame
// thresholds (e.g. DeleteConversationDialog READ_FIRST_MS, CopyCheck UNREAD_MS, LeftoverCopies backdrop guard).
// Keeps React commits and microtasks flowing via setImmediate while wall-clock busy-waits never advance test time.
import { mock } from 'node:test';

export interface FakeClock {
  /** Current virtual time on the performance.now() clock. */
  now(): number;
  /** Flush microtasks, React commits, and queued animation frames without advancing the virtual clock. */
  flush(): Promise<void>;
  /** Advance performance.now(), Date, and setTimeout timers by `ms`, then flush React and rAF callbacks. */
  advance(ms: number): Promise<void>;
  /** Reset timers and re-enable on a fresh timeline (call in beforeEach if tests should not leak pending timers). */
  reset(startMs?: number): void;
  /** Restore real globals (call in after()). */
  restore(): void;
}

export interface FakeClockOptions {
  /** Also mock setInterval / clearInterval alongside setTimeout and Date. */
  intervals?: boolean;
  /** Mirror mocked globalThis timer functions onto `window` (for components calling `window.setTimeout` / `window.setInterval`). */
  syncWindowTimers?: boolean;
}

export function installFakeClock(startMs = 1_000_000, options: FakeClockOptions = {}): FakeClock {
  let clock = startMs;
  let rafId = 0;
  const rafs = new Map<number, (now: number) => void>();
  const origPerfNow = performance.now.bind(performance);
  const origRaf = globalThis.requestAnimationFrame;
  const origCaf = globalThis.cancelAnimationFrame;
  const apis: ('setTimeout' | 'setInterval' | 'Date')[] = options.intervals
    ? ['setTimeout', 'setInterval', 'Date']
    : ['setTimeout', 'Date'];
  const win = options.syncWindowTimers && typeof window !== 'undefined'
    ? (window as unknown as Record<string, unknown>)
    : null;
  const origWinTimers = win
    ? {
        setTimeout: win.setTimeout,
        clearTimeout: win.clearTimeout,
        ...(options.intervals ? { setInterval: win.setInterval, clearInterval: win.clearInterval } : {}),
      }
    : null;
  const syncWindow = () => {
    if (!win) return;
    win.setTimeout = globalThis.setTimeout;
    win.clearTimeout = globalThis.clearTimeout;
    if (options.intervals) {
      win.setInterval = globalThis.setInterval;
      win.clearInterval = globalThis.clearInterval;
    }
  };

  performance.now = () => clock;
  const requestAnimationFrame = (run: (now: number) => void) => {
    const id = ++rafId;
    rafs.set(id, run);
    return id;
  };
  const cancelAnimationFrame = (id: number) => {
    rafs.delete(id);
  };
  Object.assign(globalThis, { requestAnimationFrame, cancelAnimationFrame });
  if (typeof window !== 'undefined') {
    Object.assign(window, { requestAnimationFrame, cancelAnimationFrame });
  }

  mock.timers.enable({ apis, now: startMs });
  syncWindow();

  const drainRafs = () => {
    for (let round = 0; round < 6 && rafs.size > 0; round++) {
      const batch = [...rafs.values()];
      rafs.clear();
      for (const run of batch) run(clock);
    }
  };

  const flush = async () => {
    for (let i = 0; i < 6; i++) {
      await new Promise<void>((r) => setImmediate(r));
      drainRafs();
    }
    await new Promise<void>((r) => setImmediate(r));
  };

  return {
    now: () => clock,
    flush,
    async advance(ms: number) {
      clock += ms;
      mock.timers.tick(ms);
      await flush();
    },
    reset(nextStartMs = startMs) {
      rafs.clear();
      mock.timers.reset();
      clock = nextStartMs;
      mock.timers.enable({ apis, now: nextStartMs });
      syncWindow();
    },
    restore() {
      rafs.clear();
      mock.timers.reset();
      if (win && origWinTimers) {
        Object.assign(win, origWinTimers);
      }
      performance.now = origPerfNow;
      Object.assign(globalThis, { requestAnimationFrame: origRaf, cancelAnimationFrame: origCaf });
      if (typeof window !== 'undefined') {
        Object.assign(window, { requestAnimationFrame: origRaf, cancelAnimationFrame: origCaf });
      }
    },
  };
}
