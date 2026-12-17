import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import type {
  AgentModelQuota,
  CustomAgentConfig,
  ProviderConfig,
  ThinkingLevel,
} from '@agent-office/shared';
import { getAgentHubRootDir } from '../db/database.js';
import { DENY_ALL_SOURCES, type SourceGate } from './external-sources.js';

export interface ApiUsageTelemetry {
  promptTokens?: number;
  completionTokens?: number;
  totalTokens?: number;
  responseHeaders?: Record<string, string>;
}

interface InternalQuotaRecord {
  modelId: string;
  unlimited: boolean;
  remainingPercent?: number;
  remainingTokens?: number;
  limitTokens: number;
  usedTokens: number;
  promptTokens: number;
  completionTokens: number;
  remainingLabel?: string;
  resetAt?: number;
  thinkingLevel?: ThinkingLevel;
  source: AgentModelQuota['source'];
  updatedAt: number;
  hasLiveBalanceLabel?: boolean;
}

/**
 * 估算中英文混合文本 Token 数（CJK 字符按 1.5 token 计，其余字符按 4 chars ≈ 1 token 计）
 */
export function estimateTokenCount(text: string): number {
  if (!text) return 0;
  const clean = text.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '');
  if (!clean.trim()) return 0;
  let cjkCount = 0;
  for (let i = 0; i < clean.length; i += 1) {
    const code = clean.charCodeAt(i);
    if (
      (code >= 0x4e00 && code <= 0x9fff) ||
      (code >= 0x3400 && code <= 0x4dbf) ||
      (code >= 0x3000 && code <= 0x303f) ||
      (code >= 0xff00 && code <= 0xffef)
    ) {
      cjkCount += 1;
    }
  }
  const nonCjkCount = Math.max(0, clean.length - cjkCount);
  return Math.max(1, Math.round(cjkCount * 1.5 + nonCjkCount / 4));
}

const DEFAULT_CLI_MODELS: Record<string, { modelId: string; limitTokens: number }> = {
  claude: { modelId: 'claude-sonnet-4-20250514', limitTokens: 200_000 },
  codex: { modelId: 'o4-mini', limitTokens: 200_000 },
  opencode: { modelId: 'opencode-default', limitTokens: 128_000 },
  aider: { modelId: 'claude-3-7-sonnet', limitTokens: 128_000 },
  antigravity: { modelId: 'gemini-2.5-pro', limitTokens: 1_000_000 },
  grok: { modelId: 'grok-4', limitTokens: 256_000 },
  cursor: { modelId: 'claude-sonnet-4', limitTokens: 200_000 },
  codebuddy: { modelId: 'deepseek-v3', limitTokens: 128_000 },
  gemini: { modelId: 'gemini-2.5-pro', limitTokens: 1_000_000 },
  qwen: { modelId: 'qwen3-coder-plus', limitTokens: 256_000 },
  kimi: { modelId: 'kimi-k2', limitTokens: 256_000 },
  copilot: { modelId: 'claude-sonnet-4', limitTokens: 200_000 },
};

function inferModelContextLimit(modelId: string): number {
  const lower = modelId.toLowerCase();
  if (lower.includes('claude')) return 200_000;
  if (lower.includes('gpt-5') || lower.includes('gpt-6')) return 256_000;
  if (lower.includes('o3') || lower.includes('o4')) return 200_000;
  if (lower.includes('gpt-4o') || lower.includes('gpt-4.1')) return 128_000;
  if (lower.includes('gemini')) return 1_000_000;
  if (lower.includes('grok-4')) return 256_000;
  if (lower.includes('grok')) return 131_072;
  if (lower.includes('qwen')) return 256_000;
  if (lower.includes('kimi') || lower.includes('moonshot')) return 256_000;
  if (lower.includes('deepseek')) return 128_000;
  return 128_000;
}

function clampPercent(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(100, Math.round(value * 10) / 10));
}

function parseHeaderNumber(
  headers: Record<string, string>,
  candidates: string[]
): number | undefined {
  for (const key of candidates) {
    const raw = headers[key.toLowerCase()];
    if (!raw) continue;
    const num = Number(raw);
    if (Number.isFinite(num) && num >= 0) return num;
  }
  return undefined;
}

