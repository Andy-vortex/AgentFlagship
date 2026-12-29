// The organization as the page knows it: one snapshot, replaced whole. Read by the settings page
// (components/org) and the 3D office (office3d/logic/positions.ts). Never optimistic: a change shows as
// saved only after the local service answered.
import { create } from 'zustand';
import type { OrgCheckResponse, OrgDiagnostic, OrgPayDifference, OrgPayRow, OrgPreset, OrgProblem, OrgReadable, OrgSnapshot, OrgSwitchedOff, PutOrgRequest } from '@agent-office/shared';
import { explainAny, kernelHttpError, type KernelError } from '../api/errors.ts';
import { getOrgAdapter, type OrgApiError, type OrgResult } from './api.ts';
import { contentsOf, importedPart, isImported, storedPart, type Part } from './contents.ts';

/** idle: never asked. unavailable: no organization routes (see api.ts). error: the first load failed. */
export type OrgStatus = 'idle' | 'loading' | 'ready' | 'unavailable' | 'error';

export type OrgSaveOutcome =
  /** `reread`: no answer came, and what was read afterwards is what was to be stored; told by a `doubt` that is 'stored'. */
  | { ok: true; org: OrgSnapshot; reread?: true }
  /** Another write is on its way: nothing was sent. */
  | { ok: false; reason: 'busy' }
  /** Changed elsewhere meanwhile; the store already holds the newest. */
  | { ok: false; reason: 'conflict' }
  /** Enforcing was refused: these findings are not acknowledged. */
  | { ok: false; reason: 'notReady'; diagnostics: OrgDiagnostic[] }
  /** A saved salary multiplier would have changed without the user's yes; the store holds the newest. */
  | { ok: false; reason: 'payNotConfirmed'; differences: OrgPayDifference[] }
  | { ok: false; reason: 'unavailable' }
  /**
   * `path`: the refused field of the request, when the kernel named one; `problems`: every fault it found. `unanswered`: it
   * refused nothing, no answer came; what is known of it is in `doubt`.
   */
  | { ok: false; reason: 'failed'; error: KernelError; path?: string; problems?: OrgProblem[]; unanswered?: true };

/** What the limits are now, as last read; unknown: they were to change, and nothing could be read since. */
export type OrgLimits = 'on' | 'off' | 'unknown';

/** The limits were to be switched, and it is not certain that this did it. */
export interface OrgSwitchProblem {
  wanted: 'on' | 'off';
  now: OrgLimits;
  error: KernelError;
}

/**
 * What became of a save or an import that got no answer, by what was read afterwards. moved: something else is stored,
 * neither this as a whole nor what was there before. unknown: nothing could be read either.
 */
export interface OrgDoubt {
  kind: 'save' | 'import';
  now: 'stored' | 'not' | 'moved' | 'unknown';
  /** With 'moved': how much of what this was to change is stored all the same; null when that cannot be told. */
  part: Part | null;
  /** The revision it was to replace. */
  revision: number;
  /** Why there was no answer. */
  error: KernelError;
  /** What was read; null while unknown. */
  org: OrgSnapshot | null;
  /** Read again on the user's click, and still nothing. */
  again: boolean;
}

