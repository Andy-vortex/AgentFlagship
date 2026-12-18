import { classifyUsage } from '../supervisor/accounting.js';
import { createAnthropic } from '@ai-sdk/anthropic';
import { createOpenAI } from '@ai-sdk/openai';
import { generateText, streamText, type CoreUserMessage, type ImagePart, type TextPart } from 'ai';
import type {
  Attachment,
  ProviderConfig,
  ProviderType,
  TestProviderRequest,
  TestProviderResult,
  ThinkingLevel,
} from '@agent-office/shared';
import type { UploadManager } from '../uploads/upload-manager.js';
import { estimateTokenCount } from '../scanner/model-quota-tracker.js';

export interface AdaptiveModelResolution {
  modelId: string;
  switched: boolean;
  switchReason?: string;
}

type ProviderOptionsArg = Parameters<typeof streamText>[0]['providerOptions'];

function findCandidateModel(models: string[], matchers: RegExp[]): string | undefined {
  for (const matcher of matchers) {
    const found = models.find((m) => matcher.test(m));
    if (found) return found;
  }
  return undefined;
}

/**
 * 根据思考强度档位，在服务商已配置的模型池中安全切换更快或更深推理的变体模型
 */
export function resolveAdaptiveApiModel(
  provider: Pick<ProviderConfig, 'models'>,
  baseModelId: string,
  thinkingLevel?: ThinkingLevel
): AdaptiveModelResolution {
  if (!thinkingLevel || thinkingLevel === 'medium') {
    return { modelId: baseModelId, switched: false };
  }
  const pool = (provider.models ?? []).filter((m) => typeof m === 'string' && m.trim().length > 0);
  if (pool.length <= 1) {
    return { modelId: baseModelId, switched: false };
  }

  const lower = baseModelId.toLowerCase();

  if (thinkingLevel === 'high') {
    if (/deepseek-(chat|v3)/i.test(lower)) {
      const upgraded = findCandidateModel(pool, [/deepseek-reasoner/i, /deepseek-r1/i]);
      if (upgraded && upgraded !== baseModelId) {
        return {
          modelId: upgraded,
          switched: true,
          switchReason: `深度思考已自动升级模型：${baseModelId} → ${upgraded}`,
        };
      }
    }

    if (/gpt-4o-mini|gpt-4\.1-(mini|nano)|gpt-3\.5/i.test(lower)) {
      const upgraded = findCandidateModel(pool, [
        /\bo4-mini\b/i,
        /\bo3-mini\b/i,
        /\bo3\b/i,
        /\bgpt-5\b/i,
        /\bgpt-4\.1\b(?!-(mini|nano))/i,
        /\bgpt-4o\b(?!-mini)/i,
      ]);
      if (upgraded && upgraded !== baseModelId) {
        return {
          modelId: upgraded,
          switched: true,
          switchReason: `深度思考已自动升级模型：${baseModelId} → ${upgraded}`,
        };
      }
    }

    if (/haiku/i.test(lower)) {
      const upgraded = findCandidateModel(pool, [/sonnet/i, /opus/i]);
      if (upgraded && upgraded !== baseModelId) {
        return {
          modelId: upgraded,
          switched: true,
          switchReason: `深度思考已自动升级模型：${baseModelId} → ${upgraded}`,
        };
      }
    }

    if (/gemini.*flash/i.test(lower)) {
      const upgraded = findCandidateModel(pool, [/gemini.*pro/i]);
      if (upgraded && upgraded !== baseModelId) {
        return {
          modelId: upgraded,
          switched: true,
          switchReason: `深度思考已自动升级模型：${baseModelId} → ${upgraded}`,
        };
      }
    }
  }

  if (thinkingLevel === 'low') {
    if (/deepseek-(reasoner|r1)/i.test(lower)) {
      const downgraded = findCandidateModel(pool, [/deepseek-chat/i, /deepseek-v3/i]);
      if (downgraded && downgraded !== baseModelId) {
        return {
          modelId: downgraded,
          switched: true,
          switchReason: `快速响应已自动切换轻量模型：${baseModelId} → ${downgraded}`,
        };
      }
    }

    if (/opus/i.test(lower)) {
      const downgraded = findCandidateModel(pool, [/haiku/i, /sonnet/i]);
      if (downgraded && downgraded !== baseModelId) {
        return {
          modelId: downgraded,
          switched: true,
          switchReason: `快速响应已自动切换轻量模型：${baseModelId} → ${downgraded}`,
        };
      }
    }

    if (/(?:^|\/)(o1|o3|o4)(?:-|$)/i.test(lower)) {
      const downgraded = findCandidateModel(pool, [
        /gpt-4o-mini/i,
        /gpt-4\.1-mini/i,
        /gpt-4\.1-nano/i,
      ]);
      if (downgraded && downgraded !== baseModelId) {
        return {
          modelId: downgraded,
          switched: true,
          switchReason: `快速响应已自动切换轻量模型：${baseModelId} → ${downgraded}`,
        };
      }
    }
  }

  return { modelId: baseModelId, switched: false };
}

