import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import {
  classifyModelTier,
  type LocalRelayChannelInfo,
  type LocalRelayCliBinding,
  type LocalRelayInfo,
  type LocalRelayModelInfo,
  type LocalRelaySnapshot,
  type ProviderConfig,
  type UpsertProviderRequest,
} from '@agent-office/shared';
import { DENY_ALL_SOURCES, type SourceGate } from './external-sources.js';

interface ParsedCliConfig {
  agentId: string;
  agentName: string;
  baseUrl?: string;
  currentModel?: string;
  magpieBaseUrl?: string;
  magpieApiKey?: string;
  viaMagpie?: boolean;
  configPath?: string;
}

interface ParsedCcSwitchChannel {
  channel: LocalRelayChannelInfo;
  apiKey?: string;
  models: string[];
}

function normalizeUrl(raw?: string): string | undefined {
  if (!raw || typeof raw !== 'string') return undefined;
  const trimmed = raw.trim().replace(/\/+$/, '');
  if (!trimmed) return undefined;
  return trimmed;
}

function extractOrigin(raw?: string): string | undefined {
  const norm = normalizeUrl(raw);
  if (!norm) return undefined;
  try {
    const u = new URL(norm);
    return `${u.protocol}//${u.host}`;
  } catch {
    return undefined;
  }
}

function toOpenAiV1BaseUrl(raw: string): string {
  const norm = normalizeUrl(raw) || raw.trim();
  if (/\/v1$/i.test(norm)) return norm;
  const origin = extractOrigin(norm);
  return origin ? `${origin}/v1` : `${norm}/v1`;
}

function isLocalHostnameUrl(raw?: string): boolean {
  const origin = extractOrigin(raw);
  if (!origin) return false;
  try {
    const host = new URL(origin).hostname.toLowerCase();
    return host === '127.0.0.1' || host === 'localhost' || host === '::1' || host === '[::1]';
  } catch {
    return false;
  }
}

function inferModelInfo(modelId: string): LocalRelayModelInfo {
  const { tier, label } = classifyModelTier(modelId);
  const slashIdx = modelId.indexOf('/');
  const sourceGroup = slashIdx > 0 ? modelId.slice(0, slashIdx).trim() : undefined;
  return {
    modelId,
    tier,
    label,
    ...(sourceGroup ? { sourceGroup } : {}),
  };
}

