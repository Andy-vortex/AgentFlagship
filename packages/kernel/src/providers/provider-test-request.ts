import type { ProviderConfig, TestProviderRequest, TestProviderResult } from '@agent-office/shared';
import { rejectTestEndpoint, sameProviderEndpoint } from './provider-endpoint.js';

export type ProviderTestPlan =
  | { ok: true; apiKey: string }
  | { ok: false; result: TestProviderResult };

const isPlaceholder = (key: string) => !key || key.includes('****');

/**
 * Decide which key a connectivity test may use. A saved key is reused only for the
 * address it was saved with; any other address needs the key in the request.
 */
export function planProviderTest(
  body: TestProviderRequest,
  getStored: (providerId: string) => ProviderConfig | null
): ProviderTestPlan {
  const refused = rejectTestEndpoint(body.baseUrl);
  if (refused) return { ok: false, result: { ok: false, message: refused, error: 'BASE_URL_NOT_ALLOWED' } };
  const typed = typeof body.apiKey === 'string' ? body.apiKey.trim() : '';
  if (!isPlaceholder(typed)) return { ok: true, apiKey: typed };
  const stored = body.providerId ? getStored(body.providerId) : null;
  if (!stored?.apiKey) return { ok: true, apiKey: '' };
  if (!sameProviderEndpoint(stored.baseUrl, body.baseUrl)) {
    return {
      ok: false,
      result: { ok: false, message: 'Base URL 已更改，请重新填写 API Key 后再测试', error: 'API_KEY_REQUIRED' },
    };
  }
  return { ok: true, apiKey: stored.apiKey };
}
