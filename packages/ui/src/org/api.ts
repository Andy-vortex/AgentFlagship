// Client for the organization routes (packages/shared/src/org.ts ORG_ROUTES). The only place that
// decides between the real local service, "not served yet" and the fake one in fakeServer.ts.
import type {
  ApiErrorResponse, OrgCheckResponse, OrgDiagnostic, OrgExportDocument, OrgImportRequest, OrgPayDifference, OrgPresetCatalog, OrgProblem, OrgReadable, OrgSnapshot, OrgSwitchedOff, PutOrgRequest,
} from '@agent-office/shared';
import { ORG_ROUTES } from '@agent-office/shared/org';
import { kernelHttpError, kernelTransportError, type KernelError } from '../api/errors.ts';
import { VERSION_LIMIT_MS, kernelFetch } from '../api/session.ts';
import { createFakeOrg, type FakeOrgMode } from './fakeServer.ts';

/**
 * Whether the kernel this UI ships with serves GET and PUT /api/org and GET /api/org/presets. While false
 * the page sends no request at all and says 「暂不可用」. test/org-store.test.ts compares it with
 * docs/kernel-contract/openapi.yaml.
 */
export const ORG_SERVED: boolean = true;

/**
 * Whether the kernel really applies positions to dispatch and review (blocks R3–R7). While false the page
 * keeps the switch 「让限制生效」 disabled and says why: a switch that changes nothing must not say 「已生效」.
 * The last of those blocks sets it to true, together with ENFORCEABLE in crates/kernel/src/org/routes.rs
 * (test/org-migration.test.ts compares the two): until then the kernel refuses to switch it on as well.
 */
export const ORG_ENFORCEABLE: boolean = false;

export type OrgApiError =
  /** No organization routes: ORG_SERVED is false, or a kernel without them (404 without a code, 501). */
  | { kind: 'unavailable' }
  /** Anything else, ready for describeFailure(). `code`, `path` and `problems` (400 INVALID_ORG: which field of what was sent, and every fault) are the kernel's. */
  | { kind: 'failed'; code: string | null; error: KernelError } & OrgFailureMore;

interface OrgFailureMore {
  path?: string;
  problems?: OrgProblem[];
  /** The stored data, or something else the page needs, is damaged: whether the limits hold; with 'on', which parts can be read. */
  limits?: 'on' | 'off';
  readable?: OrgReadable;
  switchedOff?: OrgSwitchedOff;
  diagnostics?: OrgDiagnostic[];
  payDifferences?: OrgPayDifference[];
}

export type OrgResult<T> = { ok: true; value: T } | { ok: false; error: OrgApiError };

export interface OrgAdapter {
  getOrg(): Promise<OrgResult<OrgSnapshot>>;
  putOrg(body: PutOrgRequest): Promise<OrgResult<OrgSnapshot>>;
  getPresets(): Promise<OrgResult<OrgPresetCatalog>>;
  /** The saved organization as an export file, with or without who holds which position. */
  exportOrg(members: boolean): Promise<OrgResult<OrgExportDocument>>;
  /** What importing this file would change; stores nothing. `file` is its text. */
  checkOrg(file: string): Promise<OrgResult<OrgCheckResponse>>;
  importOrg(body: OrgImportRequest): Promise<OrgResult<OrgSnapshot>>;
  /** Turns the limits of an organization that cannot be read off; sent by the user's click only. */
  switchOff(repair?: boolean): Promise<OrgResult<null>>;
  /** Whether turning enforcement on would do anything. */
  enforceable: boolean;
}

export type OrgFetch = (path: string, init?: RequestInit) => Promise<Response>;

/** How long a request may take, down to the last word of its answer: as long as the question for the version before it (api/session.ts). */
export const ORG_LIMIT_MS = VERSION_LIMIT_MS;

/** The clock, so that a test need not wait for it. */
export const orgClock: { after: (ms: number, run: () => void) => unknown; cancel: (timer: unknown) => void } = {
  after: (ms, run) => setTimeout(run, ms),
  cancel: (timer) => clearTimeout(timer as Parameters<typeof clearTimeout>[0]),
};

/** `work`, or a TimeoutError when it takes too long. Its signal stops what was not sent yet; what was may be done all the same. */
async function inTime<T>(work: (signal: AbortSignal) => Promise<T>): Promise<T> {
  const over = new AbortController();
  let timer: unknown;
  const late = new Promise<never>((_, reject) => {
    timer = orgClock.after(ORG_LIMIT_MS, () => {
      const why = new DOMException('no answer in time', 'TimeoutError');
      over.abort(why);
      reject(why);
    });
  });
  try {
    return await Promise.race([work(over.signal), late]);
  } finally {
    orgClock.cancel(timer);
  }
}

const failed = (error: KernelError, more: OrgFailureMore = {}): OrgApiError =>
  ({ kind: 'failed', code: error.code ?? null, error, ...more });