function extractCachedPromptTokens(usage: unknown, providerMetadata: unknown): number {
  const u = usage as Record<string, unknown> | undefined;
  const meta = providerMetadata as Record<string, Record<string, unknown>> | undefined;
  const details = u?.promptTokensDetails as Record<string, unknown> | undefined;
  const candidates = [
    u?.cachedPromptTokens,
    details?.cachedTokens,
    meta?.anthropic?.cacheReadInputTokens,
    meta?.openai?.cachedPromptTokens,
    meta?.google?.cachedContentTokenCount,
  ];
  for (const val of candidates) {
    if (typeof val === 'number' && Number.isFinite(val) && val > 0) {
      return Math.round(val);
    }
  }
  return 0;
}

/**
 * 仅对已验证原生支持扩展思考/推理强度的模型生成 providerOptions，避免非兼容代理接口报 400
 */
export function buildThinkingProviderOptions(
  providerType: ProviderType,
  modelId: string,
  thinkingLevel?: ThinkingLevel
): ProviderOptionsArg | undefined {
  if (!thinkingLevel) return undefined;
  const lower = (modelId || '').toLowerCase();

  if (providerType === 'anthropic') {
    const supportsExtendedThinking = /claude-(3-7|sonnet-4|opus-4|4-)/i.test(lower);
    if (supportsExtendedThinking && (thinkingLevel === 'medium' || thinkingLevel === 'high')) {
      return {
        anthropic: {
          thinking: {
            type: 'enabled',
            budgetTokens: thinkingLevel === 'high' ? 8192 : 2048,
          },
        },
      };
    }
    return undefined;
  }

  // OpenAI o1/o3/o4/gpt-5 系列推理模型原生支持 reasoningEffort
  if (/(?:^|\/)(o1|o3|o4|gpt-5)(?:-|$)/i.test(lower)) {
    return {
      openai: {
        reasoningEffort: thinkingLevel,
      },
    };
  }

  return undefined;
}

/** Upper bound for one connectivity test, end to end. */
export const PROVIDER_TEST_TIMEOUT_MS = 15_000;

const DEFAULT_OPENAI_FALLBACK_MODELS = [
  'gpt-4o',
  'gpt-4o-mini',
  'o3-mini',
  'deepseek-chat',
  'deepseek-reasoner',
];

const DEFAULT_ANTHROPIC_MODELS = [
  'claude-sonnet-4-20250514',
  'claude-3-7-sonnet-20250219',
  'claude-3-5-sonnet-20241022',
  'claude-3-5-haiku-20241022',
];

function normalizeBaseUrl(rawUrl: string, defaultUrl: string): string {
  const trimmed = (rawUrl || defaultUrl).trim().replace(/\/+$/, '');
  return trimmed || defaultUrl;
}

function normalizeOpenAIBaseUrl(rawUrl: string): string {
  const base = normalizeBaseUrl(rawUrl, 'https://api.openai.com/v1');
  if (/\/v\d+$/.test(base)) {
    return base;
  }
  return `${base}/v1`;
}

function normalizeAnthropicBaseUrl(rawUrl: string): string {
  const base = normalizeBaseUrl(rawUrl, 'https://api.anthropic.com');
  return base.endsWith('/v1') ? base : `${base}/v1`;
}

/**
 * 第三方大模型兼容路由器（OpenAI Compatible / Anthropic + 多模态支持）
 */
export class ProviderRouter {
  constructor(private readonly uploadManager: UploadManager) {}

  private createLanguageModel(provider: ProviderConfig, modelId: string) {
    if (provider.type === 'anthropic') {
      const anthropic = createAnthropic({
        baseURL: normalizeAnthropicBaseUrl(provider.baseUrl),
        apiKey: provider.apiKey,
      });
      return anthropic(modelId);
    }

    const openai = createOpenAI({
      baseURL: normalizeOpenAIBaseUrl(provider.baseUrl),
      apiKey: provider.apiKey,
      compatibility: 'compatible',
    });
    return openai(modelId);
  }

