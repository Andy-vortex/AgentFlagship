// Purchases whose result is not known yet (block B15 review fix). A purchase is charged at most once per
// request id: the kernel answers a repeated id with the first result (duplicate: true). So while it is
// unknown whether a purchase went through, its id must be kept and reused, also across a page reload: the
// intents live in sessionStorage (item id, payer, request id and when, nothing else), and in memory when
// sessionStorage cannot be used. What is read back is untrusted data and checked field by field.
import type { WorldApiError } from './api.ts';

export interface StoredPayerMember { kind: 'member'; agentId: string }
export interface StoredIntent {
  itemId: string;
  payer: StoredPayerMember | { kind: 'treasury' };
  requestId: string;
  /** When the purchase was first sent (ms since 1970). */
  at: number;
}

export const PURCHASE_INTENTS_KEY = 'ao.world.purchaseIntents.v1';
/** Kept for a day at most, and at most this many (oldest dropped first). */
const MAX_AGE_MS = 24 * 60 * 60 * 1000;
const MAX_INTENTS = 50;
/** Clocks may differ a little between a page and the one after a reload; more than this is not believed. */
const MAX_SKEW_MS = 5 * 60 * 1000;

const ITEM_ID = /^[a-z0-9]+(\.[a-z0-9-]+)+$/;
const AGENT_ID = /^[A-Za-z0-9._:@-]{1,128}$/;
const REQUEST_ID = /^[A-Za-z0-9_-]{8,64}$/;

/**
 * Whether a failed purchase may still have gone through. Only a clear refusal by the kernel (a 4xx with one
 * of the world's codes, except 408 and 429) is known not to have charged; anything else (no answer, a 5xx,
 * 408, 429, a 2xx whose body could not be read, a 4xx without a world code) is unknown.
 */
export function purchaseResultUnknown(error: WorldApiError): boolean {
  if (error.kind !== 'world') return true;
  return !(error.status >= 400 && error.status < 500 && error.status !== 408 && error.status !== 429);
}

function validIntent(raw: unknown, now: number): StoredIntent | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.itemId !== 'string' || !ITEM_ID.test(r.itemId)) return null;
  if (typeof r.requestId !== 'string' || !REQUEST_ID.test(r.requestId)) return null;
  // Too old, or dated in the future beyond a little clock skew (it would otherwise never expire; review round 3, N6).
  if (typeof r.at !== 'number' || !Number.isFinite(r.at) || now - r.at > MAX_AGE_MS || r.at - now > MAX_SKEW_MS) return null;
  const p = r.payer as Record<string, unknown> | null;
  if (!p || typeof p !== 'object') return null;
  let payer: StoredIntent['payer'];
  if (p.kind === 'treasury') payer = { kind: 'treasury' };
  else if (p.kind === 'member' && typeof p.agentId === 'string' && AGENT_ID.test(p.agentId)) payer = { kind: 'member', agentId: p.agentId };
  else return null;
  return { itemId: r.itemId, payer, requestId: r.requestId, at: r.at };
}

let memory: StoredIntent[] = [];

function storage(): Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> | null {
  try {
    const s = (globalThis as { sessionStorage?: Storage }).sessionStorage;
    return s && typeof s.getItem === 'function' ? s : null;
  } catch {
    return null;
  }
}

/** The intents kept by this tab: from sessionStorage when it works, else from memory. Never throws. */
export function readIntents(now = Date.now()): StoredIntent[] {
  const s = storage();
  if (s) {
    try {
      const text = s.getItem(PURCHASE_INTENTS_KEY);
      if (text !== null) {
        const parsed: unknown = JSON.parse(text);
        if (Array.isArray(parsed)) return parsed.map(r => validIntent(r, now)).filter((r): r is StoredIntent => r !== null).slice(-MAX_INTENTS);
        return [];
      }
      return memory.filter(r => validIntent(r, now));
    } catch {
      // Unreadable or not JSON: nothing kept there.
      return memory.filter(r => validIntent(r, now));
    }
  }
  return memory.filter(r => validIntent(r, now));
}

/** Writes the whole list (memory always; sessionStorage when it works). Never throws. */
export function writeIntents(list: readonly StoredIntent[]): void {
  memory = list.slice(-MAX_INTENTS);
  const s = storage();
  if (!s) return;
  try {
    if (memory.length) s.setItem(PURCHASE_INTENTS_KEY, JSON.stringify(memory));
    else s.removeItem(PURCHASE_INTENTS_KEY);
  } catch {
    // Quota, private mode: memory only.
  }
}

/** Forget the in-memory copy (a new page; tests). sessionStorage stays: it is the reloaded page's. */
export function forgetMemoryIntents(): void {
  memory = [];
}