function parseResetTimestamp(raw?: string): number | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim();
  if (!trimmed) return undefined;

  // ISO 日期格式（例如 Anthropic reset header）
  const isoMs = Date.parse(trimmed);
  if (!Number.isNaN(isoMs)) return isoMs;

  // 相对时长格式（例如 OpenAI "12s", "4m30s", "1h2m"）
  let totalMs = 0;
  const hourMatch = trimmed.match(/(\d+(?:\.\d+)?)h/i);
  const minMatch = trimmed.match(/(\d+(?:\.\d+)?)m(?!s)/i);
  const secMatch = trimmed.match(/(\d+(?:\.\d+)?)s/i);
  const msMatch = trimmed.match(/(\d+(?:\.\d+)?)ms/i);
  if (hourMatch) totalMs += Number(hourMatch[1]) * 3_600_000;
  if (minMatch) totalMs += Number(minMatch[1]) * 60_000;
  if (secMatch) totalMs += Number(secMatch[1]) * 1_000;
  if (msMatch) totalMs += Number(msMatch[1]);
  if (totalMs > 0) return Date.now() + totalMs;

  return undefined;
}

function parseTokenScale(rawNumber: string, suffix?: string): number {
  const num = Number(rawNumber.replace(/,/g, ''));
  if (!Number.isFinite(num)) return 0;
  const unit = (suffix ?? '').toLowerCase();
  if (unit === 'k') return Math.round(num * 1_000);
  if (unit === 'm') return Math.round(num * 1_000_000);
  return Math.round(num);
}

/**
 * 智能体底层模型探测与剩余额度追踪器：
 * - 只读取非敏感配置字段（model / autoCompactWindow），绝不接触或暴露 API Key / Token
 * - 实时聚合 HTTP 限流响应头、第三方余额接口、Token 用量与 CLI 终端流遥测
 */
export class ModelQuotaTracker {
  private readonly records = new Map<string, InternalQuotaRecord>();
  private readonly persistPath: string;
  private persistTimer: ReturnType<typeof setTimeout> | null = null;
  private readonly homeDir?: string;
  private readonly canRead: SourceGate;

  /**
   * 其他 CLI 的配置文件只在用户对相应来源点了同意后才会打开；未传 canRead 时一律不读，使用默认模型。
   */
  constructor(persistPath?: string, options?: { homeDir?: string; canRead?: SourceGate }) {
    this.persistPath = persistPath ?? path.join(getAgentHubRootDir(), 'quota-usage.json');
    this.homeDir = options?.homeDir;
    this.canRead = options?.canRead ?? DENY_ALL_SOURCES;
    this.loadPersistedUsage();
  }

  private loadPersistedUsage(): void {
    try {
      if (!fs.existsSync(this.persistPath)) return;
      const raw = fs.readFileSync(this.persistPath, 'utf8');
      const parsed = JSON.parse(raw) as Record<
        string,
        Partial<{
          modelId: string;
          usedTokens: number;
          promptTokens: number;
          completionTokens: number;
          thinkingLevel: ThinkingLevel;
          source: AgentModelQuota['source'];
          updatedAt: number;
        }>
      >;
      if (!parsed || typeof parsed !== 'object') return;
      for (const [agentId, item] of Object.entries(parsed)) {
        if (!item || typeof item !== 'object') continue;
        const usedTokens =
          typeof item.usedTokens === 'number' && Number.isFinite(item.usedTokens)
            ? Math.max(0, Math.round(item.usedTokens))
            : 0;
        const promptTokens =
          typeof item.promptTokens === 'number' && Number.isFinite(item.promptTokens)
            ? Math.max(0, Math.round(item.promptTokens))
            : 0;
        const completionTokens =
          typeof item.completionTokens === 'number' && Number.isFinite(item.completionTokens)
            ? Math.max(0, Math.round(item.completionTokens))
            : 0;
        const modelId =
          typeof item.modelId === 'string' && item.modelId.trim()
            ? item.modelId.trim()
            : DEFAULT_CLI_MODELS[agentId]?.modelId || 'default-model';
        this.records.set(agentId, {
          modelId,
          unlimited: true,
          limitTokens:
            DEFAULT_CLI_MODELS[agentId]?.limitTokens ?? inferModelContextLimit(modelId),
          usedTokens,
          promptTokens,
          completionTokens,
          ...(item.thinkingLevel ? { thinkingLevel: item.thinkingLevel } : {}),
          source: item.source ?? (DEFAULT_CLI_MODELS[agentId] ? 'cli-config' : 'session-budget'),
          updatedAt: typeof item.updatedAt === 'number' ? item.updatedAt : Date.now(),
        });
      }
    } catch {
      // 忽略损坏的用量持久化文件
    }
  }

