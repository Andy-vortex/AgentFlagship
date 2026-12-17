import React, { useEffect, useMemo, useState } from 'react';
import {
  CheckCircle2,
  Cpu,
  DownloadCloud,
  KeyRound,
  Network,
  RefreshCw,
  Search,
  ShieldCheck,
  Terminal,
  XCircle,
} from 'lucide-react';
import type { LocalRelayInfo, LocalRelayModelInfo, ModelTier } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { ExternalSourcesPanel } from './ExternalSourcesPanel';

const TIER_BADGE: Record<ModelTier, { label: string; cls: string }> = {
  free: {
    label: '免费',
    cls: 'text-emerald-600 dark:text-emerald-400 bg-emerald-500/10 border-emerald-500/25',
  },
  cheap: {
    label: '便宜',
    cls: 'text-sky-600 dark:text-sky-400 bg-sky-500/10 border-sky-500/25',
  },
  standard: {
    label: '标准',
    cls: 'text-ao-secondary bg-ao-elevated border-ao-hairline',
  },
  flagship: {
    label: '旗舰',
    cls: 'text-purple-600 dark:text-purple-400 bg-purple-500/10 border-purple-500/25',
  },
};

/**
 * 设置中心页签：本地中转网关（兼容扫描 Magpie / CC Switch / 通用本地代理，支持安全查看与显式调用）
 */
