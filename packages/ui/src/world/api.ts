// Client for the thirteen world routes (packages/shared/src/world.ts WORLD_ROUTES).
// This is the only place that decides between the real kernel and the fake one in fixture.ts.
//
// WORLD_ROUTES and WORLD_ERROR_CODES are the shared constants themselves, imported via the
// `@agent-office/shared/world` subpath export: the unit tests run this file under
// `node --experimental-strip-types`, which cannot load the package index of @agent-office/shared
// (its re-exports name .js files), while the subpath resolves directly to world.ts.
import type {
  ApiErrorResponse,
  ChooseDecorRequest,
  DecorSlot,
  EquipmentSlot,
  LedgerPage,
  LedgerQuery,
  MarkMilestonesSeenRequest,
  MemberProfileResponse,
  MilestonesSeenResponse,
  PlaceFurnitureRequest,
  PurchaseRequest,
  PurchaseResponse,
  UpdateMemberProfileRequest,
  UpdateWorldProfileRequest,
  WorldCatalog,
  WorldErrorCode,
  WorldLayoutResponse,
  WorldProfileResponse,
  WorldServerEvent,
  WorldSnapshot,
} from '@agent-office/shared';
import { WORLD_ERROR_CODES, WORLD_ROUTES } from '@agent-office/shared/world';
import { describeFailure, kernelHttpError, kernelTransportError, type ActionId, type KernelError, type UiError } from '../api/errors.ts';
import { kernelFetch } from '../api/session.ts';
import { createFixtureWorld } from './fixture.ts';

export { WORLD_ERROR_CODES, WORLD_ROUTES };

export function isWorldErrorCode(code: unknown): code is WorldErrorCode {
  return typeof code === 'string' && (WORLD_ERROR_CODES as readonly string[]).includes(code);
}

/**
 * Why a world call failed. Never thrown: every adapter call resolves to a WorldResult.
 * - world: the kernel answered with one of the contract's codes (status as sent).
 * - unavailable: the kernel has no world routes (old kernel: 404 without a world code, or 501).
 * - network: no answer at all (fetch rejected, kernel not connected). Safe to retry. `timedOut`: nobody waited longer.
 * - http: any other answer (401, 403, 500, a 4xx with an unknown code, a body that is not JSON).
 */
export type WorldApiError =
  | { kind: 'world'; status: number; code: WorldErrorCode; message: string }
  | { kind: 'unavailable'; status: number; message: string }
  | { kind: 'network'; message: string; timedOut?: boolean }
  | { kind: 'http'; status: number; code?: string; message: string };

export type WorldResult<T> = { ok: true; value: T } | { ok: false; error: WorldApiError };

/**
 * The same failure as the office's KernelError, so the world UI shows it with the shared copy
 * (api/errors.ts): `describeFailure('purchaseItem', worldKernelError(error))`.
 */
export function worldKernelError(error: WorldApiError): KernelError {
  switch (error.kind) {
    case 'world':
      return kernelHttpError(error.status, { error: error.message, code: error.code }, '');
    case 'http':
      return kernelHttpError(error.status, { error: error.message, ...(error.code ? { code: error.code } : {}) }, '');
    case 'unavailable':
      return kernelHttpError(error.status, { error: '当前本地服务没有小世界功能' }, '');
    default:
      return kernelTransportError(Object.assign(new Error(error.message), error.timedOut ? { name: 'TimeoutError' } : {}));
  }
}

/** One-line headline, next step and raw detail for a failed world action. */
export function describeWorldFailure(action: ActionId, error: WorldApiError): UiError {
  return describeFailure(action, worldKernelError(error));
}

export function worldErrorCode(error: WorldApiError | null | undefined): WorldErrorCode | null {
  return error && error.kind === 'world' ? error.code : null;
}

/** The thirteen operations; the HTTP client and the fake kernel both implement it. */
export interface WorldAdapter {
  /** `signal` (here and below) gives a request up: it answers as a failed one. */
  getWorld(signal?: AbortSignal): Promise<WorldResult<WorldSnapshot>>;
  updateWorldProfile(body: UpdateWorldProfileRequest): Promise<WorldResult<WorldProfileResponse>>;
  getCatalog(): Promise<WorldResult<WorldCatalog>>;
  updateMemberProfile(agentId: string, body: UpdateMemberProfileRequest): Promise<WorldResult<MemberProfileResponse>>;
  equip(agentId: string, slot: EquipmentSlot, ownedId: string, signal?: AbortSignal): Promise<WorldResult<MemberProfileResponse>>;
  unequip(agentId: string, slot: EquipmentSlot, signal?: AbortSignal): Promise<WorldResult<MemberProfileResponse>>;
  getLedger(query: LedgerQuery): Promise<WorldResult<LedgerPage>>;
  purchase(body: PurchaseRequest): Promise<WorldResult<PurchaseResponse>>;
  placeFurniture(ownedId: string, body: PlaceFurnitureRequest): Promise<WorldResult<WorldLayoutResponse>>;
  putAwayFurniture(ownedId: string, revision: number): Promise<WorldResult<WorldLayoutResponse>>;
  chooseDecor(slot: DecorSlot, ownedId: string, revision: number): Promise<WorldResult<WorldLayoutResponse>>;
  clearDecor(slot: DecorSlot, revision: number): Promise<WorldResult<WorldLayoutResponse>>;
  markMilestonesSeen(body: MarkMilestonesSeenRequest): Promise<WorldResult<MilestonesSeenResponse>>;
  /**
   * Only the fake kernel has this: it delivers its own events. The real kernel's events come
   * over the office WebSocket (useOfficeStore -> world/events.ts).
   */
  subscribe?(listener: (event: WorldServerEvent) => void): () => void;
}