  flushPersistence(): void {
    if (this.persistTimer) {
      clearTimeout(this.persistTimer);
      this.persistTimer = null;
    }
    try {
      const dir = path.dirname(this.persistPath);
      if (!fs.existsSync(dir)) {
        fs.mkdirSync(dir, { recursive: true });
      }
      const snapshot: Record<string, unknown> = {};
      for (const [agentId, rec] of this.records.entries()) {
        if (rec.usedTokens <= 0 && rec.promptTokens <= 0 && rec.completionTokens <= 0) {
          continue;
        }
        snapshot[agentId] = {
          modelId: rec.modelId,
          usedTokens: rec.usedTokens,
          promptTokens: rec.promptTokens,
          completionTokens: rec.completionTokens,
          ...(rec.thinkingLevel ? { thinkingLevel: rec.thinkingLevel } : {}),
          source: rec.source,
          updatedAt: rec.updatedAt,
        };
      }
      fs.writeFileSync(this.persistPath, JSON.stringify(snapshot, null, 2), 'utf8');
    } catch {
      // 忽略磁盘写入异常
    }
  }

  private schedulePersist(): void {
    if (this.persistTimer) return;
    this.persistTimer = setTimeout(() => {
      this.persistTimer = null;
      this.flushPersistence();
    }, 300);
    if (typeof this.persistTimer.unref === 'function') {
      this.persistTimer.unref();
    }
  }

  private ensureRecord(agentId: string, fallbackModel?: string): InternalQuotaRecord {
    const existing = this.records.get(agentId);
    if (existing) return existing;

    const defaults = DEFAULT_CLI_MODELS[agentId];
    const modelId = fallbackModel || defaults?.modelId || 'default-model';
    const limitTokens = defaults?.limitTokens ?? inferModelContextLimit(modelId);
    const created: InternalQuotaRecord = {
      modelId,
      unlimited: true,
      limitTokens,
      usedTokens: 0,
      promptTokens: 0,
      completionTokens: 0,
      source: defaults ? 'cli-config' : 'session-budget',
      updatedAt: Date.now(),
    };
    this.records.set(agentId, created);
    return created;
  }

  private recomputeBudgetDerivedFields(rec: InternalQuotaRecord): void {
    // 无限额模式不伪造百分比余量；仅当接入真实余额或限流头时维持对应数值
    if (rec.limitTokens > 0 && rec.source === 'rate-limit-header' && rec.remainingTokens !== undefined) {
      rec.remainingPercent = clampPercent((rec.remainingTokens / rec.limitTokens) * 100);
      if (!rec.hasLiveBalanceLabel) {
        rec.remainingLabel = `${rec.remainingPercent}%`;
      }
    }
  }