async function readError(res: Response): Promise<OrgApiError> {
  let body: (Partial<ApiErrorResponse> & { path?: unknown; problems?: unknown; limits?: unknown; readable?: unknown; switchedOff?: unknown; diagnostics?: unknown; payDifferences?: unknown }) | undefined;
  try {
    body = (await res.json()) as typeof body;
  } catch {
    body = undefined;
  }
  // 404 NOT_FOUND is the kernel's answer for a path it does not know at all.
  const code = body?.code;
  if (res.status === 501 || (res.status === 404 && (code === undefined || code === 'NOT_FOUND'))) return { kind: 'unavailable' };
  return failed(kernelHttpError(res.status, body, ''), {
    ...(typeof body?.path === 'string' ? { path: body.path } : {}),
    // What is not said is taken for the worse: then the way out is offered.
    ...(code === 'ORG_UNREADABLE' || code === 'ORG_NEEDS_UNREADABLE' ? { limits: body?.limits === 'off' ? 'off' : 'on' } : {}),
    ...(body?.readable && typeof body.readable === 'object' ? { readable: body.readable as OrgReadable } : {}),
    ...(body?.switchedOff && typeof body.switchedOff === 'object' ? { switchedOff: body.switchedOff as OrgSwitchedOff } : {}),
    ...(Array.isArray(body?.problems) ? { problems: (body.problems as OrgProblem[]).filter((p) => typeof p?.path === 'string' && typeof p.message === 'string') } : {}),
    ...(Array.isArray(body?.diagnostics) ? { diagnostics: body.diagnostics as OrgDiagnostic[] } : {}),
    ...(Array.isArray(body?.payDifferences) ? { payDifferences: body.payDifferences as OrgPayDifference[] } : {}),
  });
}

export function createHttpOrgAdapter(fetchImpl: OrgFetch = kernelFetch, enforceable: boolean = ORG_ENFORCEABLE): OrgAdapter {
  /** Always comes to an end: without an answer in time, or without one at all, it is a failure of that kind. */
  async function call<T>(route: { method: string; path: string }, body?: unknown): Promise<OrgResult<T>> {
    try {
      return await inTime((signal) => ask<T>(route, body, signal));
    } catch (err) {
      return { ok: false, error: failed(kernelTransportError(err)) };
    }
  }
  async function ask<T>(route: { method: string; path: string }, body: unknown, signal: AbortSignal): Promise<OrgResult<T>> {
    let res: Response;
    try {
      res = await fetchImpl(route.path, {
        method: route.method, signal,
        ...(body === undefined ? {} : { body: JSON.stringify(body), headers: { 'Content-Type': 'application/json' } }),
      });
    } catch (err) {
      return { ok: false, error: failed(kernelTransportError(err)) };
    }
    if (!res.ok) return { ok: false, error: await readError(res) };
    if (res.status === 204) return { ok: true, value: null as T };
    try {
      return { ok: true, value: (await res.json()) as T };
    } catch {
      return { ok: false, error: failed(kernelHttpError(res.status, { error: '本地服务返回的内容无法解析' }, '')) };
    }
  }
  return {
    getOrg: () => call(ORG_ROUTES.getOrg),
    putOrg: (body) => call(ORG_ROUTES.putOrg, body),
    getPresets: () => call(ORG_ROUTES.getPresets),
    exportOrg: (members) => call({ ...ORG_ROUTES.exportOrg, path: ORG_ROUTES.exportOrg.path + (members ? '' : '?members=false') }),
    checkOrg: (file) => call(ORG_ROUTES.checkOrg, { file }),
    importOrg: (body) => call(ORG_ROUTES.importOrg, body),
    switchOff: (repair) => call({ ...ORG_ROUTES.switchOffOrg, path: ORG_ROUTES.switchOffOrg.path + (repair ? '?repair=true' : '') }),
    enforceable,
  };
}

/** For a kernel without the routes: answers without sending anything. */
export function createUnservedOrgAdapter(): OrgAdapter {
  const no = () => Promise.resolve({ ok: false as const, error: { kind: 'unavailable' as const } });
  return { getOrg: no, putOrg: no, getPresets: no, exportOrg: no, checkOrg: no, importOrg: no, switchOff: no, enforceable: false };
}

/**
 * The fake service, only when a test page sets `window.__AO_ORG_FIXTURE__` before the app loads (like
 * __AO_WORLD_FIXTURE__). 'titles' is 'demo' with a kernel that saves positions but does not enforce them yet
 * (between blocks R2 and R7); 'refusing' is 'demo' with every save refused. Never read from the URL, storage or
 * the kernel.
 */
export function orgFixtureMode(globalObject: unknown = globalThis): FakeOrgMode | 'titles' | 'refusing' | null {
  const v = (globalObject as { __AO_ORG_FIXTURE__?: unknown } | undefined)?.__AO_ORG_FIXTURE__;
  return v === 'fresh' || v === 'demo' || v === 'titles' || v === 'refusing' ? v : null;
}

let current: OrgAdapter | null = null;

export function getOrgAdapter(): OrgAdapter {
  if (!current) {
    const mode = orgFixtureMode();
    current = mode ? createHttpOrgAdapter(createFakeOrg({ mode: mode === 'fresh' ? mode : 'demo', refusing: mode === 'refusing', enforceable: mode !== 'titles' }).fetch, mode !== 'titles')
      : ORG_SERVED ? createHttpOrgAdapter() : createUnservedOrgAdapter();
  }
  return current;
}

/** Tests swap the adapter here; null chooses again on the next call. */
export function setOrgAdapter(adapter: OrgAdapter | null): void {
  current = adapter;
}
