import type {
  AgentInfo,
  AgentModelQuota,
  AgentQuotaSource,
  CustomAgentConfig,
  ProviderConfig,
  ThreadNode,
} from '@agent-office/shared';
import { UI_TERMS } from '../components/uiNames.ts';

const FALLBACK_CLI_MODELS: Record<string, { modelId: string; limitTokens: number }> = {
  claude: { modelId: 'claude-sonnet-4', limitTokens: 200_000 },
  codex: { modelId: 'o4-mini', limitTokens: 200_000 },
  opencode: { modelId: 'opencode-default', limitTokens: 128_000 },
  aider: { modelId: 'claude-3-7-sonnet', limitTokens: 128_000 },
  antigravity: { modelId: 'gemini-2.5-pro', limitTokens: 1_000_000 },
  grok: { modelId: 'grok-4', limitTokens: 256_000 },
};

function inferFallbackLimit(modelId: string): number {
  const lower = modelId.toLowerCase();
  if (lower.includes('claude')) return 200_000;
  if (lower.includes('gpt-5') || lower.includes('gpt-6')) return 256_000;
  if (lower.includes('o3') || lower.includes('o4')) return 200_000;
  if (lower.includes('gemini')) return 1_000_000;
  if (lower.includes('grok-4')) return 256_000;
  if (lower.includes('grok')) return 131_072;
  return 128_000;
}

/**
 * 格式化 Token 数量（例如 184200 -> 184.2k，1200000 -> 1.2M）
 */