function extractTopLevelTomlValue(tomlText: string, key: string): string | undefined {
  const headerIdx = tomlText.search(/^\s*\[/m);
  const topSection = headerIdx >= 0 ? tomlText.slice(0, headerIdx) : tomlText;
  const escaped = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = topSection.match(new RegExp(`^\\s*${escaped}\\s*=\\s*["']([^"']+)["']`, 'm'));
  return match?.[1]?.trim() || undefined;
}

function extractTomlSection(tomlText: string, sectionHeader: string): string | undefined {
  const escaped = sectionHeader.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const startMatch = tomlText.match(new RegExp(`^\\s*\\[${escaped}\\]\\s*$`, 'm'));
  if (!startMatch || startMatch.index === undefined) return undefined;
  const rest = tomlText.slice(startMatch.index + startMatch[0].length);
  const nextHeaderIdx = rest.search(/^\s*\[/m);
  return nextHeaderIdx >= 0 ? rest.slice(0, nextHeaderIdx) : rest;
}

function extractTomlField(sectionText: string, key: string): string | undefined {
  const escaped = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const match = sectionText.match(new RegExp(`^\\s*${escaped}\\s*=\\s*["']([^"']+)["']`, 'm'));
  return match?.[1]?.trim() || undefined;
}

/**
 * 本地智能代理 / 中转程序（Magpie、CC Switch 及通用本地网关）只读扫描与受控导入解析器
 */
export class LocalRelayScanner {
  private readonly homeDir: string;
  private readonly applicationsDir: string;
  private cachedSnapshot: LocalRelaySnapshot | null = null;
  private magpieKeyCache = 'magpie';
  private readonly canRead: SourceGate;

  /**
   * 其他工具的配置只在用户对相应来源点了同意后才会打开；未传 canRead 时一律不读。
   */
  constructor(options?: { homeDir?: string; applicationsDir?: string; canRead?: SourceGate }) {
    this.homeDir = options?.homeDir ?? os.homedir();
    this.applicationsDir = options?.applicationsDir ?? '/Applications';
    this.canRead = options?.canRead ?? DENY_ALL_SOURCES;
  }

  /** 用户撤回同意后丢弃已缓存的扫描结果和密钥，之后的扫描按新的同意状态进行。 */
  forget(): void {
    this.cachedSnapshot = null;
    this.magpieKeyCache = 'magpie';
  }

  getCachedSnapshot(): LocalRelaySnapshot | null {
    return this.cachedSnapshot;
  }

  /**
   * 扫描全部本地中转程序与 CLI 绑定关系，并合并脱敏后的服务商匹配与模型覆盖状态
   */
  async scan(params?: {
    providers?: ProviderConfig[];
    cliModelOverrides?: Record<string, string>;
    force?: boolean;
  }): Promise<LocalRelaySnapshot> {
    if (
      this.cachedSnapshot &&
      !params?.force &&
      Date.now() - this.cachedSnapshot.scannedAt < 5_000
    ) {
      return this.enrichSnapshot(
        this.cachedSnapshot,
        params?.providers ?? [],
        params?.cliModelOverrides ?? {}
      );
    }

    const scannedAt = Date.now();
    const cliConfigs = this.scanCliConfigs();

    const relays: LocalRelayInfo[] = [];

    // 1. 扫描 Magpie 本地网关
    const magpieRelay = await this.scanMagpie(cliConfigs, scannedAt);
    relays.push(magpieRelay);

    // 2. 只读扫描 CC Switch 数据库与本地代理配置
    const ccSwitchRelay = await this.scanCcSwitch(cliConfigs, scannedAt);
    relays.push(ccSwitchRelay);

    // 3. 识别其余通用本地代理（127.0.0.1 / localhost）
    const knownOrigins = new Set<string>();
    const magpieOrigin = extractOrigin(magpieRelay.baseUrl);
    if (magpieOrigin) knownOrigins.add(magpieOrigin);
    const ccOrigin = extractOrigin(ccSwitchRelay.baseUrl);
    if (ccOrigin) knownOrigins.add(ccOrigin);

    const genericRelays = await this.scanGenericLocalRelays(cliConfigs, knownOrigins, scannedAt);
    relays.push(...genericRelays);

    // 4. 构造 CLI 绑定视图
    const cliBindings: LocalRelayCliBinding[] = cliConfigs.map((cfg) => {
      const resolvedBaseUrl =
        cfg.baseUrl ?? (cfg.viaMagpie ? magpieRelay.baseUrl : undefined);
      const cliOrigin = extractOrigin(resolvedBaseUrl);
      const matchedRelay = cliOrigin
        ? relays.find((r) => extractOrigin(r.baseUrl) === cliOrigin)
        : cfg.viaMagpie
          ? magpieRelay
          : undefined;
      return {
        agentId: cfg.agentId,
        agentName: cfg.agentName,
        ...(resolvedBaseUrl ? { baseUrl: resolvedBaseUrl } : {}),
        ...(cfg.currentModel ? { currentModel: cfg.currentModel } : {}),
        ...(matchedRelay ? { viaRelayId: matchedRelay.id } : {}),
      };
    });

    const rawSnapshot: LocalRelaySnapshot = {
      relays,
      cliBindings,
      cliModelOverrides: {},
      scannedAt,
    };
    this.cachedSnapshot = rawSnapshot;

    return this.enrichSnapshot(
      rawSnapshot,
      params?.providers ?? [],
      params?.cliModelOverrides ?? {}
    );
  }

  /**
   * 仅在内核服务端处理「导入为服务商」请求时解析凭证与模型列表，不对外暴露明文密钥
   */
  async resolveImportPayload(params: {
    relayId: string;
    channelId?: string;
    providerName?: string;
    selectedModel?: string;
  }): Promise<UpsertProviderRequest | null> {
    const snapshot = await this.scan({ force: !this.cachedSnapshot });
    const relay = snapshot.relays.find((r) => r.id === params.relayId);
    if (!relay) return null;

    if (relay.kind === 'magpie' || relay.kind === 'generic-local') {
      if (!relay.baseUrl) return null;
      const models = relay.models.map((m) => m.modelId);
      const chosenModel =
        params.selectedModel?.trim() ||
        models.find((m) => /(?:^|[:/_\-.])free(?:$|[:/_\-.])/i.test(m)) ||
        models[0];
      return {
        name: params.providerName?.trim() || relay.name,
        type: 'openai-compatible',
        baseUrl: toOpenAiV1BaseUrl(relay.baseUrl),
        apiKey: relay.kind === 'magpie' ? this.magpieKeyCache || 'magpie' : 'local-proxy',
        models,
        ...(chosenModel ? { selectedModel: chosenModel } : {}),
      };
    }

    if (relay.kind === 'cc-switch' && params.channelId) {
      const parsed = this.readCcSwitchChannelRaw(params.channelId);
      if (!parsed || !parsed.channel.baseUrl) return null;
      const models = Array.from(
        new Set(
          [...parsed.models, ...(parsed.channel.modelId ? [parsed.channel.modelId] : [])].filter(
            Boolean
          )
        )
      );
      const chosenModel = params.selectedModel?.trim() || parsed.channel.modelId || models[0];
      return {
        name:
          params.providerName?.trim() ||
          `CC Switch · ${parsed.channel.name} (${parsed.channel.appType})`,
        type: parsed.channel.protocol,
        baseUrl: normalizeUrl(parsed.channel.baseUrl) || parsed.channel.baseUrl,
        apiKey: parsed.apiKey || '',
        models,
        ...(chosenModel ? { selectedModel: chosenModel } : {}),
      };
    }

    return null;
  }

  private enrichSnapshot(
    snapshot: LocalRelaySnapshot,
    providers: ProviderConfig[],
    cliModelOverrides: Record<string, string>
  ): LocalRelaySnapshot {
    const providerByNormalizedUrl = new Map<string, string>();
    for (const p of providers) {
      const norm = normalizeUrl(p.baseUrl);
      if (norm) providerByNormalizedUrl.set(norm, p.id);
      const origin = extractOrigin(p.baseUrl);
      if (origin && !providerByNormalizedUrl.has(origin)) {
        providerByNormalizedUrl.set(origin, p.id);
      }
    }

    const relays: LocalRelayInfo[] = snapshot.relays.map((relay) => {
      const norm = normalizeUrl(relay.baseUrl);
      const origin = extractOrigin(relay.baseUrl);
      const importedProviderId =
        (norm ? providerByNormalizedUrl.get(norm) : undefined) ??
        (origin ? providerByNormalizedUrl.get(origin) : undefined);

      // 若是 cc-switch 且未整体匹配，检查是否导入了其中某个激活渠道
      let channelMatchedProviderId = importedProviderId;
      if (!channelMatchedProviderId && relay.channels.length > 0) {
        for (const ch of relay.channels) {
          const chNorm = normalizeUrl(ch.baseUrl);
          if (chNorm && providerByNormalizedUrl.has(chNorm)) {
            channelMatchedProviderId = providerByNormalizedUrl.get(chNorm);
            break;
          }
        }
      }

      return {
        ...relay,
        ...(channelMatchedProviderId ? { importedProviderId: channelMatchedProviderId } : {}),
      };
    });

    const cliBindings: LocalRelayCliBinding[] = snapshot.cliBindings.map((b) => ({
      ...b,
      ...(cliModelOverrides[b.agentId] ? { overrideModel: cliModelOverrides[b.agentId] } : {}),
    }));

    return {
      relays,
      cliBindings,
      cliModelOverrides: { ...cliModelOverrides },
      scannedAt: snapshot.scannedAt,
    };
  }

  private scanCliConfigs(): ParsedCliConfig[] {
    const results: ParsedCliConfig[] = [];

    // 1. Claude Code (~/.claude/settings.json)
    const claudePath = path.join(this.homeDir, '.claude', 'settings.json');
    const claudeCfg: ParsedCliConfig = {
      agentId: 'claude',
      agentName: 'Claude Code',
      configPath: claudePath,
    };
    try {
      if (this.canRead('claude') && fs.existsSync(claudePath)) {
        const parsed = JSON.parse(fs.readFileSync(claudePath, 'utf8')) as {
          model?: unknown;
          env?: Record<string, unknown>;
        };
        if (typeof parsed.model === 'string' && parsed.model.trim()) {
          claudeCfg.currentModel = parsed.model.trim();
        }
        const envUrl =
          (typeof parsed.env?.ANTHROPIC_BASE_URL === 'string' && parsed.env.ANTHROPIC_BASE_URL) ||
          (typeof parsed.env?.ANTHROPIC_API_URL === 'string' && parsed.env.ANTHROPIC_API_URL) ||
          undefined;
        if (envUrl) claudeCfg.baseUrl = normalizeUrl(envUrl);
      }
    } catch {
      // ignore invalid config
    }
    results.push(claudeCfg);

    // 2. Codex CLI (~/.codex/config.toml)
    const codexPath = path.join(this.homeDir, '.codex', 'config.toml');
    const codexCfg: ParsedCliConfig = {
      agentId: 'codex',
      agentName: 'Codex CLI',
      configPath: codexPath,
    };
    try {
      if (this.canRead('codex') && fs.existsSync(codexPath)) {
        const raw = fs.readFileSync(codexPath, 'utf8');
        codexCfg.currentModel = extractTopLevelTomlValue(raw, 'model');
        const activeProviderName = extractTopLevelTomlValue(raw, 'model_provider');
        const magpieSection = extractTomlSection(raw, 'model_providers.magpie');
        const magpieUrl = magpieSection ? extractTomlField(magpieSection, 'base_url') : undefined;
        if (magpieUrl) {
          codexCfg.magpieBaseUrl = normalizeUrl(magpieUrl);
        }

        if (activeProviderName) {
          const activeSection = extractTomlSection(raw, `model_providers.${activeProviderName}`);
          const activeUrl = activeSection ? extractTomlField(activeSection, 'base_url') : undefined;
          if (activeUrl) codexCfg.baseUrl = normalizeUrl(activeUrl);
        }
        if (!codexCfg.baseUrl) {
          const customSection = extractTomlSection(raw, 'model_providers.custom');
          const customUrl = customSection ? extractTomlField(customSection, 'base_url') : undefined;
          codexCfg.baseUrl = normalizeUrl(customUrl || magpieUrl);
        }
      }
    } catch {
      // ignore invalid config
    }
    results.push(codexCfg);

    // 3. OpenCode (~/.config/opencode/opencode.json / config.json)
    const opencodeCandidates = [
      path.join(this.homeDir, '.config', 'opencode', 'opencode.json'),
      path.join(this.homeDir, '.config', 'opencode', 'config.json'),
    ];
    const opencodeCfg: ParsedCliConfig = {
      agentId: 'opencode',
      agentName: 'OpenCode',
    };
    for (const candidate of this.canRead('opencode') ? opencodeCandidates : []) {
      try {
        if (!fs.existsSync(candidate)) continue;
        opencodeCfg.configPath = candidate;
        const parsed = JSON.parse(fs.readFileSync(candidate, 'utf8')) as {
          model?: unknown;
          provider?: Record<
            string,
            { options?: { baseURL?: unknown; apiKey?: unknown } } | undefined
          >;
          providers?: Record<
            string,
            { settings?: { baseURL?: unknown; apiKey?: unknown } } | undefined
          >;
        };
        if (typeof parsed.model === 'string' && parsed.model.trim()) {
          opencodeCfg.currentModel = parsed.model.trim();
        }
        const magpieV1 = parsed.provider?.magpie?.options;
        const magpieV2 = parsed.providers?.magpie?.settings;
        const baseUrl =
          (typeof magpieV1?.baseURL === 'string' && magpieV1.baseURL) ||
          (typeof magpieV2?.baseURL === 'string' && magpieV2.baseURL) ||
          undefined;
        const apiKey =
          (typeof magpieV1?.apiKey === 'string' && magpieV1.apiKey) ||
          (typeof magpieV2?.apiKey === 'string' && magpieV2.apiKey) ||
          undefined;
        if (baseUrl) {
          opencodeCfg.magpieBaseUrl = normalizeUrl(baseUrl);
          opencodeCfg.baseUrl = normalizeUrl(baseUrl);
        }
        if (apiKey) {
          opencodeCfg.magpieApiKey = apiKey;
          this.magpieKeyCache = apiKey;
        }
        break;
      } catch {
        // ignore invalid config
      }
    }
    results.push(opencodeCfg);

    // 4. Aider (~/.aider.conf.yml)
    const aiderPath = path.join(this.homeDir, '.aider.conf.yml');
    const aiderCfg: ParsedCliConfig = {
      agentId: 'aider',
      agentName: 'Aider',
      configPath: aiderPath,
    };
    try {
      if (this.canRead('aider') && fs.existsSync(aiderPath)) {
        const raw = fs.readFileSync(aiderPath, 'utf8');
        const modelMatch = raw.match(/^\s*model\s*:\s*["']?([^\s"'#]+)["']?/m);
        if (modelMatch?.[1]?.trim()) aiderCfg.currentModel = modelMatch[1].trim();
        const urlMatch = raw.match(/^\s*openai-api-base\s*:\s*["']?([^\s"'#]+)["']?/m);
        if (urlMatch?.[1]?.trim()) aiderCfg.baseUrl = normalizeUrl(urlMatch[1].trim());
      }
    } catch {
      // ignore
    }
    results.push(aiderCfg);

    // 5. Antigravity CLI (~/.gemini/antigravity-cli/settings.json + magpie-settings.json)
    const agyDir = path.join(this.homeDir, '.gemini', 'antigravity-cli');
    const agySettingsPath = path.join(agyDir, 'settings.json');
    const agyMagpiePath = path.join(agyDir, 'magpie-settings.json');
    const agyCfg: ParsedCliConfig = {
      agentId: 'antigravity',
      agentName: 'Antigravity CLI',
      configPath: agySettingsPath,
    };
    for (const candidate of this.canRead('antigravity') ? [agySettingsPath, agyMagpiePath] : []) {
      try {
        if (!fs.existsSync(candidate)) continue;
        const parsed = JSON.parse(fs.readFileSync(candidate, 'utf8')) as {
          model?: unknown;
          defaultModel?: unknown;
          baseUrl?: unknown;
          apiEndpoint?: unknown;
          customModelsConfig?: { customModels?: Record<string, unknown> };
        };
        if (!agyCfg.currentModel) {
          if (typeof parsed.model === 'string' && parsed.model.trim()) {
            agyCfg.currentModel = parsed.model.trim();
          } else if (typeof parsed.defaultModel === 'string' && parsed.defaultModel.trim()) {
            agyCfg.currentModel = parsed.defaultModel.trim();
          }
        }
        const urlCandidate =
          (typeof parsed.baseUrl === 'string' && parsed.baseUrl.trim()) ||
          (typeof parsed.apiEndpoint === 'string' && parsed.apiEndpoint.trim()) ||
          undefined;
        if (urlCandidate && !agyCfg.baseUrl) {
          agyCfg.baseUrl = normalizeUrl(urlCandidate);
        }
        const hasMagpieModels = Object.keys(
          parsed.customModelsConfig?.customModels ?? {}
        ).some((k) => k.startsWith('magpie/'));
        if (
          candidate === agyMagpiePath ||
          agyCfg.currentModel?.startsWith('magpie/') ||
          hasMagpieModels
        ) {
          agyCfg.viaMagpie = true;
          agyCfg.configPath = candidate;
        }
      } catch {
        // ignore invalid config
      }
    }
    results.push(agyCfg);

    // 6. Grok CLI (~/.grok/config.toml [models].default / settings.json)
    const grokConfigPath = path.join(this.homeDir, '.grok', 'config.toml');
    const grokSettingsPath = path.join(this.homeDir, '.grok', 'settings.json');
    const grokCfg: ParsedCliConfig = {
      agentId: 'grok',
      agentName: 'Grok CLI',
      configPath: grokConfigPath,
    };
    try {
      if (!this.canRead('grok')) {
        // 未同意：不打开 Grok CLI 的配置
      } else if (fs.existsSync(grokConfigPath)) {
        grokCfg.configPath = grokConfigPath;
        const raw = fs.readFileSync(grokConfigPath, 'utf8');
        const modelsSection = extractTomlSection(raw, 'models');
        const defaultModel =
          (modelsSection ? extractTomlField(modelsSection, 'default') : undefined) ||
          extractTopLevelTomlValue(raw, 'model');
        if (defaultModel) {
          grokCfg.currentModel = defaultModel;
        }
        const activeSection = grokCfg.currentModel
          ? extractTomlSection(raw, `model."${grokCfg.currentModel}"`)
          : undefined;
        const sectionUrl = activeSection
          ? extractTomlField(activeSection, 'base_url')
          : undefined;
        const fallbackUrlMatch = raw.match(/^\s*base_url\s*=\s*["']([^"']+)["']/m);
        const resolvedUrl = sectionUrl || fallbackUrlMatch?.[1]?.trim();
        if (resolvedUrl) {
          grokCfg.baseUrl = normalizeUrl(resolvedUrl);
        }
        if (grokCfg.baseUrl?.includes(':3425') || grokCfg.currentModel?.startsWith('magpie/')) {
          grokCfg.viaMagpie = true;
          if (grokCfg.baseUrl) {
            grokCfg.magpieBaseUrl = grokCfg.baseUrl;
          }
        }
      } else if (fs.existsSync(grokSettingsPath)) {
        grokCfg.configPath = grokSettingsPath;
        const parsed = JSON.parse(fs.readFileSync(grokSettingsPath, 'utf8')) as {
          model?: unknown;
          baseUrl?: unknown;
        };
        if (typeof parsed.model === 'string' && parsed.model.trim()) {
          grokCfg.currentModel = parsed.model.trim();
        }
        if (typeof parsed.baseUrl === 'string' && parsed.baseUrl.trim()) {
          grokCfg.baseUrl = normalizeUrl(parsed.baseUrl.trim());
        }
      }
    } catch {
      // ignore invalid config
    }
    results.push(grokCfg);

    return results;
  }

  private async probeOpenAiModels(
    baseUrl: string,
    apiKey?: string
  ): Promise<{ online: boolean; models: LocalRelayModelInfo[] }> {
    const v1Base = toOpenAiV1BaseUrl(baseUrl);
    const endpoints = [`${v1Base}/models`];
    for (const endpoint of endpoints) {
      try {
        const headers: Record<string, string> = {};
        if (apiKey) {
          headers.Authorization = `Bearer ${apiKey}`;
        }
        const res = await fetch(endpoint, {
          headers,
          signal: AbortSignal.timeout(2500),
        });
        if (!res.ok) continue;
        const json = (await res.json()) as {
          data?: Array<{ id?: unknown } | string>;
        };
        const rawList = Array.isArray(json?.data) ? json.data : [];
        const modelIds = Array.from(
          new Set(
            rawList
              .map((item) => (typeof item === 'string' ? item : String(item?.id ?? '')).trim())
              .filter(Boolean)
          )
        );
        return {
          online: true,
          models: modelIds.map(inferModelInfo),
        };
      } catch {
        // offline or unreachable
      }
    }
    return { online: false, models: [] };
  }

  private async scanMagpie(
    cliConfigs: ParsedCliConfig[],
    scannedAt: number
  ): Promise<LocalRelayInfo> {
    const appExists = fs.existsSync(path.join(this.applicationsDir, 'magpie.app'));
    const discoveredMagpieUrl =
      cliConfigs.find((c) => c.magpieBaseUrl)?.magpieBaseUrl ||
      cliConfigs.find((c) => c.baseUrl && /:3425\b/.test(c.baseUrl))?.baseUrl;

    const origin =
      extractOrigin(discoveredMagpieUrl) ?? (appExists ? 'http://127.0.0.1:3425' : undefined);
    const v1BaseUrl = origin ? `${origin}/v1` : undefined;
    const magpieKey =
      cliConfigs.find((c) => c.magpieApiKey)?.magpieApiKey ?? this.magpieKeyCache ?? 'magpie';

    let online = false;
    let models: LocalRelayModelInfo[] = [];
    if (v1BaseUrl) {
      const probe = await this.probeOpenAiModels(v1BaseUrl, magpieKey);
      online = probe.online;
      models = probe.models;
    }

    const boundClis = origin
      ? cliConfigs
          .filter((c) => extractOrigin(c.baseUrl) === origin || c.viaMagpie)
          .map((c) => c.agentId)
      : cliConfigs.filter((c) => c.viaMagpie).map((c) => c.agentId);

    const installed = appExists || Boolean(discoveredMagpieUrl) || online;
    const summary = !installed
      ? '未检测到本机安装 Magpie'
      : online
        ? `在线运行中 · 探测到 ${models.length} 个可调度模型 · 已接管 ${boundClis.length} 个 CLI`
        : '已安装配置但网关当前未响应，请确认 Magpie 是否已启动';

    return {
      id: 'magpie',
      kind: 'magpie',
      name: 'Magpie',
      installed,
      online,
      ...(v1BaseUrl ? { baseUrl: v1BaseUrl } : {}),
      configPath: cliConfigs.find((c) => c.agentId === 'opencode')?.configPath,
      models,
      channels: [],
      boundClis,
      summary,
      scannedAt,
    };
  }

  private async scanCcSwitch(
    cliConfigs: ParsedCliConfig[],
    scannedAt: number
  ): Promise<LocalRelayInfo> {
    const dbPath = path.join(this.homeDir, '.cc-switch', 'cc-switch.db');
    const appExists = fs.existsSync(path.join(this.applicationsDir, 'CC Switch.app'));
    const dbExists = fs.existsSync(dbPath);
    const installed = appExists || dbExists;

    if (dbExists && !this.canRead('cc-switch')) {
      return {
        id: 'cc-switch',
        kind: 'cc-switch',
        name: 'CC Switch',
        installed,
        online: false,
        configPath: dbPath,
        models: [],
        channels: [],
        boundClis: [],
        summary: '检测到 CC Switch；你同意读取它的数据后才会显示渠道',
        scannedAt,
      };
    }

    if (!dbExists) {
      return {
        id: 'cc-switch',
        kind: 'cc-switch',
        name: 'CC Switch',
        installed,
        online: false,
        configPath: dbPath,
        models: [],
        channels: [],
        boundClis: [],
        summary: appExists ? '已安装 CC Switch，但尚未生成本地数据库' : '未检测到 CC Switch',
        scannedAt,
      };
    }

    const channels: LocalRelayChannelInfo[] = [];
    const modelIdsSet = new Set<string>();
    let proxyBaseUrl: string | undefined;
    let proxyEnabledAny = false;

    let db: DatabaseSync | null = null;
    try {
      db = new DatabaseSync(dbPath, { readOnly: true });

      try {
        const proxyRows = db
          .prepare(
            'SELECT app_type, proxy_enabled, listen_address, listen_port, live_takeover_active FROM proxy_config'
          )
          .all() as Array<{
          app_type: string;
          proxy_enabled: number;
          listen_address: string;
          listen_port: number;
          live_takeover_active: number;
        }>;
        const activeProxy = proxyRows.find(
          (r) => Number(r.proxy_enabled) === 1 || Number(r.live_takeover_active) === 1
        );
        if (activeProxy) {
          proxyEnabledAny = true;
          proxyBaseUrl = `http://${activeProxy.listen_address || '127.0.0.1'}:${activeProxy.listen_port || 15721}`;
        } else if (proxyRows.length > 0) {
          const first = proxyRows[0];
          proxyBaseUrl = `http://${first.listen_address || '127.0.0.1'}:${first.listen_port || 15721}`;
        }
      } catch {
        // proxy_config 表在早期版本可能不存在
      }

      const providerRows = db
        .prepare(
          'SELECT id, app_type, name, is_current, settings_config FROM providers ORDER BY is_current DESC, sort_index ASC, created_at ASC'
        )
        .all() as Array<{
        id: string;
        app_type: string;
        name: string;
        is_current: number;
        settings_config: string;
      }>;

      for (const row of providerRows) {
        const parsed = this.parseCcSwitchProviderRow(row);
        channels.push(parsed.channel);
        if (parsed.channel.modelId) modelIdsSet.add(parsed.channel.modelId);
        for (const m of parsed.models) modelIdsSet.add(m);
      }
    } catch {
      // 数据库锁或损坏时平滑降级
    } finally {
      try {
        db?.close();
      } catch {
        // ignore
      }
    }

    let online = false;
    if (proxyEnabledAny && proxyBaseUrl) {
      const probe = await this.probeOpenAiModels(proxyBaseUrl);
      online = probe.online;
    }

    const ccOrigin = extractOrigin(proxyBaseUrl);
    const boundClis = ccOrigin
      ? cliConfigs
          .filter((c) => extractOrigin(c.baseUrl) === ccOrigin)
          .map((c) => c.agentId)
      : [];

    const activeCount = channels.filter((c) => c.isCurrent).length;
    const summary = proxyEnabledAny
      ? `本地接管代理${online ? '在线' : '未响应'} · ${channels.length} 个渠道 (${activeCount} 个当前激活)`
      : `已管理 ${channels.length} 个渠道 (${activeCount} 个当前激活 · 直连管理模式)`;

    return {
      id: 'cc-switch',
      kind: 'cc-switch',
      name: 'CC Switch',
      installed: true,
      online,
      ...(proxyBaseUrl ? { baseUrl: proxyBaseUrl } : {}),
      configPath: dbPath,
      models: Array.from(modelIdsSet).map(inferModelInfo),
      channels,
      boundClis,
      summary,
      scannedAt,
    };
  }

  private readCcSwitchChannelRaw(channelId: string): ParsedCcSwitchChannel | null {
    const dbPath = path.join(this.homeDir, '.cc-switch', 'cc-switch.db');
    if (!this.canRead('cc-switch') || !fs.existsSync(dbPath)) return null;
    let db: DatabaseSync | null = null;
    try {
      db = new DatabaseSync(dbPath, { readOnly: true });
      const row = db
        .prepare('SELECT id, app_type, name, is_current, settings_config FROM providers WHERE id = ? LIMIT 1')
        .get(channelId) as
        | {
            id: string;
            app_type: string;
            name: string;
            is_current: number;
            settings_config: string;
          }
        | undefined;
      if (!row) return null;
      return this.parseCcSwitchProviderRow(row);
    } catch {
      return null;
    } finally {
      try {
        db?.close();
      } catch {
        // ignore
      }
    }
  }

  private parseCcSwitchProviderRow(row: {
    id: string;
    app_type: string;
    name: string;
    is_current: number;
    settings_config: string;
  }): ParsedCcSwitchChannel {
    const appType = String(row.app_type || '').trim();
    const protocol: 'openai-compatible' | 'anthropic' =
      appType === 'claude' || appType === 'claude-desktop' ? 'anthropic' : 'openai-compatible';

    let baseUrl: string | undefined;
    let modelId: string | undefined;
    let apiKey: string | undefined;
    const models = new Set<string>();

    try {
      const cfg = JSON.parse(row.settings_config || '{}') as Record<string, unknown>;
      const env = (cfg.env && typeof cfg.env === 'object' ? cfg.env : undefined) as
        | Record<string, unknown>
        | undefined;

      // 1. Claude / env 风格配置
      if (env) {
        const urlVal = env.ANTHROPIC_BASE_URL ?? env.ANTHROPIC_API_URL ?? env.OPENAI_BASE_URL;
        if (typeof urlVal === 'string' && urlVal.trim()) baseUrl = normalizeUrl(urlVal);
        const keyVal = env.ANTHROPIC_AUTH_TOKEN ?? env.ANTHROPIC_API_KEY ?? env.OPENAI_API_KEY;
        if (typeof keyVal === 'string' && keyVal.trim()) apiKey = keyVal.trim();
        for (const mk of [
          'ANTHROPIC_MODEL',
          'ANTHROPIC_DEFAULT_OPUS_MODEL',
          'ANTHROPIC_DEFAULT_SONNET_MODEL',
          'ANTHROPIC_DEFAULT_HAIKU_MODEL',
          'OPENAI_MODEL',
        ]) {
          const mv = env[mk];
          if (typeof mv === 'string' && mv.trim()) {
            if (!modelId) modelId = mv.trim();
            models.add(mv.trim());
          }
        }
      }

      // 2. Codex config TOML + auth + modelCatalog 风格
      if (typeof cfg.config === 'string' && cfg.config.trim()) {
        const tomlBase = cfg.config.match(/^\s*base_url\s*=\s*["']([^"']+)["']/m)?.[1];
        if (!baseUrl && tomlBase) baseUrl = normalizeUrl(tomlBase);
        const tomlModel = cfg.config.match(/^\s*model\s*=\s*["']([^"']+)["']/m)?.[1];
        if (!modelId && tomlModel) modelId = tomlModel.trim();
        if (tomlModel) models.add(tomlModel.trim());
      }
      if (cfg.auth && typeof cfg.auth === 'object') {
        const auth = cfg.auth as Record<string, unknown>;
        const k = auth.OPENAI_API_KEY ?? auth.api_key ?? auth.apiKey;
        if (!apiKey && typeof k === 'string' && k.trim()) apiKey = k.trim();
      }
      if (cfg.modelCatalog && typeof cfg.modelCatalog === 'object') {
        for (const k of Object.keys(cfg.modelCatalog as Record<string, unknown>)) {
          if (k.trim()) models.add(k.trim());
        }
      }

      // 3. 通用扁平结构 (hermes / workbuddy / opencode 等)
      const directUrl =
        cfg.base_url ??
        cfg.baseUrl ??
        cfg.url ??
        (cfg.options && typeof cfg.options === 'object'
          ? (cfg.options as Record<string, unknown>).baseURL
          : undefined);
      if (!baseUrl && typeof directUrl === 'string' && directUrl.trim()) {
        baseUrl = normalizeUrl(directUrl);
      }
      const directKey = cfg.api_key ?? cfg.apiKey;
      if (!apiKey && typeof directKey === 'string' && directKey.trim()) {
        apiKey = directKey.trim();
      }
      if (!modelId && typeof cfg.model === 'string' && cfg.model.trim()) {
        modelId = cfg.model.trim();
        models.add(modelId);
      }
      if (Array.isArray(cfg.models)) {
        for (const m of cfg.models) {
          if (typeof m === 'string' && m.trim()) models.add(m.trim());
          else if (m && typeof m === 'object' && typeof (m as { id?: unknown }).id === 'string') {
            models.add(String((m as { id: string }).id).trim());
          }
        }
      } else if (cfg.models && typeof cfg.models === 'object') {
        for (const k of Object.keys(cfg.models as Record<string, unknown>)) {
          if (k.trim()) models.add(k.trim());
        }
      }
    } catch {
      // ignore invalid JSON
    }

    return {
      channel: {
        id: String(row.id),
        appType,
        name: String(row.name || row.id),
        ...(baseUrl ? { baseUrl } : {}),
        ...(modelId ? { modelId } : {}),
        isCurrent: Boolean(row.is_current),
        hasCredential: Boolean(apiKey),
        protocol,
      },
      apiKey,
      models: Array.from(models),
    };
  }

  private async scanGenericLocalRelays(
    cliConfigs: ParsedCliConfig[],
    knownOrigins: Set<string>,
    scannedAt: number
  ): Promise<LocalRelayInfo[]> {
    const relays: LocalRelayInfo[] = [];
    const seenOrigins = new Set<string>(knownOrigins);

    for (const cfg of cliConfigs) {
      if (!cfg.baseUrl || !isLocalHostnameUrl(cfg.baseUrl)) continue;
      const origin = extractOrigin(cfg.baseUrl);
      if (!origin || seenOrigins.has(origin)) continue;
      seenOrigins.add(origin);

      const v1Base = `${origin}/v1`;
      const probe = await this.probeOpenAiModels(v1Base);
      const boundClis = cliConfigs
        .filter((c) => extractOrigin(c.baseUrl) === origin)
        .map((c) => c.agentId);

      const u = new URL(origin);
      relays.push({
        id: `local-${u.port || '80'}`,
        kind: 'generic-local',
        name: `本地代理 (${u.host})`,
        installed: true,
        online: probe.online,
        baseUrl: v1Base,
        models: probe.models,
        channels: [],
        boundClis,
        summary: probe.online
          ? `在线 · 探测到 ${probe.models.length} 个模型`
          : '在 CLI 配置中检测到本地代理地址，当前未响应',
        scannedAt,
      });
    }

    return relays;
  }
}