export type WorldFetch = (path: string, init?: RequestInit) => Promise<Response>;

function fillPath(template: string, params: Record<string, string>): string {
  return template.replace(/\{(\w+)\}/g, (_, name: string) => encodeURIComponent(params[name] ?? ''));
}

export function ledgerSearch(query: LedgerQuery): string {
  const params = new URLSearchParams();
  if (query.agentId !== undefined) params.set('agentId', query.agentId);
  if (query.account !== undefined) params.set('account', query.account);
  if (query.before !== undefined) params.set('before', String(query.before));
  if (query.limit !== undefined) params.set('limit', String(query.limit));
  const text = params.toString();
  return text ? '?' + text : '';
}

async function readError(res: Response): Promise<WorldApiError> {
  let body: Partial<ApiErrorResponse> | null;
  try {
    body = (await res.json()) as Partial<ApiErrorResponse>;
  } catch {
    body = null;
  }
  const message = typeof body?.error === 'string' && body.error ? body.error : 'HTTP ' + res.status;
  const code = body?.code;
  if (isWorldErrorCode(code)) return { kind: 'world', status: res.status, code, message };
  if (res.status === 404 || res.status === 501) return { kind: 'unavailable', status: res.status, message };
  return { kind: 'http', status: res.status, ...(typeof code === 'string' ? { code } : {}), message };
}

export function createHttpWorldAdapter(fetchImpl: WorldFetch = kernelFetch): WorldAdapter {
  async function call<T>(path: string, method: string, body?: unknown, signal?: AbortSignal): Promise<WorldResult<T>> {
    let res: Response;
    try {
      const init: RequestInit = signal ? { method, signal } : { method };
      if (body !== undefined) {
        init.body = JSON.stringify(body);
        init.headers = { 'Content-Type': 'application/json' };
      }
      res = await fetchImpl(path, init);
    } catch (err) {
      return { ok: false, error: { kind: 'network', message: err instanceof Error ? err.message : String(err) } };
    }
    if (!res.ok) return { ok: false, error: await readError(res) };
    try {
      return { ok: true, value: (await res.json()) as T };
    } catch {
      return { ok: false, error: { kind: 'http', status: res.status, message: '本地服务返回的内容无法解析' } };
    }
  }
  const R = WORLD_ROUTES;
  return {
    getWorld: (signal) => call(R.getWorld.path, R.getWorld.method, undefined, signal),
    updateWorldProfile: (body) => call(R.updateWorldProfile.path, R.updateWorldProfile.method, body),
    getCatalog: () => call(R.getCatalog.path, R.getCatalog.method),
    updateMemberProfile: (agentId, body) =>
      call(fillPath(R.updateMemberProfile.path, { agentId }), R.updateMemberProfile.method, body),
    equip: (agentId, slot, ownedId, signal) =>
      call(fillPath(R.equip.path, { agentId, slot }), R.equip.method, { ownedId }, signal),
    unequip: (agentId, slot, signal) => call(fillPath(R.unequip.path, { agentId, slot }), R.unequip.method, undefined, signal),
    getLedger: (query) => call(R.getLedger.path + ledgerSearch(query), R.getLedger.method),
    purchase: (body) => call(R.purchase.path, R.purchase.method, body),
    placeFurniture: (ownedId, body) => call(fillPath(R.placeFurniture.path, { ownedId }), R.placeFurniture.method, body),
    putAwayFurniture: (ownedId, revision) =>
      call(`${fillPath(R.putAwayFurniture.path, { ownedId })}?revision=${encodeURIComponent(String(revision))}`, R.putAwayFurniture.method),
    chooseDecor: (slot, ownedId, revision) =>
      call(fillPath(R.chooseDecor.path, { slot }), R.chooseDecor.method, { ownedId, revision } satisfies ChooseDecorRequest),
    clearDecor: (slot, revision) =>
      call(`${fillPath(R.clearDecor.path, { slot })}?revision=${encodeURIComponent(String(revision))}`, R.clearDecor.method),
    markMilestonesSeen: (body) => call(R.markMilestonesSeen.path, R.markMilestonesSeen.method, body),
  };
}

/** A purchase idempotency key: 32 characters of [0-9a-f], inside the contract's 8..64 [A-Za-z0-9_-]. */
export function newRequestId(): string {
  const c = globalThis.crypto;
  if (c && typeof c.randomUUID === 'function') return c.randomUUID().replace(/-/g, '');
  const bytes = new Uint8Array(16);
  c.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

/**
 * Real or fake: the fake kernel is used when the build sets VITE_AO_WORLD_FIXTURE=1, or a test page
 * sets window.__AO_WORLD_FIXTURE__ = true before the office loads. Everything else talks to the kernel.
 */
export function wantsWorldFixture(): boolean {
  const env = (import.meta as { env?: Record<string, unknown> }).env;
  if (env?.VITE_AO_WORLD_FIXTURE === '1') return true;
  return (globalThis as { __AO_WORLD_FIXTURE__?: unknown }).__AO_WORLD_FIXTURE__ === true;
}

let current: WorldAdapter | null = null;

export function getWorldAdapter(): WorldAdapter {
  if (!current) {
    if (wantsWorldFixture()) {
      const fake = createFixtureWorld({ milestones: true });
      current = { ...createHttpWorldAdapter(fake.fetch), subscribe: fake.subscribe };
    } else {
      current = createHttpWorldAdapter();
    }
  }
  return current;
}

/** Tests and the fixture page swap the adapter here; pass null to choose again on the next call. */
export function setWorldAdapter(adapter: WorldAdapter | null): void {
  current = adapter;
}