export function formatTokenCount(tokens?: number): string {
  if (tokens === undefined || !Number.isFinite(tokens)) return '--';
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(2)}M`;
  if (tokens >= 1_000) return `${(tokens / 1_000).toFixed(1)}k`;
  return String(Math.max(0, Math.round(tokens)));
}

/**
 * 提取适合紧凑展示的简短模型名称，同时保留清晰辨识度
 */
export function formatShortModelName(modelId: string): string {
  const trimmed = (modelId || '').trim();
  if (!trimmed || trimmed === 'default-model' || trimmed === 'default') return UI_TERMS.defaultModel;
  // 去掉日期后缀，例如 claude-sonnet-4-20250514 -> claude-sonnet-4
  const withoutDate = trimmed.replace(/-\d{8}$/, '');
  if (withoutDate.length <= 24) return withoutDate;
  const parts = withoutDate.split('/');
  const tail = parts[parts.length - 1];
  if (tail.length <= 24) return tail;
  return `${tail.slice(0, 21)}...`;
}

/**
 * 格式化累计已用用量文案（例如 0 词元 / 420 词元 / 12.4k 词元 / 1.20M 词元）。
 */
export function formatUsedTokensLabel(usedTokens?: number): string {
  if (usedTokens === undefined || !Number.isFinite(usedTokens)) return `0 ${UI_TERMS.usageUnit}`;
  return `${formatTokenCount(Math.max(0, Math.round(usedTokens)))} ${UI_TERMS.usageUnit}`;
}

/**
 * 根据累计 Token 用量与运行态返回统一视觉色阶与语义状态（无限额实时统计模式）
 */
export function getUsageVisualTone(
  usedTokens?: number,
  isBusy = false,
): {
  level: 'active' | 'used' | 'idle';
  color: string;
  barColor: string;
  statusText: string;
} {
  if (isBusy) {
    return {
      level: 'active',
      color: '#38BDF8',
      barColor: '#38BDF8',
      statusText: '实时消耗中',
    };
  }
  if (usedTokens !== undefined && usedTokens > 0) {
    return {
      level: 'used',
      color: '#10B981',
      barColor: '#10B981',
      statusText: '无限额 · 实时统计',
    };
  }
  return {
    level: 'idle',
    color: '#94A3B8',
    barColor: '#64748B',
    statusText: '待命 · 无限额',
  };
}

/**
 * 根据剩余额度百分比返回视觉色阶与语义状态（向后兼容保留）
 */
export function getQuotaVisualTone(percent?: number): {
  color: string;
  barColor: string;
  level: 'healthy' | 'low' | 'critical' | 'unknown';
  statusText: string;
} {
  if (percent === undefined || !Number.isFinite(percent)) {
    return {
      color: '#94A3B8',
      barColor: '#64748B',
      level: 'unknown',
      statusText: '实时同步',
    };
  }
  if (percent < 15) {
    return {
      color: '#EF4444',
      barColor: '#EF4444',
      level: 'critical',
      statusText: '额度告急',
    };
  }
  if (percent < 35) {
    return {
      color: '#F59E0B',
      barColor: '#F59E0B',
      level: 'low',
      statusText: '额度偏低',
    };
  }
  return {
    color: '#10B981',
    barColor: '#10B981',
    level: 'healthy',
    statusText: '额度充裕',
  };
}

/**
 * 额度来源中文说明
 */
export function getQuotaSourceLabel(source?: AgentQuotaSource): string {
  switch (source) {
    case 'live-api':
      return '实时余额';
    case 'rate-limit-header':
      return '限流头同步';
    case 'cli-config':
      return '本机配置';
    case 'pty-parsed':
      return '终端实时估算';
    case 'session-budget':
    default:
      return '会话窗口预算';
  }
}

/**
 * 格式化重置时间倒计时
 */
export function formatResetCountdown(resetAt?: number): string | null {
  if (!resetAt || !Number.isFinite(resetAt)) return null;
  const diffMs = resetAt - Date.now();
  if (diffMs <= 0) return '即将重置';
  const secs = Math.ceil(diffMs / 1000);
  if (secs < 60) return `${secs}s 后重置`;
  const mins = Math.floor(secs / 60);
  const remSecs = secs % 60;
  if (mins < 60) return `${mins}m${remSecs > 0 ? `${remSecs}s` : ''} 后重置`;
  const hours = Math.floor(mins / 60);
  return `${hours}h${mins % 60}m 后重置`;
}

/**
 * 解析 Agent 当前使用模型与剩余额度：
 * - 优先使用后端返回的 agent.quota 或 thread.quota
 * - 若旧内核尚未提供 quota 字段，则结合 agent/provider/threads/ptyBuffers 无缝降级估算
 */
export function resolveAgentQuota(params: {
  agent?: AgentInfo;
  thread?: ThreadNode;
  providers: ProviderConfig[];
  customAgents: CustomAgentConfig[];
  threads: ThreadNode[];
  ptyBuffers: Record<string, string>;
}): AgentModelQuota {
  const { agent, thread, providers, customAgents, threads, ptyBuffers } = params;

  if (agent?.quota) {
    return agent.quota;
  }
  if (thread?.quota) {
    return thread.quota;
  }

  const targetId = agent?.id || thread?.agentId || 'claude';
  const custom = customAgents.find((c) => c.id === targetId || c.name === targetId);
  const provider = custom
    ? providers.find((p) => p.id === custom.providerId)
    : agent?.providerId
      ? providers.find((p) => p.id === agent.providerId)
      : undefined;

  const cliFallback = FALLBACK_CLI_MODELS[targetId];
  let modelId =
    thread?.modelId ||
    agent?.modelId ||
    custom?.modelId ||
    provider?.selectedModel ||
    cliFallback?.modelId ||
    'default-model';
  const limitTokens = cliFallback?.limitTokens ?? inferFallbackLimit(modelId);

  // 汇聚该 Agent 最近 4 个线程的末尾 8KB 终端日志以做前向兼容解析
  const agentThreads = threads
    .filter((t) => t.agentId === targetId)
    .slice(-4);
  let combinedLog = '';
  for (const t of agentThreads) {
    const buf = ptyBuffers[t.id] || t.logSnapshot || '';
    if (buf) combinedLog += `\n${buf.length > 8000 ? buf.slice(-8000) : buf}`;
  }

  const cleanLog = combinedLog.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '');
  let parsedTokens: number | undefined;
  let source: AgentQuotaSource = agent?.kind === 'cli' ? 'cli-config' : 'session-budget';

  if (cleanLog.trim()) {
    const modelMatches = Array.from(
      cleanLog.matchAll(/(?:^|\s)model(?:\s*[:=]\s*|\s+)([a-zA-Z0-9._/-]{3,64})/gi)
    );
    const lastModel = modelMatches[modelMatches.length - 1]?.[1]?.replace(/[.,;:'"]+$/, '');
    if (lastModel && !['is', 'to', 'the', 'name', 'default'].includes(lastModel.toLowerCase())) {
      modelId = lastModel;
    }

    const pctMatches = Array.from(
      cleanLog.matchAll(
        /(?:remaining|quota|allowance|剩余(?:额度)?)\s*[:=]?\s*(\d{1,3}(?:\.\d+)?)\s*%/gi
      )
    );
    const lastPct = pctMatches[pctMatches.length - 1]?.[1];
    if (lastPct !== undefined) {
      const val = Number(lastPct);
      if (Number.isFinite(val)) {
        source = 'pty-parsed';
      }
    }

    const tokMatches = Array.from(
      cleanLog.matchAll(
        /(?:tokens?\s*used|total\s*tokens?|已用\s*tokens?)\s*[:=]?\s*([\d,.]+)\s*([kKmM])?/gi
      )
    );
    const lastTok = tokMatches[tokMatches.length - 1];
    if (lastTok?.[1]) {
      const num = Number(lastTok[1].replace(/,/g, ''));
      const unit = (lastTok[2] || '').toLowerCase();
      if (Number.isFinite(num)) {
        parsedTokens = Math.round(
          unit === 'k' ? num * 1_000 : unit === 'm' ? num * 1_000_000 : num
        );
        source = 'pty-parsed';
      }
    }
  }

  const usedTokens =
    parsedTokens ?? (cleanLog.trim() ? Math.max(1, Math.round(cleanLog.trim().length / 4)) : 0);

  return {
    modelId,
    unlimited: true,
    limitTokens,
    usedTokens,
    source,
    updatedAt: thread?.updatedAt ?? Date.now(),
  };
}
