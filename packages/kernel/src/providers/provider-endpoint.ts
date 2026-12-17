import net from 'node:net';

/** Comparable form of a provider base URL: scheme and host lower-cased, default port and trailing slashes dropped. */
export function normalizeProviderEndpoint(raw: string): string {
  const trimmed = (raw ?? '').trim();
  try {
    const url = new URL(trimmed);
    const pathname = url.pathname.replace(/\/+$/, '');
    return `${url.protocol}//${url.host}${pathname}${url.search}`;
  } catch {
    return trimmed.replace(/\/+$/, '');
  }
}

export function sameProviderEndpoint(a: string, b: string): boolean {
  return normalizeProviderEndpoint(a) === normalizeProviderEndpoint(b);
}

function isLoopbackHost(hostname: string): boolean {
  const host = hostname.replace(/^\[|\]$/g, '').toLowerCase();
  if (host === 'localhost' || host.endsWith('.localhost')) return true;
  if (net.isIPv4(host)) return host.split('.')[0] === '127';
  if (net.isIPv6(host)) return host === '::1' || /^::ffff:127\./.test(host) || host === '::ffff:7f00:1';
  return false;
}

/**
 * Addresses a connectivity test may contact: https anywhere, plain http only on this machine.
 * Returns a user-facing reason when the address is refused.
 */
export function rejectTestEndpoint(raw: string): string | null {
  let url: URL;
  try {
    url = new URL((raw ?? '').trim());
  } catch {
    return 'Base URL 格式不正确，请填写完整地址（以 https:// 开头）';
  }
  if (url.username || url.password) return 'Base URL 不能包含用户名或密码';
  if (url.protocol === 'https:') return null;
  if (url.protocol === 'http:' && isLoopbackHost(url.hostname)) return null;
  return '只能测试 https 地址，或本机（localhost / 127.0.0.1）上的 http 地址';
}
