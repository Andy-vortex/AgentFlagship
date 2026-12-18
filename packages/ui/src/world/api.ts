// Client for the eight world routes (stage 2 and 3 data contract, packages/shared/src/world.ts).
// This is the only place that decides between the real kernel and the fake one in fixture.ts.
//
// Only type imports from @agent-office/shared: the unit tests run this file under
// `node --experimental-strip-types`, which cannot load the shared package's runtime index.
// WORLD_ROUTES and WORLD_ERROR_CODES are mirrored below with their exact `typeof` as the type,
// so any drift from the shared constants fails `pnpm typecheck`.
import type {
  ApiErrorResponse,
  ApparelSlot,
  LedgerPage,
  LedgerQuery,
  MemberProfileResponse,
  PurchaseRequest,
  PurchaseResponse,
  UpdateMemberProfileRequest,
  UpdateWorldProfileRequest,
  WORLD_ERROR_CODES as SharedWorldErrorCodes,
  WORLD_ROUTES as SharedWorldRoutes,
  WorldCatalog,
  WorldErrorCode,
  WorldProfileResponse,
  WorldServerEvent,
  WorldSnapshot,
} from '@agent-office/shared';
import { kernelFetch } from '../api/session.ts';
import { createFixtureWorld } from './fixture.ts';

export const WORLD_ROUTES: typeof SharedWorldRoutes = {
  getWorld: { method: 'GET', path: '/api/world' },
  updateWorldProfile: { method: 'PATCH', path: '/api/world/profile' },
  getCatalog: { method: 'GET', path: '/api/world/catalog' },
  updateMemberProfile: { method: 'PATCH', path: '/api/world/members/{agentId}' },
  equip: { method: 'PUT', path: '/api/world/members/{agentId}/equipment/{slot}' },
  unequip: { method: 'DELETE', path: '/api/world/members/{agentId}/equipment/{slot}' },
  getLedger: { method: 'GET', path: '/api/world/ledger' },
  purchase: { method: 'POST', path: '/api/world/purchases' },
};

export const WORLD_ERROR_CODES: typeof SharedWorldErrorCodes = [
  'WORLD_LEDGER_CORRUPT',
  'INVALID_WORLD_PROFILE',
  'INVALID_MEMBER_PROFILE',
  'INVALID_EQUIPMENT',
  'INVALID_LEDGER_QUERY',
  'INVALID_PURCHASE',
  'MEMBER_NOT_FOUND',
  'OWNED_ITEM_NOT_FOUND',
  'ITEM_NOT_FOUND',
  'REVISION_CONFLICT',
  'NOT_OWNER',
  'SLOT_MISMATCH',
  'ITEM_RETIRED',
  'PAYER_MISMATCH',
  'ITEM_LOCKED',
  'ALREADY_OWNED',
  'OWNED_LIMIT',
  'INSUFFICIENT_FUNDS',
  'IDEMPOTENCY_KEY_REUSED',
];

export function isWorldErrorCode(code: unknown): code is WorldErrorCode {
  return typeof code === 'string' && (WORLD_ERROR_CODES as readonly string[]).includes(code);
}

/**
 * Why a world call failed. Never thrown: every adapter call resolves to a WorldResult.
 * - world: the kernel answered with one of the contract's codes (status as sent).
 * - unavailable: the kernel has no world routes (old kernel: 404 without a world code, or 501).
 * - network: no answer at all (fetch rejected, kernel not connected). Safe to retry.
 * - http: any other answer (401, 403, 500, a 4xx with an unknown code, a body that is not JSON).
 */
export type WorldApiError =
  | { kind: 'world'; status: number; code: WorldErrorCode; message: string }
  | { kind: 'unavailable'; status: number; message: string }
  | { kind: 'network'; message: string }
  | { kind: 'http'; status: number; code?: string; message: string };

export type WorldResult<T> = { ok: true; value: T } | { ok: false; error: WorldApiError };

export function worldErrorCode(error: WorldApiError | null | undefined): WorldErrorCode | null {
  return error && error.kind === 'world' ? error.code : null;
}

/** The eight operations; the HTTP client and the fake kernel both implement it. */
export interface WorldAdapter {
  getWorld(): Promise<WorldResult<WorldSnapshot>>;
  updateWorldProfile(body: UpdateWorldProfileRequest): Promise<WorldResult<WorldProfileResponse>>;
  getCatalog(): Promise<WorldResult<WorldCatalog>>;
  updateMemberProfile(agentId: string, body: UpdateMemberProfileRequest): Promise<WorldResult<MemberProfileResponse>>;
  equip(agentId: string, slot: ApparelSlot, ownedId: string): Promise<WorldResult<MemberProfileResponse>>;
  unequip(agentId: string, slot: ApparelSlot): Promise<WorldResult<MemberProfileResponse>>;
  getLedger(query: LedgerQuery): Promise<WorldResult<LedgerPage>>;
  purchase(body: PurchaseRequest): Promise<WorldResult<PurchaseResponse>>;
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
  async function call<T>(path: string, method: string, body?: unknown): Promise<WorldResult<T>> {
    let res: Response;
    try {
      const init: RequestInit = { method };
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
      return { ok: false, error: { kind: 'http', status: res.status, message: '内核返回的内容无法解析' } };
    }
  }
  const R = WORLD_ROUTES;
  return {
    getWorld: () => call(R.getWorld.path, R.getWorld.method),
    updateWorldProfile: (body) => call(R.updateWorldProfile.path, R.updateWorldProfile.method, body),
    getCatalog: () => call(R.getCatalog.path, R.getCatalog.method),
    updateMemberProfile: (agentId, body) =>
      call(fillPath(R.updateMemberProfile.path, { agentId }), R.updateMemberProfile.method, body),
    equip: (agentId, slot, ownedId) =>
      call(fillPath(R.equip.path, { agentId, slot }), R.equip.method, { ownedId }),
    unequip: (agentId, slot) => call(fillPath(R.unequip.path, { agentId, slot }), R.unequip.method),
    getLedger: (query) => call(R.getLedger.path + ledgerSearch(query), R.getLedger.method),
    purchase: (body) => call(R.purchase.path, R.purchase.method, body),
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
      const fake = createFixtureWorld();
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