  /**
   * 探测本机已安装 CLI 的非敏感模型配置（仅提取白名单字段）
   */
  probeLocalCliModels(): void {
    const home = this.homeDir ?? os.homedir();
    const now = Date.now();

    // 1. Claude Code (~/.claude/settings.json -> model, autoCompactWindow)
    let claudeModel = process.env.ANTHROPIC_MODEL || DEFAULT_CLI_MODELS.claude.modelId;
    let claudeWindow = DEFAULT_CLI_MODELS.claude.limitTokens;
    const claudeSettingsPath = path.join(home, '.claude', 'settings.json');
    try {
      if (this.canRead('claude') && fs.existsSync(claudeSettingsPath)) {
        const raw = fs.readFileSync(claudeSettingsPath, 'utf8');
        const parsed = JSON.parse(raw) as { model?: unknown; autoCompactWindow?: unknown };
        if (typeof parsed.model === 'string' && parsed.model.trim()) {
          claudeModel = parsed.model.trim();
        }
        if (typeof parsed.autoCompactWindow === 'number' && parsed.autoCompactWindow > 1000) {
          claudeWindow = parsed.autoCompactWindow;
        }
      }
    } catch {
      // 忽略配置文件格式或权限问题
    }
    this.applyCliConfigProbe('claude', claudeModel, claudeWindow, now);

    // 2. Codex CLI (~/.codex/config.toml -> model = "...")
    let codexModel = process.env.OPENAI_MODEL || DEFAULT_CLI_MODELS.codex.modelId;
    const codexConfigPath = path.join(home, '.codex', 'config.toml');
    try {
      if (this.canRead('codex') && fs.existsSync(codexConfigPath)) {
        const raw = fs.readFileSync(codexConfigPath, 'utf8');
        const match = raw.match(/^\s*model\s*=\s*["']([^"']+)["']/m);
        if (match?.[1]?.trim()) {
          codexModel = match[1].trim();
        }
      }
    } catch {
      // ignore
    }
    this.applyCliConfigProbe(
      'codex',
      codexModel,
      inferModelContextLimit(codexModel),
      now
    );

    // 3. OpenCode (~/.config/opencode/config.json 或 opencode.json -> model)
    let opencodeModel = DEFAULT_CLI_MODELS.opencode.modelId;
    for (const candidate of this.canRead('opencode') ? [
      path.join(home, '.config', 'opencode', 'config.json'),
      path.join(home, '.config', 'opencode', 'opencode.json'),
    ] : []) {
      try {
        if (fs.existsSync(candidate)) {
          const raw = fs.readFileSync(candidate, 'utf8');
          const parsed = JSON.parse(raw) as { model?: unknown };
          if (typeof parsed.model === 'string' && parsed.model.trim()) {
            opencodeModel = parsed.model.trim();
            break;
          }
        }
      } catch {
        // ignore
      }
    }
    this.applyCliConfigProbe(
      'opencode',
      opencodeModel,
      inferModelContextLimit(opencodeModel),
      now
    );

    // 4. Aider (~/.aider.conf.yml -> model:)
    let aiderModel = DEFAULT_CLI_MODELS.aider.modelId;
    const aiderConfPath = path.join(home, '.aider.conf.yml');
    try {
      if (this.canRead('aider') && fs.existsSync(aiderConfPath)) {
        const raw = fs.readFileSync(aiderConfPath, 'utf8');
        const match = raw.match(/^\s*model\s*:\s*["']?([^\s"'#]+)["']?/m);
        if (match?.[1]?.trim()) {
          aiderModel = match[1].trim();
        }
      }
    } catch {
      // ignore
    }
    this.applyCliConfigProbe(
      'aider',
      aiderModel,
      inferModelContextLimit(aiderModel),
      now
    );

    // 5. Antigravity CLI (~/.gemini/antigravity-cli/settings.json 或 magpie-settings.json)
    let agyModel = process.env.ANTIGRAVITY_MODEL || '';
    const agyDir = path.join(home, '.gemini', 'antigravity-cli');
    for (const filename of this.canRead('antigravity') ? ['settings.json', 'magpie-settings.json'] : []) {
      if (agyModel) break;
      const candidate = path.join(agyDir, filename);
      try {
        if (!fs.existsSync(candidate)) continue;
        const raw = fs.readFileSync(candidate, 'utf8');
        const parsed = JSON.parse(raw) as { model?: unknown; defaultModel?: unknown };
        if (typeof parsed.model === 'string' && parsed.model.trim()) {
          agyModel = parsed.model.trim();
        } else if (typeof parsed.defaultModel === 'string' && parsed.defaultModel.trim()) {
          agyModel = parsed.defaultModel.trim();
        }
      } catch {
        // ignore
      }
    }
    if (!agyModel) {
      agyModel = DEFAULT_CLI_MODELS.antigravity.modelId;
    }
    this.applyCliConfigProbe(
      'antigravity',
      agyModel,
      inferModelContextLimit(agyModel),
      now
    );

    // 6. Grok CLI (~/.grok/config.toml [models].default 或 ~/.grok/settings.json)
    let grokModel = process.env.GROK_MODEL || '';
    let grokContextWindow = 0;
    const grokConfigPath = path.join(home, '.grok', 'config.toml');
    const grokSettingsPath = path.join(home, '.grok', 'settings.json');
    try {
      if (!this.canRead('grok')) {
        // 未同意：不打开 Grok CLI 的配置
      } else if (fs.existsSync(grokConfigPath)) {
        const raw = fs.readFileSync(grokConfigPath, 'utf8');
        if (!grokModel) {
          const modelsStart = raw.match(/^\s*\[models\]\s*$/m);
          if (modelsStart && modelsStart.index !== undefined) {
            const rest = raw.slice(modelsStart.index + modelsStart[0].length);
            const nextSec = rest.search(/^\s*\[/m);
            const modelsSection = nextSec >= 0 ? rest.slice(0, nextSec) : rest;
            const defMatch = modelsSection.match(/^\s*default\s*=\s*["']([^"']+)["']/m);
            if (defMatch?.[1]?.trim()) {
              grokModel = defMatch[1].trim();
            }
          }
          if (!grokModel) {
            const headerIdx = raw.search(/^\s*\[/m);
            const topSection = headerIdx >= 0 ? raw.slice(0, headerIdx) : raw;
            const topMatch = topSection.match(/^\s*(?:default|model)\s*=\s*["']([^"']+)["']/m);
            if (topMatch?.[1]?.trim()) {
              grokModel = topMatch[1].trim();
            }
          }
        }
        if (grokModel) {
          const escaped = grokModel.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
          const secMatch = raw.match(new RegExp(`^\\s*\\[model\\."${escaped}"\\]\\s*$`, 'm'));
          if (secMatch && secMatch.index !== undefined) {
            const rest = raw.slice(secMatch.index + secMatch[0].length);
            const nextSec = rest.search(/^\s*\[/m);
            const secBody = nextSec >= 0 ? rest.slice(0, nextSec) : rest;
            const ctxMatch = secBody.match(/^\s*context_window\s*=\s*(\d+)/m);
            if (ctxMatch?.[1]) {
              const val = Number(ctxMatch[1]);
              if (Number.isFinite(val) && val > 1000) grokContextWindow = val;
            }
          }
        }
      } else if (!grokModel && fs.existsSync(grokSettingsPath)) {
        const raw = fs.readFileSync(grokSettingsPath, 'utf8');
        const parsed = JSON.parse(raw) as { model?: unknown };
        if (typeof parsed.model === 'string' && parsed.model.trim()) {
          grokModel = parsed.model.trim();
        }
      }
    } catch {
      // ignore
    }
    if (!grokModel) {
      grokModel = DEFAULT_CLI_MODELS.grok.modelId;
    }
    this.applyCliConfigProbe(
      'grok',
      grokModel,
      grokContextWindow > 0 ? grokContextWindow : inferModelContextLimit(grokModel),
      now
    );

    // 7. 扩展大厂 CLI 只读默认模型探测（Cursor / CodeBuddy / Gemini / Qwen / Kimi / Copilot）
    const jsonCliProbes: Array<{ agentId: 'cursor' | 'codebuddy' | 'gemini' | 'qwen' | 'copilot'; paths: string[] }> = [
      {
        agentId: 'cursor',
        paths: [path.join(home, '.cursor', 'cli-config.json')],
      },
      {
        agentId: 'codebuddy',
        paths: [path.join(home, '.codebuddy', 'settings.json')],
      },
      {
        agentId: 'gemini',
        paths: [path.join(home, '.gemini', 'settings.json')],
      },
      {
        agentId: 'qwen',
        paths: [path.join(home, '.qwen', 'settings.json')],
      },
      {
        agentId: 'copilot',
        paths: [path.join(home, '.copilot', 'config.json')],
      },
    ];
    for (const probe of jsonCliProbes) {
      let model = DEFAULT_CLI_MODELS[probe.agentId].modelId;
      for (const cfgPath of this.canRead(probe.agentId) ? probe.paths : []) {
        try {
          if (!fs.existsSync(cfgPath)) continue;
          const parsed = JSON.parse(fs.readFileSync(cfgPath, 'utf8')) as {
            model?: unknown;
            defaultModel?: unknown;
          };
          const cand =
            typeof parsed.model === 'string' && parsed.model.trim()
              ? parsed.model.trim()
              : typeof parsed.defaultModel === 'string' && parsed.defaultModel.trim()
                ? parsed.defaultModel.trim()
                : '';
          if (cand) {
            model = cand;
            break;
          }
        } catch {
          // ignore
        }
      }
      this.applyCliConfigProbe(probe.agentId, model, inferModelContextLimit(model), now);
    }

    // Kimi Code CLI (~/.kimi/config.toml 或 ~/.kimi/config.json)
    let kimiModel = process.env.KIMI_MODEL || DEFAULT_CLI_MODELS.kimi.modelId;
    try {
      const kimiToml = path.join(home, '.kimi', 'config.toml');
      if (this.canRead('kimi') && fs.existsSync(kimiToml)) {
        const raw = fs.readFileSync(kimiToml, 'utf8');
        const m = raw.match(/^\s*(?:default_model|model)\s*=\s*["']([^"']+)["']/m);
        if (m?.[1]?.trim()) kimiModel = m[1].trim();
      }
    } catch {
      // ignore
    }
    this.applyCliConfigProbe('kimi', kimiModel, inferModelContextLimit(kimiModel), now);
  }

  private applyCliConfigProbe(
    agentId: string,
    modelId: string,
    limitTokens: number,
    now: number
  ): void {
    const existing = this.records.get(agentId);
    if (!existing) {
      const rec: InternalQuotaRecord = {
        modelId,
        unlimited: true,
        limitTokens,
        usedTokens: 0,
        promptTokens: 0,
        completionTokens: 0,
        source: 'cli-config',
        updatedAt: now,
      };
      this.records.set(agentId, rec);
      return;
    }

    // 若之前还没有更高优先级的实时 PTY 模型覆盖，则刷新模型名和窗口大小
    if (existing.source === 'cli-config' || existing.source === 'session-budget') {
      existing.modelId = modelId;
    }
    if (existing.source !== 'rate-limit-header' && existing.source !== 'pty-parsed') {
      existing.limitTokens = limitTokens;
      this.recomputeBudgetDerivedFields(existing);
    }
    existing.updatedAt = now;
  }

  /**
   * 同步第三方模型服务商与自定义 API 智能体的模型/余额信息
   */
  async refreshProviders(
    providers: ProviderConfig[],
    customAgents: CustomAgentConfig[]
  ): Promise<void> {
    const providerById = new Map(providers.map((p) => [p.id, p]));
    const balanceCache = new Map<
      string,
      { remainingLabel?: string; remainingPercent?: number } | null
    >();

    for (const custom of customAgents) {
      const provider = providerById.get(custom.providerId);
      const modelId = custom.modelId || provider?.selectedModel || 'gpt-4o';
      const limitTokens = inferModelContextLimit(modelId);
      const existing = this.records.get(custom.id);
      const rec: InternalQuotaRecord = existing ?? {
        modelId,
        unlimited: true,
        limitTokens,
        usedTokens: 0,
        promptTokens: 0,
        completionTokens: 0,
        source: 'session-budget',
        updatedAt: Date.now(),
      };

      rec.modelId = modelId;
      if (rec.source === 'session-budget' || rec.source === 'cli-config') {
        rec.limitTokens = limitTokens;
        this.recomputeBudgetDerivedFields(rec);
      }

      if (provider && provider.apiKey) {
        let balanceInfo = balanceCache.get(provider.id);
        if (balanceInfo === undefined) {
          balanceInfo = await this.probeProviderBalance(provider);
          balanceCache.set(provider.id, balanceInfo);
        }
        if (balanceInfo) {
          if (balanceInfo.remainingLabel) {
            rec.remainingLabel = balanceInfo.remainingLabel;
            rec.hasLiveBalanceLabel = true;
          }
          if (balanceInfo.remainingPercent !== undefined) {
            rec.remainingPercent = balanceInfo.remainingPercent;
          }
          rec.source = 'live-api';
        }
      }

      rec.updatedAt = Date.now();
      this.records.set(custom.id, rec);
    }
  }

  private async probeProviderBalance(
    provider: ProviderConfig
  ): Promise<{ remainingLabel?: string; remainingPercent?: number } | null> {
    const base = provider.baseUrl.trim();
    if (!base || !provider.apiKey) return null;

    let origin: string;
    try {
      origin = new URL(base).origin;
    } catch {
      return null;
    }

    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 3500);

    try {
      // DeepSeek 官方余额查询端点
      if (origin.includes('deepseek.com')) {
        const res = await fetch(`${origin}/user/balance`, {
          method: 'GET',
          headers: {
            Authorization: `Bearer ${provider.apiKey}`,
            Accept: 'application/json',
          },
          signal: controller.signal,
        });
        if (res.ok) {
          const data = (await res.json()) as {
            is_available?: boolean;
            balance_infos?: Array<{ currency?: string; total_balance?: string }>;
          };
          const first = data.balance_infos?.[0];
          if (first?.total_balance) {
            const symbol = first.currency === 'CNY' ? '¥' : first.currency === 'USD' ? '$' : `${first.currency ?? ''} `;
            const num = Number(first.total_balance);
            const label = Number.isFinite(num)
              ? `${symbol}${num.toFixed(2)}`
              : `${symbol}${first.total_balance}`;
            return { remainingLabel: label };
          }
        }
      }

      // OpenRouter Key 额度端点
      if (origin.includes('openrouter.ai')) {
        const res = await fetch('https://openrouter.ai/api/v1/auth/key', {
          method: 'GET',
          headers: {
            Authorization: `Bearer ${provider.apiKey}`,
            Accept: 'application/json',
          },
          signal: controller.signal,
        });
        if (res.ok) {
          const payload = (await res.json()) as {
            data?: {
              limit?: number | null;
              usage?: number;
              limit_remaining?: number | null;
            };
          };
          const info = payload.data;
          if (info && typeof info.limit === 'number' && info.limit > 0) {
            const remaining =
              typeof info.limit_remaining === 'number'
                ? info.limit_remaining
                : Math.max(0, info.limit - (info.usage ?? 0));
            return {
              remainingLabel: `$${remaining.toFixed(2)}`,
              remainingPercent: clampPercent((remaining / info.limit) * 100),
            };
          }
        }
      }
    } catch {
      // 探测失败静默降级，避免输出任何敏感凭据或干扰正常调度
    } finally {
      clearTimeout(timer);
    }

    return null;
  }

  /**
   * 一次刷新全部 CLI 配置与第三方服务商余额/模型绑定
   */
  async refreshAll(
    providers: ProviderConfig[],
    customAgents: CustomAgentConfig[]
  ): Promise<void> {
    this.probeLocalCliModels();
    await this.refreshProviders(providers, customAgents);
  }

  /**
   * 在发起推理/执行时立即累计输入 Prompt Token 数
   */
  recordPromptTokens(agentId: string, promptText: string, modelId?: string): number {
    const rec = this.ensureRecord(agentId, modelId);
    if (modelId && modelId.trim()) {
      rec.modelId = modelId.trim();
      rec.limitTokens = inferModelContextLimit(rec.modelId);
    }
    const delta = estimateTokenCount(promptText);
    if (delta > 0) {
      rec.promptTokens += delta;
      rec.usedTokens += delta;
      rec.updatedAt = Date.now();
      this.flushPersistence();
    }
    return delta;
  }

  /**
   * 在流式输出过程中实时累计输出 Token 估算增量
   */
  recordStreamDeltaTokens(agentId: string, deltaText: string, modelId?: string): number {
    const rec = this.ensureRecord(agentId, modelId);
    const delta = estimateTokenCount(deltaText);
    if (delta > 0) {
      rec.completionTokens += delta;
      rec.usedTokens += delta;
      rec.updatedAt = Date.now();
      this.schedulePersist();
    }
    return delta;
  }

  /**
   * 用推理结束后的实际 usage 校准本轮先期累加的估算值，避免重复计数
   */
  reconcileApiTelemetry(
    agentId: string,
    modelId: string,
    telemetry: ApiUsageTelemetry,
    estimatedPrompt: number,
    estimatedCompletion: number
  ): AgentModelQuota {
    const rec = this.ensureRecord(agentId, modelId);
    rec.modelId = modelId || rec.modelId;

    const actualPrompt = telemetry.promptTokens ?? estimatedPrompt;
    const actualCompletion = telemetry.completionTokens ?? estimatedCompletion;
    const actualTotal = telemetry.totalTokens ?? actualPrompt + actualCompletion;

    const promptDiff = actualPrompt - estimatedPrompt;
    const completionDiff = actualCompletion - estimatedCompletion;
    const estTotal = estimatedPrompt + estimatedCompletion;
    const totalDiff = actualTotal - estTotal;

    rec.promptTokens = Math.max(0, rec.promptTokens + promptDiff);
    rec.completionTokens = Math.max(0, rec.completionTokens + completionDiff);
    rec.usedTokens = Math.max(0, rec.usedTokens + totalDiff);
    rec.unlimited = true;

    const headers = telemetry.responseHeaders ?? {};
    const remainingHeader = parseHeaderNumber(headers, [
      'x-ratelimit-remaining-tokens',
      'anthropic-ratelimit-tokens-remaining',
    ]);
    const limitHeader = parseHeaderNumber(headers, [
      'x-ratelimit-limit-tokens',
      'anthropic-ratelimit-tokens-limit',
    ]);
    const resetHeader =
      headers['x-ratelimit-reset-tokens'] || headers['anthropic-ratelimit-tokens-reset'];

    if (remainingHeader !== undefined && limitHeader !== undefined && limitHeader > 0) {
      rec.remainingTokens = remainingHeader;
      rec.limitTokens = limitHeader;
      rec.remainingPercent = clampPercent((remainingHeader / limitHeader) * 100);
      rec.source = 'rate-limit-header';
    } else if (rec.source !== 'live-api') {
      rec.source = 'session-budget';
    }

    const parsedReset = parseResetTimestamp(resetHeader);
    if (parsedReset) {
      rec.resetAt = parsedReset;
    }

    rec.updatedAt = Date.now();
    this.flushPersistence();
    return this.getAgentQuota(agentId)!;
  }

  /**
   * 记录 API 推理返回的 Token 用量与 HTTP 限流响应头
   */
  recordApiTelemetry(
    agentId: string,
    modelId: string,
    telemetry: ApiUsageTelemetry
  ): AgentModelQuota {
    return this.reconcileApiTelemetry(agentId, modelId, telemetry, 0, 0);
  }

  /**
   * 解析 CLI PTY 实时输出块中的模型名与真实/估算 Token 用量
   * 返回 true 表示记录发生变化，需要通知前端刷新
   */
  ingestPtyChunk(agentId: string, rawChunk: string): boolean {
    if (!rawChunk) return false;
    const cleanText = rawChunk.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '').trim();
    if (!cleanText) return false;

    const rec = this.ensureRecord(agentId);
    let changed = false;

    // 1. 尝试识别显式输出的当前模型名
    const modelMatch = cleanText.match(
      /(?:^|\s)model(?:\s*[:=]\s*|\s+)([a-zA-Z0-9._\/-]{3,64})/i
    );
    if (modelMatch?.[1]) {
      const candidate = modelMatch[1].replace(/[.,;:'"]+$/, '');
      if (
        candidate &&
        !['is', 'to', 'the', 'name', 'default'].includes(candidate.toLowerCase()) &&
        candidate !== rec.modelId
      ) {
        rec.modelId = candidate;
        rec.limitTokens = inferModelContextLimit(candidate);
        changed = true;
      }
    }

    // 2. 尝试识别显式输入/输出/总 Token 报告
    const inputMatch = cleanText.match(
      /(?:input\s*tokens?|prompt[_\s]*tokens?|输入\s*tokens?)\s*[:=]?\s*([\d,.]+)\s*([kKmM])?/i
    );
    const outputMatch = cleanText.match(
      /(?:output\s*tokens?|completion[_\s]*tokens?|输出\s*tokens?)\s*[:=]?\s*([\d,.]+)\s*([kKmM])?/i
    );
    const tokenMatch = cleanText.match(
      /(?:tokens?\s*used|total[_\s]*tokens?|已用\s*tokens?)\s*[:=]?\s*[\r\n]*([\d,.]+)\s*([kKmM])?/i
    );

    if (inputMatch?.[1] || outputMatch?.[1]) {
      const inTok = inputMatch?.[1] ? parseTokenScale(inputMatch[1], inputMatch[2]) : 0;
      const outTok = outputMatch?.[1] ? parseTokenScale(outputMatch[1], outputMatch[2]) : 0;
      if (inTok > 0) rec.promptTokens = Math.max(rec.promptTokens, inTok);
      if (outTok > 0) rec.completionTokens = Math.max(rec.completionTokens, outTok);
      rec.usedTokens = Math.max(rec.usedTokens, rec.promptTokens + rec.completionTokens);
      rec.source = 'pty-parsed';
      changed = true;
    } else if (tokenMatch?.[1]) {
      const reportedTokens = parseTokenScale(tokenMatch[1], tokenMatch[2]);
      if (reportedTokens > 0) {
        rec.usedTokens = Math.max(rec.usedTokens, reportedTokens);
        rec.source = 'pty-parsed';
        changed = true;
      }
    } else {
      const deltaTokens = estimateTokenCount(cleanText);
      rec.completionTokens += deltaTokens;
      rec.usedTokens += deltaTokens;
      changed = true;
    }

    if (changed) {
      rec.updatedAt = Date.now();
      this.schedulePersist();
    }
    return changed;
  }

  /**
   * 更新智能体最近一次自适应调度的思考强度与实际使用的模型 ID
   */
  setAgentThinkingLevel(
    agentId: string,
    level: ThinkingLevel,
    effectiveModelId?: string
  ): void {
    const rec = this.ensureRecord(agentId, effectiveModelId);
    rec.thinkingLevel = level;
    if (effectiveModelId && effectiveModelId.trim() && effectiveModelId !== rec.modelId) {
      rec.modelId = effectiveModelId.trim();
      rec.limitTokens = inferModelContextLimit(rec.modelId);
      this.recomputeBudgetDerivedFields(rec);
    }
    rec.updatedAt = Date.now();
  }

  getAgentModelId(agentId: string): string | undefined {
    return this.records.get(agentId)?.modelId ?? DEFAULT_CLI_MODELS[agentId]?.modelId;
  }

  getAgentQuota(agentId: string): AgentModelQuota | undefined {
    const rec = this.records.get(agentId);
    if (!rec) return undefined;
    return {
      modelId: rec.modelId,
      unlimited: rec.unlimited,
      remainingPercent: rec.remainingPercent,
      remainingTokens: rec.remainingTokens,
      limitTokens: rec.limitTokens,
      usedTokens: rec.usedTokens,
      promptTokens: rec.promptTokens > 0 ? rec.promptTokens : undefined,
      completionTokens: rec.completionTokens > 0 ? rec.completionTokens : undefined,
      remainingLabel: rec.remainingLabel,
      resetAt: rec.resetAt,
      thinkingLevel: rec.thinkingLevel,
      source: rec.source,
      updatedAt: rec.updatedAt,
    };
  }
}
