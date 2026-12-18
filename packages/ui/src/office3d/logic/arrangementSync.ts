// Reading and writing the 3D settings of 「布置办公室」 (/api/office3d/diy-config) safely (block B15 review
// fix 4). The kernel replaces the stored settings as a whole on every write, so:
// - nothing is written before they have been read successfully: a write then would replace everything the
//   user had arranged with what this view knows (nothing). While reading, or after reading failed, every
//   change is refused (commit returns false) and the panel says why; retry() reads again;
// - writes are batched (one PUT per pause of `delayMs`), and the last one is sent at once when the view goes
//   away (dispose) instead of being dropped.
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
  /** The view goes away: a pending write is sent now; nothing is read or written after this (until start). */
  dispose(): void;
}

export function createArrangementSync(io: ArrangementIo, options: { delayMs?: number } = {}): ArrangementSync {
  const delay = options.delayMs ?? 400;
  // The shared default (DEFAULT_OFFICE3D_DIY_CONFIG), written out: the unit tests cannot load the package index.
  let state: ArrangementState = { config: { lightingMode: 'auto', items: [] }, phase: 'loading', saveFailed: false };
  let timer: ReturnType<typeof setTimeout> | null = null;
  let pending = false;
  let disposed = false;
  let reading = 0;
  const listeners = new Set<() => void>();

  const update = (next: Partial<ArrangementState>) => {
    state = { ...state, ...next };
    for (const l of [...listeners]) l();
  };

  const write = () => {
    timer = null;
    if (!pending) return;
    pending = false;
    const config = state.config;
    io.save(config).then(
      () => { if (!disposed) update({ saveFailed: false }); },
      () => { if (!disposed) update({ saveFailed: true }); },
    );
  };

  const read = () => {
    const mine = ++reading;
    update({ phase: 'loading' });
    io.load().then(
      (res) => {
        if (disposed || mine !== reading) return;
        update({ config: normalizeConfig((res as { config?: unknown } | null | undefined)?.config), phase: 'ready' });
      },
      () => {
        if (disposed || mine !== reading) return;
        update({ phase: 'failed' });
      },
    );
  };

  return {
    state: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    // start after dispose starts again (React's development double mount runs dispose between two starts).
    start() {
      disposed = false;
      read();
    },
    retry() {
      if (!disposed && state.phase === 'failed') read();
    },
    commit(change) {
      if (disposed || state.phase !== 'ready') return false;
      update({ config: change(state.config) });
      pending = true;
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(write, delay);
      return true;
    },
    dispose() {
      if (disposed) return;
      if (timer !== null) clearTimeout(timer);
      write();
      disposed = true;
    },
  };
}