  /**
   * 探测第三方服务商连通性并尝试拉取模型列表
   */
  async testAndFetchModels(
    req: TestProviderRequest,
    resolvedApiKey?: string,
    timeoutMs = PROVIDER_TEST_TIMEOUT_MS
  ): Promise<TestProviderResult> {
    const apiKey = (resolvedApiKey ?? req.apiKey ?? '').trim();
    if (!apiKey) {
      return {
        ok: false,
        message: '未提供有效的 API Key',
        error: 'API Key is empty',
      };
    }

    const startedAt = Date.now();
    // One deadline for the whole test, including reading the body and the fallback probe.
    const signal = AbortSignal.timeout(timeoutMs);
    if (req.type === 'anthropic') {
      return this.testAnthropicProvider(req.baseUrl, apiKey, req.modelId, startedAt, signal);
    }
    return this.testOpenAICompatibleProvider(req.baseUrl, apiKey, req.modelId, startedAt, signal);
  }

  private async testOpenAICompatibleProvider(
    rawBaseUrl: string,
    apiKey: string,
    explicitModelId: string | undefined,
    startedAt: number,
    signal: AbortSignal
  ): Promise<TestProviderResult> {
    const baseUrl = normalizeOpenAIBaseUrl(rawBaseUrl);
    const modelsEndpoint = `${baseUrl}/models`;

    try {
      const res = await fetch(modelsEndpoint, {
        method: 'GET',
        headers: {
          Authorization: `Bearer ${apiKey}`,
          'Content-Type': 'application/json',
        },
        signal,
      });

      if (res.ok) {
        const payload = (await res.json()) as { data?: Array<{ id?: string }> };
        const models = (payload.data ?? [])
          .map((item) => item.id)
          .filter((id): id is string => typeof id === 'string' && id.length > 0);
        const uniqueModels = Array.from(new Set(models));
        const finalModels =
          uniqueModels.length > 0 ? uniqueModels : DEFAULT_OPENAI_FALLBACK_MODELS;

        return {
          ok: true,
          latencyMs: Date.now() - startedAt,
          models: finalModels,
          message: `连通成功，拉取到 ${finalModels.length} 个可用模型`,
        };
      }

      // 部分兼容接口不开放 /models，回退尝试最小化 chat completion 探针
      if (res.status === 404 || res.status === 405) {
        const probeModel = explicitModelId || 'gpt-4o-mini';
        const openai = createOpenAI({
          baseURL: baseUrl,
          apiKey,
          compatibility: 'compatible',
        });
        await generateText({
          model: openai(probeModel),
          prompt: 'ping',
          maxTokens: 4,
          maxRetries: 0,
          abortSignal: signal,
        });
        return {
          ok: true,
          latencyMs: Date.now() - startedAt,
          models: explicitModelId ? [explicitModelId] : DEFAULT_OPENAI_FALLBACK_MODELS,
          message: `连通成功（通过 ${probeModel} 探针验证）`,
        };
      }

      const errText = await res.text().catch(() => '');
      return {
        ok: false,
        latencyMs: Date.now() - startedAt,
        message: `服务端返回状态码 ${res.status}`,
        error: errText.slice(0, 300) || `HTTP ${res.status}`,
      };
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return {
        ok: false,
        latencyMs: Date.now() - startedAt,
        message: '无法连接目标服务商接口',
        error: msg,
      };
    }
  }

  private async testAnthropicProvider(
    rawBaseUrl: string,
    apiKey: string,
    explicitModelId: string | undefined,
    startedAt: number,
    signal: AbortSignal
  ): Promise<TestProviderResult> {
    const baseUrl = normalizeAnthropicBaseUrl(rawBaseUrl);

    try {
      const res = await fetch(`${baseUrl}/models`, {
        method: 'GET',
        headers: {
          'x-api-key': apiKey,
          'anthropic-version': '2023-06-01',
        },
        signal,
      });

      if (res.ok) {
        const payload = (await res.json()) as { data?: Array<{ id?: string }> };
        const models = (payload.data ?? [])
          .map((item) => item.id)
          .filter((id): id is string => typeof id === 'string' && id.length > 0);
        const finalModels = models.length > 0 ? models : DEFAULT_ANTHROPIC_MODELS;
        return {
          ok: true,
          latencyMs: Date.now() - startedAt,
          models: finalModels,
          message: `Anthropic 接口连通成功，共 ${finalModels.length} 个模型`,
        };
      }

      // 回退：使用 SDK 发送轻量消息验证 Key 有效性
      const probeModel = explicitModelId || DEFAULT_ANTHROPIC_MODELS[0];
      const anthropic = createAnthropic({
        baseURL: baseUrl,
        apiKey,
      });
      await generateText({
        model: anthropic(probeModel),
        prompt: 'ping',
        maxTokens: 4,
        maxRetries: 0,
        abortSignal: signal,
      });
      return {
        ok: true,
        latencyMs: Date.now() - startedAt,
        models: DEFAULT_ANTHROPIC_MODELS,
        message: `Anthropic 连通验证成功（模型 ${probeModel}）`,
      };
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return {
        ok: false,
        latencyMs: Date.now() - startedAt,
        message: 'Anthropic 服务商连通失败',
        error: msg,
      };
    }
  }