export interface OrgStoreState {
  status: OrgStatus;
  org: OrgSnapshot | null;
  error: KernelError | null;
  /** The stored data, or something else the page needs, is damaged (then `org` is null, and `error` says which): whether the limits hold now. */
  unreadable: 'on' | 'off' | null;
  /** Of the damaged data while its limits hold: which parts can be read. Null: nobody said. */
  readable: OrgReadable | null;
  /** The limits went off in spite of damage; the kernel tells it until they are on again. */
  switchedOff: OrgSwitchedOff | null;
  /** Stays until the next try, a read that says otherwise changes `now`, or the user has seen it. */
  switchProblem: OrgSwitchProblem | null;
  /** Stays until it is known and seen, or something else is written. Follows what is read later. */
  doubt: OrgDoubt | null;
  /** A write is on its way (one at a time), or what it did is being read. */
  writing: 'sending' | 'reading' | null;
  presets: OrgPreset[] | null;
  /** Turning enforcement on would do something (api.ts ORG_ENFORCEABLE). */
  enforceable: boolean;
  /** GET /api/org; one at a time. Resolves when it settles. */
  load(): Promise<void>;
  loadPresets(): Promise<void>;
  /** `switching`: the request is to switch the limits, and settleSwitch finds out what became of it. */
  save(request: PutOrgRequest, switching?: boolean): Promise<OrgSaveOutcome>;
  /** What importing the file would change. Nothing here or in the kernel changes. */
  check(file: string): Promise<OrgResult<OrgCheckResponse>>;
  /** Imports the checked file over the revision the check answered with; only the rows in `acceptPay` may change their salary multiplier. */
  importFile(revision: number, file: string, acceptPay: OrgPayRow[]): Promise<OrgSaveOutcome>;
  /** Finds out again what became of the write in `doubt`; whether it is stored. Only reads. */
  reread(): Promise<boolean>;
  dismissDoubt(): void;
  /**
   * After a request to switch the limits: reads them anew. Null only when the kernel said yes (`error` null) and they
   * read as wanted; anything else is a `switchProblem`, and its error is the answer.
   */
  settleSwitch(wanted: 'on' | 'off', error: KernelError | null): Promise<KernelError | null>;
  dismissSwitch(): void;
  /**
   * Turns the limits off while the organization cannot be read, or not saved because a position is gone; null as in
   * settleSwitch. `repair`: the switch alone, also when it takes no writing (ORG_SWITCH_DAMAGED, ORG_SWITCH_NOT_REACHED), which the user confirms apart.
   */
  switchOff(repair?: boolean): Promise<KernelError | null>;
  /** A snapshot from anywhere (answer or ORG_UPDATED): kept unless it is older than the one held. */
  receive(org: OrgSnapshot): void;
  reset(): void;
}

let inFlight: Promise<void> | null = null;

/** What of a write is stored. Null: that could not be told. */
interface Found { isStored: boolean; part: Part | null }
/** The write a `doubt` is about. `look` only reads. */
interface Unanswered { kind: OrgDoubt['kind']; revision: number; error: KernelError; look(org: OrgSnapshot): Found | Promise<Found | null> }
let unanswered: Unanswered | null = null;
/** The last file that was checked, and what importing it would have changed then. */
let checked: { file: string; answer: OrgCheckResponse } | null = null;

/** No answer, or a yes that broke off: it may have been stored all the same. A refusal is an answer. */
const isAnswered = (error: KernelError): boolean => !explainAny(error).unsure && !(error.status !== undefined && error.status < 300);

const verdict = (about: Unanswered, org: OrgSnapshot, found: Found | null): Pick<OrgDoubt, 'now' | 'part' | 'org'> => {
  const now = found === null ? 'unknown' : found.isStored ? 'stored' : org.revision === about.revision ? 'not' : 'moved';
  return { now, part: now === 'moved' ? found!.part : null, org: now === 'unknown' ? null : org };
};

const initial = { status: 'idle' as OrgStatus, org: null, error: null, unreadable: null, readable: null, switchedOff: null, switchProblem: null, doubt: null, writing: null, presets: null, enforceable: false };

