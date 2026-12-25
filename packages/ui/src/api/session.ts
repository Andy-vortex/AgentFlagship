import { PROTOCOL_VERSION } from '@agent-office/shared/protocol';
import { OTHER_VERSION, UNREAD_VERSION, KernelError, kernelHttpError } from './errors.ts';

// Credentials live only in this page's memory. Never put them in URLs, logs or storage.
let session = '';
export function setKernelSession(value: string) {
  if (!/^[A-Za-z0-9_-]{43}$/.test(value)) throw new Error('无效的本机会话');
  session = value;
}

/**
 * Whether the kernel at the other end speaks the interface of this UI (`PROTOCOL_VERSION`). They are released together,
 * but an app that is replaced while it runs, or a development kernel, can be another one: an older kernel would not look
 * at what an approval says the user was shown, and would take it. Asked once for each connection.
 */
let asked: Promise<boolean> | undefined;
/** `asking`: the question is on its way. `unread`: not asked on this connection, or without an answer. */
export type VersionState = 'same' | 'other' | 'asking' | 'unread';
let state: VersionState = 'unread';
/** A kernel that does not say its version within this time has not said it. */
export const VERSION_LIMIT_MS = 15_000;
const listeners = new Set<() => void>();
function told(next: VersionState) {
  if (state === next) return;
  state = next;
  listeners.forEach((listener) => listener());
}

/** `null`: a health answer that names no version. `undefined`: no health answer at all. */
function readVersion(text: string): unknown {
  try {
    const health = JSON.parse(text) as { ok?: unknown; protocolVersion?: unknown } | null;
    return health?.ok === true ? health.protocolVersion ?? null : undefined;
  } catch {
    return undefined;
  }
}

export const kernelVersion = {
  /** The kernel has answered, and it is another version. */
  isOther: (): boolean => state === 'other',
  /** Without a session there is nobody to ask, and nothing is sent (`send`). */
  state: (): VersionState => (session ? state : 'same'),
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  },
  /** The connection is gone: what comes next can be another kernel. */
  forget(): void { asked = undefined; told('unread'); },
  matches(): Promise<boolean> {
    if (!asked) told('asking');
    const question = asked ??= send('/api/health', { signal: AbortSignal.timeout(VERSION_LIMIT_MS) }).then(async (res) => {
      if (res.status === 401) throw kernelHttpError(401, undefined, '');
      const text = await res.text();
      const says = res.ok ? readVersion(text) : undefined;
      if (says === undefined) throw new KernelError({ kind: 'http', status: res.status, code: UNREAD_VERSION, raw: `GET /api/health ${res.status} ${text}` });
      return says === PROTOCOL_VERSION;
    });
    return question.then((same) => {
      // The connection went meanwhile: that was the answer of the kernel before.
      if (asked !== question) return kernelVersion.matches();
      told(same ? 'same' : 'other');
      return same;
    }, (err: unknown) => {
      // Nobody knows: whoever wants to know next asks again.
      if (asked === question) kernelVersion.forget();
      throw err;
    });
  },
};

/**
 * Whatever changes something waits for the version, and is not sent to a kernel of another one. `anyKernel`: for what
 * must work all the same, stopping what runs and keeping what the user typed.
 */
export async function kernelFetch(path: string, init: RequestInit = {}, anyKernel = false): Promise<Response> {
  const changes = !['GET', 'HEAD'].includes((init.method ?? 'GET').toUpperCase());
  if (changes && !anyKernel && session && !await kernelVersion.matches()) {
    throw new KernelError({ kind: 'http', code: OTHER_VERSION, raw: OTHER_VERSION });
  }
  return send(path, init);
}

function send(path: string, init: RequestInit): Promise<Response> {
  if (!session || !path.startsWith('/api/') || path.includes('\\')) {
    return Promise.reject(new Error('仅可访问已连接的本地服务'));
  }
  const headers = new Headers(init.headers);
  headers.set('Authorization', 'Bearer ' + session);
  return fetch(path, { ...init, headers, mode: 'same-origin', redirect: 'error', cache: 'no-store' });
}

export function connectKernelSocket(url: string) {
  if (!session) throw new Error('本地服务尚未连接');
  return new WebSocket(url, ['agentflagship.v1', 'auth.' + session]);
}