  /**
   * 调用第三方模型执行文本/多模态推理（支持流式与非流式、动态思考强度与自动降级重试，并上报用量与限流头遥测）
   */
  async generateResponse(params: {
    provider: ProviderConfig;
    modelId: string;
    thinkingLevel?: ThinkingLevel;
    lockModelId?: boolean;
    systemPrompt: string;
    userPrompt: string;
    attachments?: Attachment[];
    onEffectiveModel?: (resolution: AdaptiveModelResolution) => void;
    onChunk?: (chunk: string) => void;
    onTelemetry?: (telemetry: {
      measurement?: 'api'|'mixed'|'estimated';
      promptTokens?: number;
      completionTokens?: number;
      totalTokens?: number;
      cachedPromptTokens?: number;
      responseHeaders?: Record<string, string>;
    }) => void;
    abortSignal?: AbortSignal;
  }): Promise<string> {
    const resolution = params.lockModelId
      ? { modelId: params.modelId, switched: false }
      : resolveAdaptiveApiModel(params.provider, params.modelId, params.thinkingLevel);
    params.onEffectiveModel?.(resolution);

    const model = this.createLanguageModel(params.provider, resolution.modelId);
    const providerOptions = buildThinkingProviderOptions(
      params.provider.type,
      resolution.modelId,
      params.thinkingLevel
    );
    const formatted = await this.uploadManager.formatAttachmentsForApi(params.attachments ?? []);

    const fullTextPrompt = formatted.textContext
      ? `${params.userPrompt}\n\n---\n${formatted.textContext}`
      : params.userPrompt;

    const contentParts: Array<TextPart | ImagePart> = [{ type: 'text', text: fullTextPrompt }];
    for (const img of formatted.images) {
      contentParts.push({
        type: 'image',
        image: img.base64DataUrl,
        mimeType: img.mimeType,
      });
    }

    const userMessage: CoreUserMessage = {
      role: 'user',
      content: contentParts,
    };

    const normalizeHeaders = (rawHeaders: unknown): Record<string, string> | undefined => {
      if (!rawHeaders || typeof rawHeaders !== 'object') return undefined;
      const out: Record<string, string> = {};
      if (typeof (rawHeaders as Headers).forEach === 'function') {
        (rawHeaders as Headers).forEach((val, key) => {
          out[key.toLowerCase()] = String(val);
        });
      } else {
        for (const [key, val] of Object.entries(rawHeaders as Record<string, unknown>)) {
          if (typeof val === 'string' || typeof val === 'number') {
            out[key.toLowerCase()] = String(val);
          }
        }
      }
      return Object.keys(out).length > 0 ? out : undefined;
    };

    if (params.onChunk) {
      let emittedBytes = 0;
      const executeStream = async (opts?: ProviderOptionsArg): Promise<string> => {
        const result = streamText({
          model,
          system: params.systemPrompt,
          messages: [userMessage],
          maxRetries: 1,
          abortSignal: params.abortSignal,
          ...(opts ? { providerOptions: opts } : {}),
        });

        let fullOutput = '';
        for await (const part of result.fullStream) {
          if (part.type === 'text-delta') {
            fullOutput += part.textDelta;
            emittedBytes += part.textDelta.length;
            params.onChunk?.(part.textDelta);
          } else if (part.type === 'error') {
            const err =
              part.error instanceof Error ? part.error : new Error(String(part.error));
            throw err;
          }
        }

        if (params.onTelemetry) {
          try {
            const telemetryRace = Promise.allSettled([
              Promise.resolve(result.usage),
              Promise.resolve((result as unknown as { response?: unknown }).response),
              Promise.resolve((result as unknown as { providerMetadata?: unknown }).providerMetadata),
            ]);
            const timeoutRace = new Promise<null>((resolve) =>
              setTimeout(() => resolve(null), 1500)
            );
            const settled = await Promise.race([telemetryRace, timeoutRace]);
            if (Array.isArray(settled)) {
              const [usageRes, responseRes, metaRes] = settled;
              const usage = usageRes.status === 'fulfilled' ? usageRes.value : undefined;
              const resp =
                responseRes.status === 'fulfilled'
                  ? (responseRes.value as { headers?: unknown } | undefined)
                  : undefined;
              const providerMetadata = metaRes?.status === 'fulfilled' ? metaRes.value : undefined;
              const estPrompt = estimateTokenCount(`${params.systemPrompt}\n${fullTextPrompt}`);
              const estComp = estimateTokenCount(fullOutput);
              const promptTokens =
                typeof usage?.promptTokens === 'number' && usage.promptTokens > 0
                  ? usage.promptTokens
                  : estPrompt;
              const completionTokens =
                typeof usage?.completionTokens === 'number' && usage.completionTokens > 0
                  ? usage.completionTokens
                  : estComp;
              const totalTokens =
                typeof usage?.totalTokens === 'number' && usage.totalTokens > 0
                  ? usage.totalTokens
                  : promptTokens + completionTokens;
              const cachedPromptTokens = extractCachedPromptTokens(usage, providerMetadata);
              params.onTelemetry({
                measurement: classifyUsage(usage), promptTokens,
                completionTokens,
                totalTokens,
                ...(cachedPromptTokens > 0 ? { cachedPromptTokens } : {}),
                responseHeaders: normalizeHeaders(resp?.headers),
              });
            } else {
              const promptTokens = estimateTokenCount(`${params.systemPrompt}\n${fullTextPrompt}`);
              const completionTokens = estimateTokenCount(fullOutput);
              params.onTelemetry({
                measurement: 'estimated', promptTokens,
                completionTokens,
                totalTokens: promptTokens + completionTokens,
              });
            }
          } catch {
            // 忽略遥测解析异常，避免影响主输出流
          }
        }

        return fullOutput;
      };

      try {
        return await executeStream(providerOptions);
      } catch (err) {
        const errMsg = err instanceof Error ? err.message : String(err);
        const isNetworkError =
          /ECONNREFUSED|ENOTFOUND|ETIMEDOUT|Cannot connect to API|fetch failed/i.test(errMsg);
        // 若尚未输出任何文本、非网络连接异常，且携带了扩展思考参数被接口拒绝，自动退化为标准请求重试一次
        if (
          emittedBytes === 0 &&
          providerOptions &&
          !isNetworkError &&
          !params.abortSignal?.aborted
        ) {
          return await executeStream(undefined);
        }
        throw err;
      }
    }

    const executeNonStream = async (opts?: ProviderOptionsArg) => {
      return generateText({
        model,
        system: params.systemPrompt,
        messages: [userMessage],
        maxRetries: 1,
        abortSignal: params.abortSignal,
        ...(opts ? { providerOptions: opts } : {}),
      });
    };

    let result: Awaited<ReturnType<typeof generateText>>;
    try {
      result = await executeNonStream(providerOptions);
    } catch (err) {
      const errMsg = err instanceof Error ? err.message : String(err);
      const isNetworkError =
        /ECONNREFUSED|ENOTFOUND|ETIMEDOUT|Cannot connect to API|fetch failed/i.test(errMsg);
      if (providerOptions && !isNetworkError && !params.abortSignal?.aborted) {
        result = await executeNonStream(undefined);
      } else {
        throw err;
      }
    }

    if (params.onTelemetry) {
      try {
        const resp = (result as unknown as { response?: { headers?: unknown } }).response;
        const estPrompt = estimateTokenCount(`${params.systemPrompt}\n${fullTextPrompt}`);
        const estComp = estimateTokenCount(result.text);
        const promptTokens =
          typeof result.usage?.promptTokens === 'number' && result.usage.promptTokens > 0
            ? result.usage.promptTokens
            : estPrompt;
        const completionTokens =
          typeof result.usage?.completionTokens === 'number' && result.usage.completionTokens > 0
            ? result.usage.completionTokens
            : estComp;
        const totalTokens =
          typeof result.usage?.totalTokens === 'number' && result.usage.totalTokens > 0
            ? result.usage.totalTokens
            : promptTokens + completionTokens;
        const cachedPromptTokens = extractCachedPromptTokens(
          result.usage,
          (result as unknown as { providerMetadata?: unknown }).providerMetadata
        );
        params.onTelemetry({
          measurement: classifyUsage(result.usage), promptTokens,
          completionTokens,
          totalTokens,
          ...(cachedPromptTokens > 0 ? { cachedPromptTokens } : {}),
          responseHeaders: normalizeHeaders(resp?.headers),
        });
      } catch {
        // ignore
      }
    }

    return result.text;
  }
}
