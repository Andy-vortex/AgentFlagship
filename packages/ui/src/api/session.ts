// Credentials live only in this page's memory. Never put them in URLs, logs or storage.
let session = '';
export function setKernelSession(value: string) {
  if (!/^[A-Za-z0-9_-]{43}$/.test(value)) throw new Error('无效的本机会话');
  session = value;
}

export function kernelFetch(path: string, init: RequestInit = {}): Promise<Response> {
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
