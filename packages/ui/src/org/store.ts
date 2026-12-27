// The organization as the page knows it: one snapshot, replaced whole. Read by the settings page
// (components/org) and the 3D office (office3d/logic/positions.ts). Never optimistic: a change shows as
// saved only after the local service answered.
import { create } from 'zustand';
import type { OrgCheckResponse, OrgDiagnostic, OrgPayDifference, OrgPayRow, OrgPreset, OrgProblem, OrgSnapshot, PutOrgRequest } from '@agent-office/shared';
import { kernelHttpError, type KernelError } from '../api/errors.ts';
import { getOrgAdapter, type OrgApiError, type OrgResult } from './api.ts';

/** idle: never asked. unavailable: no organization routes (see api.ts). error: the first load failed. */
export type OrgStatus = 'idle' | 'loading' | 'ready' | 'unavailable' | 'error';

export type OrgSaveOutcome =
  | { ok: true; org: OrgSnapshot }
  /** Changed elsewhere meanwhile; the store already holds the newest. */
  | { ok: false; reason: 'conflict' }
  /** Enforcing was refused: these findings are not acknowledged. */
  | { ok: false; reason: 'notReady'; diagnostics: OrgDiagnostic[] }
  /** A saved salary multiplier would have changed without the user's yes; the store holds the newest. */
  | { ok: false; reason: 'payNotConfirmed'; differences: OrgPayDifference[] }
  | { ok: false; reason: 'unavailable' }
  /** `path`: the refused field of the request, when the kernel named one; `problems`: every fault it found. */
  | { ok: false; reason: 'failed'; error: KernelError; path?: string; problems?: OrgProblem[] };

/** What the limits are now, as last read; unknown: they were to change, and nothing could be read since. */
export type OrgLimits = 'on' | 'off' | 'unknown';

/** The limits were to be switched, and it is not certain that this did it. */
export interface OrgSwitchProblem {
  wanted: 'on' | 'off';
  now: OrgLimits;
  error: KernelError;
}

export interface OrgStoreState {
  status: OrgStatus;
  org: OrgSnapshot | null;
  error: KernelError | null;
  /** The stored data is damaged (then `org` is null): whether its limits hold everybody up now. */
  unreadable: 'on' | 'off' | null;
  /** Stays until the next try, a read that says otherwise changes `now`, or the user has seen it. */
  switchProblem: OrgSwitchProblem | null;
  presets: OrgPreset[] | null;
  /** Turning enforcement on would do something (api.ts ORG_ENFORCEABLE). */
  enforceable: boolean;
  /** GET /api/org; one at a time. Resolves when it settles. */
  load(): Promise<void>;
  loadPresets(): Promise<void>;
  save(request: PutOrgRequest): Promise<OrgSaveOutcome>;
  /** What importing the file would change. Nothing here or in the kernel changes. */
  check(file: string): Promise<OrgResult<OrgCheckResponse>>;
  /** Imports the checked file over the revision the check answered with; only the rows in `acceptPay` may change their salary multiplier. */
  importFile(revision: number, file: string, acceptPay: OrgPayRow[]): Promise<OrgSaveOutcome>;
  /**
   * After a request to switch the limits: reads them anew. Null only when the kernel said yes (`error` null) and they
   * read as wanted; anything else is a `switchProblem`, and its error is the answer.
   */
  settleSwitch(wanted: 'on' | 'off', error: KernelError | null): Promise<KernelError | null>;
  dismissSwitch(): void;
  /** Turns the limits off while the organization cannot be read, or not saved because a position is gone; null as in settleSwitch. */
  switchOff(): Promise<KernelError | null>;
  /** A snapshot from anywhere (answer or ORG_UPDATED): kept unless it is older than the one held. */
  receive(org: OrgSnapshot): void;
  reset(): void;
}

let inFlight: Promise<void> | null = null;

const initial = { status: 'idle' as OrgStatus, org: null, error: null, unreadable: null, switchProblem: null, presets: null, enforceable: false };