export const useOrgStore = create<OrgStoreState>((set, get) => {
  const unavailable = () => set({ ...initial, status: 'unavailable' });
  /** What a problem says of the limits follows what was read last. */
  const nowThey = (now: 'on' | 'off') => set((s) => (s.switchProblem ? { switchProblem: { ...s.switchProblem, now } } : s));
  const failure = (error: OrgApiError) => {
    if (error.kind === 'unavailable') return unavailable();
    // What is on screen is not what is stored any more, and its switch would not work.
    if (error.limits) {
      nowThey(error.limits);
      return set({ org: null, error: error.error, status: 'error', unreadable: error.limits, readable: error.readable ?? null, switchedOff: error.switchedOff ?? null });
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
  /** One write at a time; the last one's doubt is over with the next. */
  const alone = async <T>(busy: T, work: () => Promise<T>, reading = false): Promise<T> => {
    if (get().writing) return busy;
    if (reading) set({ writing: 'reading' });
    else {
      unanswered = null;
      set({ writing: 'sending', doubt: null });
    }
    try {
      return await work();
    } finally {
      set({ writing: null });
    }
  };
  /** Reads what is stored now and says what became of the write without an answer. Nothing is sent again. */
  const settleWrite = async (about: Unanswered, again = false): Promise<OrgSaveOutcome> => {
    unanswered = about;
    set({ writing: 'reading' });
    // A read that left before the write may bring what was there before it.
    while (inFlight) await inFlight;
    const known = await read();
    // The kernel tells every page of a write, and that may have come although the answer and the read did not. Whoever's
    // it is, a newer revision settles ours: it is this one, or it was refused.
    const last = get().org;
    const org = known || (last && last.revision > about.revision) ? last : null;
    const found = org ? verdict(about, org, await about.look(org)) : { now: 'unknown' as const, part: null, org: null };
    const { now } = found;
    set({ doubt: { kind: about.kind, revision: about.revision, error: about.error, again: again && now === 'unknown', ...found } });
    if (now === 'stored') return { ok: true, org: org!, reread: true };
    return { ok: false, reason: 'failed', error: about.error, unanswered: true };
  };
  /** The one way out of every write of the organization but switching (settleSwitch). */
  const written = async (result: OrgResult<OrgSnapshot>, about: Omit<Unanswered, 'error'>): Promise<OrgSaveOutcome> =>
    (!result.ok && result.error.kind === 'failed' && !isAnswered(result.error.error) ? settleWrite({ ...about, error: result.error.error }) : stored(result));
  const BUSY: OrgSaveOutcome = { ok: false, reason: 'busy' };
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

    save: (request, switching = false) => alone(BUSY, async () => {
      const before = get().org;
      const result = await getOrgAdapter().putOrg(request);
      return switching ? stored(result) : written(result, { kind: 'save', revision: request.revision, look: (org) => ({
        isStored: contentsOf(org) === contentsOf(request),
        // Only what was there at the revision it was to replace can be told from what it was to change.
        part: before?.revision === request.revision ? storedPart(before, request, org) : null,
      }) });
    }),
    async check(file) {
      const answer = await getOrgAdapter().checkOrg(file);
      if (answer.ok) checked = { file, answer: answer.value };
      return answer;
    },
    importFile: (revision, file, acceptPay) => alone(BUSY, async () => {
      const before = checked?.file === file && checked.answer.revision === revision ? checked.answer : null;
      return written(await getOrgAdapter().importOrg({ revision, file, acceptPay }), {
        kind: 'import', revision,
        // An import always switches the limits off: where nothing changed and they are on, there was none.
        look: async (org) => {
          const left = await getOrgAdapter().checkOrg(file);
          if (!left.ok) return null;
          return { isStored: isImported(left.value, acceptPay) && !(org.enforced && org.revision === revision), part: before && importedPart(before, left.value, acceptPay) };
        },
      });
    }),

    async reread() {
      const about = unanswered;
      return about !== null && alone(false, async () => (await settleWrite(about, true)).ok, true);
    },
    dismissDoubt() {
      unanswered = null;
      set({ doubt: null });
    },

    switchOff: (repair = false) => alone<KernelError | null>(kernelHttpError(409, { error: '上一次改动还没有结束' }, ''), async () => {
      const result = await getOrgAdapter().switchOff(repair);
      return get().settleSwitch('off', result.ok ? null
        : result.error.kind === 'failed' ? result.error.error : kernelHttpError(404, { error: '本地服务没有这项功能' }, ''));
    }),

    async settleSwitch(wanted, error) {
      set({ writing: 'reading' });
      // A read that left before the switch may bring what was there before it.
      while (inFlight) await inFlight;
      const known = await read();
      set({ writing: null });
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
      set({ org, status: 'ready', error: null, unreadable: null, readable: null, switchedOff: org.switchedOff ?? null });
      nowThey(org.enforced ? 'on' : 'off');
      const doubt = get().doubt;
      if (!doubt || !unanswered || get().writing || doubt.now === 'stored') return;
      // The write may have come through late. Of an import only the service can tell: then nobody knows until it is asked.
      const found = doubt.kind === 'save' ? unanswered.look(org) as Found : null;
      if (found === null && org.revision === doubt.org?.revision) return;
      set({ doubt: { ...doubt, ...verdict(unanswered, org, found) } });
    },

    reset() {
      inFlight = null;
      unanswered = null;
      checked = null;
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