export const LocalRelaysTab: React.FC = () => {
  const snapshot = useOfficeStore((s) => s.localRelaySnapshot);
  const scanning = useOfficeStore((s) => s.scanningLocalRelays);
  const refreshLocalRelays = useOfficeStore((s) => s.refreshLocalRelays);
  const importLocalRelay = useOfficeStore((s) => s.importLocalRelay);
  const setCliModelOverride = useOfficeStore((s) => s.setCliModelOverride);

  const [tierFilter, setTierFilter] = useState<'all' | ModelTier>('all');
  const [modelQuery, setModelQuery] = useState('');
  const [channelAppFilter, setChannelAppFilter] = useState<string>('all');
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    void refreshLocalRelays(false);
  }, [refreshLocalRelays]);

  // 汇总可用于直接指派给 CLI 的在线本地中转模型（优先 Magpie 与本地代理）
  const assignableModels = useMemo(() => {
    if (!snapshot) return [] as Array<{ relayName: string; model: LocalRelayModelInfo }>;
    const list: Array<{ relayName: string; model: LocalRelayModelInfo }> = [];
    const seen = new Set<string>();
    for (const relay of snapshot.relays) {
      if (relay.kind === 'cc-switch' && !relay.online) continue;
      for (const m of relay.models) {
        if (seen.has(m.modelId)) continue;
        seen.add(m.modelId);
        list.push({ relayName: relay.name, model: m });
      }
    }
    return list;
  }, [snapshot]);

  const showNotice = (msg: string) => {
    setNotice(msg);
    window.setTimeout(() => setNotice(null), 2600);
  };

  const handleImportRelay = async (relay: LocalRelayInfo, setAsFallback = false) => {
    setBusyKey(`import-${relay.id}-${setAsFallback ? 'fb' : 'prov'}`);
    try {
      await importLocalRelay({
        relayId: relay.id,
        setAsManualFallback: setAsFallback,
      });
      showNotice(
        setAsFallback
          ? `已将「${relay.name}」导入服务商并设为 Tier 3 手工兜底`
          : `已将「${relay.name}」导入至服务商列表`,
      );
    } finally {
      setBusyKey(null);
    }
  };

  const handleImportChannel = async (relayId: string, channelId: string, channelName: string) => {
    setBusyKey(`channel-${channelId}`);
    try {
      await importLocalRelay({
        relayId,
        channelId,
      });
      showNotice(`已从 CC Switch 导入渠道「${channelName}」到服务商列表`);
    } finally {
      setBusyKey(null);
    }
  };

  const handleOverrideChange = async (agentId: string, modelId: string | null) => {
    setBusyKey(`override-${agentId}`);
    try {
      await setCliModelOverride(agentId, modelId);
      showNotice(
        modelId
          ? `已将 ${agentId} 执行模型指定为 ${modelId}`
          : `已恢复 ${agentId} 跟随原生 CLI / Magpie 配置`,
      );
    } finally {
      setBusyKey(null);
    }
  };

  const relays = snapshot?.relays ?? [];
  const cliBindings = snapshot?.cliBindings ?? [];

  const filterModels = (models: LocalRelayModelInfo[]) => {
    const q = modelQuery.trim().toLowerCase();
    return models.filter((m) => {
      if (tierFilter !== 'all' && m.tier !== tierFilter) return false;
      if (q && !m.modelId.toLowerCase().includes(q)) return false;
      return true;
    });
  };

  return (
    <div className="space-y-4">
      {/* 头部说明与扫描按钮 */}
      <div className="flex flex-wrap items-start justify-between gap-2 pb-3 border-b border-ao-hairline">
        <div>
          <h3 className="text-[13px] font-medium text-ao-primary flex items-center gap-1.5">
            <Network className="w-4 h-4 text-sky-500" />
            <span>本地中转网关兼容与模型指派（Magpie / CC Switch / 本地代理）</span>
          </h3>
          <p className="text-[11px] text-ao-muted mt-1 flex items-center gap-1.5">
            <ShieldCheck className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
            <span>
              只读取你在下方同意的来源，不会把密钥显示出来；扫描结果默认仅用于查看，需你显式点击导入或指派后才参与调度。
            </span>
          </p>
        </div>

        <button
          type="button"
          data-testid="local-relays-rescan-btn"
          disabled={scanning}
          onClick={() => void refreshLocalRelays(true)}
          className="h-7 px-2.5 rounded-md border border-ao-hairline bg-ao-canvas hover:bg-ao-hover text-[11.5px] text-ao-primary flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
        >
          <RefreshCw className={`w-3.5 h-3.5 ${scanning ? 'animate-spin' : ''}`} />
          <span>{scanning ? '扫描中…' : '重新扫描'}</span>
        </button>
      </div>

      {notice && (
        <div className="px-3 py-1.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 text-[11.5px] text-emerald-600 dark:text-emerald-400 flex items-center gap-1.5">
          <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
          <span>{notice}</span>
        </div>
      )}

      <ExternalSourcesPanel onChanged={() => void refreshLocalRelays(true)} />

      {/* 区块 1：本机 CLI 中转绑定与显式模型覆盖 */}
      <div className="p-3.5 rounded-lg bg-ao-canvas border border-ao-hairline space-y-2.5">
        <div className="flex items-center justify-between">
          <div className="text-[12px] font-medium text-ao-primary flex items-center gap-1.5">
            <Terminal className="w-3.5 h-3.5 text-sky-500" />
            <span>本机 CLI 绑定状态与主程序模型覆盖</span>
          </div>
          <span className="text-[10.5px] text-ao-muted">
            选定后派发该 CLI 时将直接透传指定模型，选回默认则跟随 Magpie 外部配置
          </span>
        </div>

        <div className="grid grid-cols-1 gap-2">
          {cliBindings.map((b) => {
            const linkedRelay = relays.find((r) => r.id === b.viaRelayId);
            return (
              <div
                key={b.agentId}
                className="p-2.5 rounded-md border border-ao-hairline bg-ao-surface flex flex-col sm:flex-row sm:items-center justify-between gap-2"
              >
                <div className="min-w-0 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-1.5 text-[12px]">
                    <span className="font-medium text-ao-primary">{b.agentName}</span>
                    {linkedRelay ? (
                      <span className="px-1.5 py-0.5 rounded text-[10px] border border-sky-500/25 bg-sky-500/10 text-sky-600 dark:text-sky-400">
                        经由 {linkedRelay.name}
                      </span>
                    ) : b.baseUrl ? (
                      <span className="px-1.5 py-0.5 rounded text-[10px] border border-ao-hairline bg-ao-elevated text-ao-secondary">
                        自定义端点
                      </span>
                    ) : (
                      <span className="px-1.5 py-0.5 rounded text-[10px] border border-ao-hairline bg-ao-elevated text-ao-muted">
                        官方直连 / 默认
                      </span>
                    )}
                    {b.overrideModel && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] border border-purple-500/30 bg-purple-500/10 text-purple-600 dark:text-purple-400 font-mono-tabular">
                        已覆盖
                      </span>
                    )}
                  </div>
                  <div className="text-[10.5px] font-mono-tabular text-ao-muted truncate">
                    原生模型: {b.currentModel || '未配置'} · 网关: {b.baseUrl || '默认端点'}
                  </div>
                </div>

                <div className="flex items-center gap-1.5 shrink-0">
                  <select
                    data-testid={`cli-override-select-${b.agentId}`}
                    disabled={busyKey === `override-${b.agentId}`}
                    value={b.overrideModel ?? ''}
                    onChange={(e) =>
                      void handleOverrideChange(b.agentId, e.target.value || null)
                    }
                    className="h-7 max-w-[230px] px-2 rounded-md bg-ao-canvas border border-ao-hairline text-[11px] font-mono-tabular text-ao-primary outline-none focus:border-sky-500/60"
                  >
                    <option value="">跟随外部原生配置（Magpie / CLI 默认）</option>
                    {assignableModels.length > 0 && (
                      <optgroup label="本地中转已探测模型">
                        {assignableModels.map(({ relayName, model }) => (
                          <option key={model.modelId} value={model.modelId}>
                            [{TIER_BADGE[model.tier].label}] {model.modelId} ({relayName})
                          </option>
                        ))}
                      </optgroup>
                    )}
                    {b.overrideModel &&
                      !assignableModels.some((x) => x.model.modelId === b.overrideModel) && (
                        <option value={b.overrideModel}>{b.overrideModel}</option>
                      )}
                  </select>
                </div>
              </div>
            );
          })}
        </div>
      </div>

      {/* 区块 2：已发现本地中转程序卡片 */}
      <div className="space-y-3">
        {relays.map((relay) => {
          const filteredModels = filterModels(relay.models);
          const channelApps = Array.from(new Set(relay.channels.map((c) => c.appType)));
          const visibleChannels =
            channelAppFilter === 'all'
              ? relay.channels
              : relay.channels.filter((c) => c.appType === channelAppFilter);

          return (
            <div
              key={relay.id}
              data-testid={`local-relay-card-${relay.id}`}
              className="p-3.5 rounded-lg bg-ao-canvas border border-ao-hairline space-y-3"
            >
              {/* 卡片头部 */}
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="space-y-1 min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[12.5px] font-semibold text-ao-primary">
                      {relay.name}
                    </span>
                    {relay.online ? (
                      <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10px] border border-emerald-500/30 bg-emerald-500/10 text-emerald-600 dark:text-emerald-400">
                        <CheckCircle2 className="w-3 h-3" />
                        <span>在线</span>
                      </span>
                    ) : relay.installed ? (
                      <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10px] border border-ao-hairline bg-ao-elevated text-ao-secondary">
                        <span>{relay.kind === 'cc-switch' ? '配置已就绪' : '未运行'}</span>
                      </span>
                    ) : (
                      <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-[10px] border border-ao-hairline bg-ao-elevated text-ao-muted">
                        <XCircle className="w-3 h-3" />
                        <span>未安装</span>
                      </span>
                    )}

                    {relay.importedProviderId && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] border border-sky-500/25 bg-sky-500/10 text-sky-600 dark:text-sky-400">
                        已同步到服务商
                      </span>
                    )}
                  </div>

                  <div className="text-[11px] text-ao-secondary">{relay.summary}</div>

                  <div className="flex flex-wrap items-center gap-2 text-[10.5px] font-mono-tabular text-ao-muted">
                    {relay.baseUrl && <span>网关: {relay.baseUrl}</span>}
                    {relay.boundClis.length > 0 && (
                      <span>已接管 CLI: {relay.boundClis.join(' / ')}</span>
                    )}
                  </div>
                </div>

                {/* 网关级操作按钮（Magpie / 通用代理） */}
                {(relay.kind === 'magpie' || relay.kind === 'generic-local') && relay.baseUrl && (
                  <div className="flex items-center gap-1.5 shrink-0">
                    <button
                      type="button"
                      data-testid={`relay-import-btn-${relay.id}`}
                      disabled={Boolean(busyKey)}
                      onClick={() => void handleImportRelay(relay, false)}
                      className="h-7 px-2.5 rounded-md bg-sky-600 hover:bg-sky-500 text-white text-[11px] font-medium flex items-center gap-1 cursor-pointer disabled:opacity-50"
                    >
                      <DownloadCloud className="w-3.5 h-3.5" />
                      <span>
                        {relay.importedProviderId ? '更新同步服务商' : '一键导入为服务商'}
                      </span>
                    </button>
                    <button
                      type="button"
                      disabled={Boolean(busyKey)}
                      onClick={() => void handleImportRelay(relay, true)}
                      className="h-7 px-2 rounded-md border border-ao-hairline bg-ao-surface hover:bg-ao-hover text-[11px] text-ao-primary cursor-pointer disabled:opacity-50"
                    >
                      导入并设为兜底
                    </button>
                  </div>
                )}
              </div>

              {/* Magpie / 通用代理模型浏览与快捷指派 */}
              {(relay.kind === 'magpie' || relay.kind === 'generic-local') &&
                relay.models.length > 0 && (
                  <div className="pt-2.5 border-t border-ao-hairline space-y-2">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-1">
                        {(['all', 'free', 'cheap', 'flagship'] as const).map((tier) => (
                          <button
                            key={tier}
                            type="button"
                            onClick={() => setTierFilter(tier)}
                            className={`px-2 py-0.5 rounded text-[10.5px] border cursor-pointer transition-colors ${
                              tierFilter === tier
                                ? 'bg-ao-surface border-sky-500/40 text-ao-primary font-medium'
                                : 'bg-transparent border-ao-hairline text-ao-muted hover:text-ao-primary'
                            }`}
                          >
                            {tier === 'all'
                              ? `全部 (${relay.models.length})`
                              : `${TIER_BADGE[tier].label} (${relay.models.filter((m) => m.tier === tier).length})`}
                          </button>
                        ))}
                      </div>

                      <div className="relative">
                        <Search className="w-3 h-3 text-ao-muted absolute left-2 top-1/2 -translate-y-1/2" />
                        <input
                          type="text"
                          value={modelQuery}
                          onChange={(e) => setModelQuery(e.target.value)}
                          placeholder="搜索模型名..."
                          className="h-6 pl-6 pr-2 w-44 rounded bg-ao-surface border border-ao-hairline text-[11px] text-ao-primary outline-none focus:border-sky-500/50"
                        />
                      </div>
                    </div>

                    <div className="max-h-52 overflow-y-auto pr-1 space-y-1">
                      {filteredModels.map((m) => {
                        const badge = TIER_BADGE[m.tier];
                        return (
                          <div
                            key={m.modelId}
                            className="px-2.5 py-1.5 rounded border border-ao-hairline bg-ao-surface flex flex-wrap items-center justify-between gap-2 text-[11px]"
                          >
                            <div className="flex items-center gap-2 min-w-0">
                              <Cpu className="w-3 h-3 text-ao-muted shrink-0" />
                              <span className="font-mono-tabular text-ao-primary truncate">
                                {m.modelId}
                              </span>
                              <span
                                className={`px-1.5 py-0.5 rounded text-[9.5px] border ${badge.cls}`}
                              >
                                {badge.label}
                              </span>
                            </div>

                            <div className="flex items-center gap-1 shrink-0">
                              {(['codex', 'opencode', 'claude', 'antigravity', 'grok'] as const).map((cliId) => (
                                <button
                                  key={cliId}
                                  type="button"
                                  disabled={Boolean(busyKey)}
                                  onClick={() => void handleOverrideChange(cliId, m.modelId)}
                                  className="px-1.5 py-0.5 rounded border border-ao-hairline bg-ao-canvas hover:bg-ao-hover text-[10px] text-ao-secondary hover:text-ao-primary cursor-pointer"
                                >
                                  指派给 {cliId}
                                </button>
                              ))}
                            </div>
                          </div>
                        );
                      })}
                      {filteredModels.length === 0 && (
                        <div className="text-[11px] text-ao-muted py-3 text-center">
                          无匹配模型，可切换筛选条件查看
                        </div>
                      )}
                    </div>
                  </div>
                )}

              {/* CC Switch 渠道列表 */}
              {relay.kind === 'cc-switch' && relay.channels.length > 0 && (
                <div className="pt-2.5 border-t border-ao-hairline space-y-2">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="text-[11px] font-medium text-ao-secondary">
                      只读读取到 {relay.channels.length} 个渠道配置（密钥已脱敏隐身）
                    </span>
                    <div className="flex flex-wrap items-center gap-1">
                      <button
                        type="button"
                        onClick={() => setChannelAppFilter('all')}
                        className={`px-2 py-0.5 rounded text-[10px] border cursor-pointer ${
                          channelAppFilter === 'all'
                            ? 'bg-ao-surface border-sky-500/40 text-ao-primary'
                            : 'border-ao-hairline text-ao-muted hover:text-ao-primary'
                        }`}
                      >
                        全部
                      </button>
                      {channelApps.map((app) => (
                        <button
                          key={app}
                          type="button"
                          onClick={() => setChannelAppFilter(app)}
                          className={`px-2 py-0.5 rounded text-[10px] border cursor-pointer ${
                            channelAppFilter === app
                              ? 'bg-ao-surface border-sky-500/40 text-ao-primary'
                              : 'border-ao-hairline text-ao-muted hover:text-ao-primary'
                          }`}
                        >
                          {app}
                        </button>
                      ))}
                    </div>
                  </div>

                  <div className="max-h-56 overflow-y-auto pr-1 space-y-1.5">
                    {visibleChannels.map((ch) => (
                      <div
                        key={`${ch.appType}-${ch.id}`}
                        className="px-2.5 py-2 rounded border border-ao-hairline bg-ao-surface flex flex-wrap items-center justify-between gap-2"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <div className="flex flex-wrap items-center gap-1.5 text-[11.5px]">
                            <span className="px-1.5 py-0.5 rounded text-[9.5px] border border-ao-hairline bg-ao-elevated font-mono-tabular text-ao-secondary">
                              {ch.appType}
                            </span>
                            <span className="font-medium text-ao-primary">{ch.name}</span>
                            {ch.isCurrent && (
                              <span className="px-1.5 py-0.5 rounded text-[9.5px] border border-emerald-500/30 bg-emerald-500/10 text-emerald-600 dark:text-emerald-400">
                                当前激活
                              </span>
                            )}
                            {ch.hasCredential && (
                              <span
                                title="本地已保存凭证（传输与界面全脱敏）"
                                className="inline-flex items-center gap-0.5 text-[9.5px] text-ao-muted"
                              >
                                <KeyRound className="w-2.5 h-2.5" />
                                <span>已鉴权</span>
                              </span>
                            )}
                          </div>
                          <div className="text-[10.5px] font-mono-tabular text-ao-muted truncate">
                            {ch.baseUrl || '官方直连（无自定义网关）'}
                            {ch.modelId ? ` · 模型: ${ch.modelId}` : ''}
                          </div>
                        </div>

                        {ch.baseUrl && (
                          <button
                            type="button"
                            data-testid={`relay-channel-import-${ch.id}`}
                            disabled={Boolean(busyKey)}
                            onClick={() => void handleImportChannel(relay.id, ch.id, ch.name)}
                            className="h-6 px-2 rounded border border-ao-hairline bg-ao-canvas hover:bg-ao-hover text-[10.5px] text-ao-primary cursor-pointer disabled:opacity-50 shrink-0"
                          >
                            导入为服务商
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
};