export const useOrgStore = create<OrgStoreState>((set, get) => {
  const unavailable = () => set({ ...initial, status: 'unavailable' });
  /** What a problem says of the limits follows what was read last. */
  const nowThey = (now: 'on' | 'off') => set((s) => (s.switchProblem ? { switchProblem: { ...s.switchProblem, now } } : s));
  const failure = (error: OrgApiError) => {
    if (error.kind === 'unavailable') return unavailable();
    // What is on screen is not what is stored any more, and its switch would not work.
    if (error.limits) {
      nowThey(error.limits);
      return set({ org: null, error: error.error, status: 'error', unreadable: error.limits });
    }
    // A failed refresh keeps what is on screen; only a failed first load is an error page.
    set((s) => ({ error: error.error, status: s.org ? 'ready' : 'error' }));
  };
  /** One GET; false when nothing could be read of the limits. */
  const read = (): Promise<boolean> => {
    const api = getOrgAdapter();
    set((s) => ({ enforceable: api.enforceable, status: s.org || s.status === 'unavailable' ? s.status : 'loading' }));
    const answer = api.getOrg().then((result) => {
      if (result.ok) get().receive(result.value);
      else failure(result.error);
      return result.ok || (result.error.kind === 'failed' && result.error.limits !== undefined);
    });
    inFlight = answer.then(() => {}).finally(() => { inFlight = null; });
    return answer;
  };
  /** The answer to a write: a success becomes the snapshot, a conflict loads the newest. */
  const stored = async (result: OrgResult<OrgSnapshot>): Promise<OrgSaveOutcome> => {
    if (result.ok) {
      get().receive(result.value);
      return { ok: true, org: result.value };
    }
    const error = result.error;
    if (error.kind === 'unavailable') {
      unavailable();
      return { ok: false, reason: 'unavailable' };
    }
    if (error.code === 'REVISION_CONFLICT') {
      await get().load();
      return { ok: false, reason: 'conflict' };
    }
    if (error.limits) failure(error);
    if (error.code === 'ORG_NOT_READY') {
      if (!error.diagnostics) await get().load();
      return { ok: false, reason: 'notReady', diagnostics: error.diagnostics ?? get().org?.diagnostics ?? [] };
    }
    if (error.code === 'ORG_PAY_NOT_CONFIRMED') {
      await get().load();
      return { ok: false, reason: 'payNotConfirmed', differences: error.payDifferences ?? [] };
    }
    return { ok: false, reason: 'failed', error: error.error, ...(error.path ? { path: error.path } : {}), ...(error.problems ? { problems: error.problems } : {}) };
  };
  return {
    ...initial,

    load() {
      if (!inFlight) void read();
      return inFlight!;
    },

    async loadPresets() {
      if (get().presets) return;
      const result = await getOrgAdapter().getPresets();
      if (result.ok) set({ presets: result.value.presets });
    },

    save: async (request) => stored(await getOrgAdapter().putOrg(request)),
    check: (file) => getOrgAdapter().checkOrg(file),
    importFile: async (revision, file, acceptPay) => stored(await getOrgAdapter().importOrg({ revision, file, acceptPay })),

    async switchOff() {
      const result = await getOrgAdapter().switchOff();
      return get().settleSwitch('off', result.ok ? null
        : result.error.kind === 'failed' ? result.error.error : kernelHttpError(404, { error: '本地服务没有这项功能' }, ''));
    },

    async settleSwitch(wanted, error) {
      // A read that left before the switch may bring what was there before it.
      while (inFlight) await inFlight;
      const known = await read();
      const { org, unreadable } = get();
      const now: OrgLimits = !known ? 'unknown' : org ? (org.enforced ? 'on' : 'off') : unreadable ?? 'unknown';
      if (!error && now === wanted) {
        set({ switchProblem: null });
        return null;
      }
      const why = error ?? kernelHttpError(200, { error: now === 'unknown' ? '本地服务答了“已完成”，但随后没能读回现在的状态' : '本地服务答了“已完成”，但重新读到的不是这样' }, '');
      set({ switchProblem: { wanted, now, error: why } });
      return why;
    },

    dismissSwitch() {
      set({ switchProblem: null });
    },

    receive(org) {
      const held = get().org;
      if (held && org.revision < held.revision) return;
      set({ org, status: 'ready', error: null, unreadable: null });
      nowThey(org.enforced ? 'on' : 'off');
    },

    reset() {
      inFlight = null;
      set({ ...initial });
    },
  };
});

/**
 * Hands ORG_UPDATED from the office WebSocket to the store. True when the event is that type (a malformed
 * one is dropped), false for every other event.
 */
export function routeOrgEvent(event: { type: string }): boolean {
  if (event.type !== 'ORG_UPDATED') return false;
  const org = (event as { org?: Partial<OrgSnapshot> | null }).org;
  if (org && typeof org.revision === 'number' && Array.isArray(org.positions) && Array.isArray(org.members)) {
    useOrgStore.getState().receive(org as OrgSnapshot);
  }
  return true;
}
