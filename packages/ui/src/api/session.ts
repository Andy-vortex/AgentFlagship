import { PROTOCOL_VERSION } from '@agent-office/shared';
import { OTHER_VERSION, KernelError } from './errors.ts';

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
let other = false;
const listeners = new Set<() => void>();
function told(next: boolean) {
  if (other === next) return;
  other = next;
  listeners.forEach((listener) => listener());
}

export const kernelVersion = {
  /** The kernel has answered, and it is another version. */
  isOther: (): boolean => other,
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  },
  /** The connection is gone: what comes next can be another kernel. */
  forget(): void { asked = undefined; },
  matches(): Promise<boolean> {
    const question = asked ??= send('/api/health', {}).then(async (res) => {
      if (!res.ok) throw new Error('/api/health ' + res.status);
      return ((await res.json()) as { protocolVersion?: unknown }).protocolVersion === PROTOCOL_VERSION;
    });
    return question.then((same) => {
      // The connection went meanwhile: that was the answer of the kernel before.
      if (asked !== question) return kernelVersion.matches();
      told(!same);
      return same;
    }, (err: unknown) => {
      // Nobody knows: whoever wants to know next asks again.
      if (asked === question) asked = undefined;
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
