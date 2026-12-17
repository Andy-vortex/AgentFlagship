import React, { useEffect, useMemo, useRef, useState } from 'react';
import { ChevronUp, Crown, Loader2, RefreshCw, X } from 'lucide-react';
import type { AgentInfo, AgentModelQuota, ThreadNode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { CliBrandIcon, getCliTheme } from '../utils/cliTheme';
import {
  formatResetCountdown,
  formatShortModelName,
  formatTokenCount,
  formatUsedTokensLabel,
  getQuotaSourceLabel,
  getUsageVisualTone,
  resolveAgentQuota,
} from '../utils/modelQuota';
import { ThinkingLevelBadge } from './ThinkingLevelBadge';

interface AgentQuotaItem {
  agent: AgentInfo;
  quota: AgentModelQuota;
  activeThread?: ThreadNode;
  latestThread?: ThreadNode;
  isBusy: boolean;
}

const ACTIVE_AGENT_STATUSES = new Set([
  'RUNNING',
  'REWORKING',
  'PLANNING',
  'AWAITING_PLAN_APPROVAL',
]);

const ACTIVE_THREAD_STATUSES = new Set([
  'DISPATCHING',
  'RUNNING',
  'REVIEWING',
  'REWORKING',
]);

const MAX_INLINE_BUSY_CHIPS = 2;

/**
 * 工作窗口底部极简 IDE 状态栏（30px）：
 * - 左区：MCP 连接态呼吸灯（断线可点击重连）+ 活跃 Agent 自动冒泡（空闲时仅展示主指挥极简摘要）
 * - 右区：聚合监控入口（点击向上弹出完整 Agent 列表与 Token 明细 Popover）+ 快捷刷新按钮
 */
export const WorkStatusFooter: React.FC = () => {
  const agents = useOfficeStore((s) => s.agents);
  const providers = useOfficeStore((s) => s.providers);
  const customAgents = useOfficeStore((s) => s.customAgents);
  const threads = useOfficeStore((s) => s.threads);
  const ptyBuffers = useOfficeStore((s) => s.ptyBuffers);
  const refreshingQuotas = useOfficeStore((s) => s.refreshingQuotas);
  const wsStatus = useOfficeStore((s) => s.wsStatus);
  const bootstrap = useOfficeStore((s) => s.bootstrap);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const refreshAgentQuotas = useOfficeStore((s) => s.refreshAgentQuotas);

  const [popoverOpen, setPopoverOpen] = useState(false);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    if (!popoverOpen) return;
    const handlePointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        popoverRef.current?.contains(target) ||
        triggerRef.current?.contains(target)
      ) {
        return;
      }
      setPopoverOpen(false);
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setPopoverOpen(false);
      }
    };
    document.addEventListener('mousedown', handlePointerDown);
    document.addEventListener('keydown', handleKeyDown);
    return () => {
      document.removeEventListener('mousedown', handlePointerDown);
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [popoverOpen]);

  const items = useMemo<AgentQuotaItem[]>(() => {
    const mapped = agents.map((agent) => {
      const agentThreads = threads
        .filter((t) => t.agentId === agent.id)
        .sort((a, b) => b.updatedAt - a.updatedAt);
      const activeThread = agentThreads.find((t) => ACTIVE_THREAD_STATUSES.has(t.status));
      const latestThread = agentThreads[0];
      const isBusy = ACTIVE_AGENT_STATUSES.has(agent.status) || Boolean(activeThread);
      const quota = resolveAgentQuota({
        agent,
        thread: activeThread ?? latestThread,
        providers,
        customAgents,
        threads,
        ptyBuffers,
      });
      return {
        agent,
        quota,
        activeThread,
        latestThread,
        isBusy,
      };
    });

    const hasReady = mapped.some((i) => i.agent.installed || i.isBusy || i.latestThread);
    const visible = hasReady
      ? mapped.filter((i) => i.agent.installed || i.isBusy || Boolean(i.latestThread))
      : mapped;

    return visible.sort((a, b) => {
      if (a.isBusy !== b.isBusy) return a.isBusy ? -1 : 1;
      if (a.agent.isSupervisor !== b.agent.isSupervisor) return a.agent.isSupervisor ? -1 : 1;
      if (a.agent.installed !== b.agent.installed) return a.agent.installed ? -1 : 1;
      return a.agent.displayName.localeCompare(b.agent.displayName);
    });
  }, [agents, customAgents, providers, ptyBuffers, threads]);

  const ready = useMemo(() => items.filter(i => i.agent.installed && i.agent.status !== 'OFFLINE'), [items]);
  const busyItems = ready.filter(i => i.isBusy);
  const busyCount = busyItems.length;
  const readyCount = ready.length;
  const openSettings = useOfficeStore(s => s.openSettings);
  const totalUsedTokens = useMemo(
    () => items.reduce((sum, item) => sum + (item.quota.usedTokens ?? 0), 0),
    [items],
  );
  const primaryIdleItem = ready[0] ?? null;

  const handleItemClick = (item: AgentQuotaItem) => {
    setPopoverOpen(false);
    const targetThread = item.activeThread ?? item.latestThread;
    if (targetThread) {
      selectThread(targetThread.id, true, true, 'terminal');
      return;
    }
    window.dispatchEvent(
      new CustomEvent('ao:insert-composer-text', {
        detail: { text: `@${item.agent.name} ` },
      }),
    );
  };

  const syncMeta =
    wsStatus === 'connected'
      ? { color: '#10B981', text: '内核已连接', pulse: true }
      : wsStatus === 'connecting'
        ? { color: '#F59E0B', text: '重连中', pulse: true }
        : { color: '#EF4444', text: '离线 · 点击重连', pulse: false };

  return (
    <footer
      data-testid="work-status-footer"
      className="h-[30px] shrink-0 bg-ao-rail border-t border-ao-hairline px-3 flex items-center justify-between gap-2 text-ao-body select-none z-20"
    >
      {/* 左侧：MCP 连接态 + 活跃冒泡（空闲时仅显示主指挥极简摘要） */}
      <div className="flex items-center gap-2 min-w-0 flex-1">
        {wsStatus === 'disconnected' ? (
          <button
            type="button"
            onClick={() => void bootstrap()}
            title="连接已断开，点击重新连接调度内核"
            className="h-[22px] px-1.5 rounded hover:bg-ao-hover flex items-center gap-1.5 text-ao-body font-medium cursor-pointer transition-colors shrink-0"
            style={{ color: syncMeta.color }}
          >
            <span
              className="w-1.5 h-1.5 rounded-full shrink-0"
              style={{ backgroundColor: syncMeta.color }}
            />
            <span>{syncMeta.text}</span>
          </button>
        ) : (
          <div
            className="flex items-center gap-1.5 text-ao-body text-ao-secondary font-medium shrink-0"
            title={`调度内核状态: ${syncMeta.text}`}
          >
            <span
              className={`w-1.5 h-1.5 rounded-full shrink-0 ${syncMeta.pulse ? 'animate-pulse' : ''}`}
              style={{ backgroundColor: syncMeta.color }}
            />
            <span className="hidden sm:inline">{syncMeta.text}</span>
          </div>
        )}

        <span className="h-3.5 w-[1px] bg-ao-hairline shrink-0 hidden sm:inline-block" aria-hidden="true" />

        {/* 活跃自动冒泡 / 空闲静默摘要 */}
        <div className="flex items-center gap-1.5 min-w-0 overflow-hidden">
          {busyCount > 0 ? (
            <>
              {busyItems.slice(0, MAX_INLINE_BUSY_CHIPS).map((item) => {
                const { agent, quota } = item;
                const theme = getCliTheme(agent.id || agent.name, agent.kind);
                return (
                  <button
                    key={agent.id}
                    type="button"
                    data-testid={`footer-busy-chip-${agent.id}`}
                    onClick={() => handleItemClick(item)}
                    title={`点击定位 ${agent.displayName} 实时终端`}
                    className="h-[22px] px-2 rounded flex items-center gap-1.5 min-w-0 max-w-[240px] cursor-pointer transition-colors hover:brightness-95"
                    style={{ backgroundColor: theme.softBg }}
                  >
                    <CliBrandIcon
                      agentIdOrName={agent.id || agent.name}
                      kind={agent.kind}
                      size={12}
                    />
                    <Loader2
                      className="w-3 h-3 animate-spin shrink-0"
                      style={{ color: theme.brandColor }}
                    />
                    <span className="text-ao-body font-medium text-ao-primary truncate">
                      {agent.displayName}
                    </span>
                    <span className="text-ao-muted text-ao-caption shrink-0">·</span>
                    <span className="text-ao-caption font-mono-tabular text-ao-secondary truncate">
                      {formatShortModelName(quota.modelId)}
                    </span>
                  </button>
                );
              })}
              {busyCount > MAX_INLINE_BUSY_CHIPS && (
                <button
                  type="button"
                  onClick={() => setPopoverOpen((v) => !v)}
                  className="h-[22px] px-1.5 rounded bg-ao-elevated hover:bg-ao-hover text-ao-caption font-mono-tabular text-ao-secondary shrink-0 cursor-pointer transition-colors"
                >
                  +{busyCount - MAX_INLINE_BUSY_CHIPS} 运行中
                </button>
              )}
            </>
          ) : primaryIdleItem ? (
            <button
              type="button"
              onClick={() => setPopoverOpen((v) => !v)}
              title="点击展开全部 Agent 监控面板"
              className="h-[22px] px-1.5 rounded hover:bg-ao-hover flex items-center gap-1.5 min-w-0 max-w-[280px] text-ao-secondary hover:text-ao-primary cursor-pointer transition-colors"
            >
              <CliBrandIcon
                agentIdOrName={primaryIdleItem.agent.id || primaryIdleItem.agent.name}
                kind={primaryIdleItem.agent.kind}
                size={12}
              />
              <span className="font-medium text-ao-primary truncate flex items-center gap-1">
                <span className="truncate">{primaryIdleItem.agent.displayName}</span>
                {primaryIdleItem.agent.isSupervisor && (
                  <Crown className="w-3 h-3 text-ao-muted shrink-0" />
                )}
              </span>
              <span className="text-ao-muted text-ao-caption shrink-0">·</span>
              <span className="text-ao-caption font-mono-tabular text-ao-muted truncate">
                {formatShortModelName(primaryIdleItem.quota.modelId)}
              </span>
            </button>
          ) : (
            <button type="button" onClick={() => openSettings('providers')} className="text-ao-body hover:underline text-ao-secondary truncate">
              暂无可用成员 · 配置模型
            </button>
          )}
        </div>
      </div>

      {/* 右侧：聚合监控触发器 + 快捷刷新 */}
      <div className="flex items-center gap-1 shrink-0">
        <button
          ref={triggerRef}
          type="button"
          data-testid="footer-agents-popover-trigger"
          aria-expanded={popoverOpen}
          onClick={() => setPopoverOpen((v) => !v)}
          title="展开/收起全部 Agent 运行与用量面板"
          className={`h-[22px] px-2 rounded flex items-center gap-1.5 text-ao-body transition-colors cursor-pointer ${
            popoverOpen
              ? 'bg-ao-hover text-ao-primary'
              : 'hover:bg-ao-hover text-ao-secondary hover:text-ao-primary'
          }`}
        >
          {/* 微缩品牌图标栈（最多 3 个） */}
          {items.length > 0 && (
            <span className="hidden md:flex items-center -space-x-1 mr-0.5">
              {items.slice(0, 3).map((item) => (
                <span
                  key={item.agent.id}
                  className="w-4 h-4 rounded-full bg-ao-surface border border-ao-hairline flex items-center justify-center"
                >
                  <CliBrandIcon
                    agentIdOrName={item.agent.id || item.agent.name}
                    kind={item.agent.kind}
                    size={10}
                  />
                </span>
              ))}
            </span>
          )}

          <span className="font-mono-tabular font-medium">
            {busyCount > 0 ? (
              <span className="text-ao-accent">运行 {busyCount}/{readyCount}</span>
            ) : (
              <span>{readyCount ? readyCount + ' 就绪' : '0 人可用'}</span>
            )}
          </span>

          {totalUsedTokens > 0 && (
            <>
              <span className="text-ao-muted text-ao-caption hidden sm:inline">·</span>
              <span className="hidden sm:inline font-mono-tabular text-ao-muted">
                {formatUsedTokensLabel(totalUsedTokens)}
              </span>
            </>
          )}

          <ChevronUp
            className={`w-3.5 h-3.5 text-ao-muted transition-transform duration-150 ${
              popoverOpen ? 'rotate-180 text-ao-primary' : ''
            }`}
          />
        </button>

        <button
          type="button"
          data-testid="refresh-quotas-btn"
          aria-label="刷新模型用量"
          title="刷新各 Agent 当前模型与实时 Token 用量"
          disabled={refreshingQuotas}
          onClick={() => void refreshAgentQuotas()}
          className="h-[22px] w-[22px] rounded hover:bg-ao-hover text-ao-secondary hover:text-ao-primary flex items-center justify-center transition-colors disabled:opacity-50 cursor-pointer"
        >
          <RefreshCw className={`w-3 h-3 ${refreshingQuotas ? 'animate-spin text-ao-accent' : ''}`} />
        </button>
      </div>

      {/* 向上弹出的 Agent 实时监控面板（Popover） */}
      {popoverOpen && (
        <div
          ref={popoverRef}
          data-testid="footer-agents-popover"
          className="fixed bottom-[36px] right-3 z-50 w-[392px] max-w-[calc(100vw-24px)] rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal overflow-hidden flex flex-col"
        >
          {/* 面板顶栏 */}
          <div className="px-3.5 py-2.5 border-b border-ao-hairline flex items-center justify-between gap-2 ">
            <div className="flex items-center gap-2 min-w-0">
              <span className="text-ao-body font-semibold text-ao-primary">
                Agent 运行与用量
              </span>
              <span className="px-1.5 py-0.5 rounded bg-ao-elevated border border-ao-hairline text-ao-caption font-mono-tabular text-ao-secondary">
                {readyCount ? `运行 ${busyCount}/${readyCount}` : '暂无可用成员'}
              </span>
              {totalUsedTokens > 0 && (
                <span className="text-ao-caption font-mono-tabular text-ao-muted truncate">
                  共 {formatUsedTokensLabel(totalUsedTokens)}
                </span>
              )}
            </div>
            <div className="flex items-center gap-1 shrink-0">
              <button
                type="button"
                disabled={refreshingQuotas}
                onClick={() => void refreshAgentQuotas()}
                title="刷新用量"
                className="h-6 px-1.5 rounded hover:bg-ao-hover text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer transition-colors disabled:opacity-50"
              >
                <RefreshCw className={`w-3 h-3 ${refreshingQuotas ? 'animate-spin text-ao-accent' : ''}`} />
                <span>刷新</span>
              </button>
              <button
                type="button"
                aria-label="关闭面板"
                onClick={() => setPopoverOpen(false)}
                className="h-6 w-6 rounded hover:bg-ao-hover text-ao-muted hover:text-ao-primary flex items-center justify-center cursor-pointer transition-colors"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>

          {/* 面板列表 */}
          <div className="max-h-[360px] overflow-y-auto divide-y divide-ao-hairline">
            {items.length === 0 ? (
              <div className="px-4 py-6 text-center text-ao-body text-ao-muted">
                暂无已注册的 Agent 成员
              </div>
            ) : (
              items.map((item) => {
                const { agent, quota, isBusy } = item;
                const theme = getCliTheme(agent.id || agent.name, agent.kind);
                const tone = getUsageVisualTone(quota.usedTokens, isBusy);
                const usedLabel = formatUsedTokensLabel(quota.usedTokens);
                const thinkingLevel =
                  item.activeThread?.thinkingLevel ??
                  item.latestThread?.thinkingLevel ??
                  quota.thinkingLevel;
                const thinkingReason =
                  item.activeThread?.thinkingReason ?? item.latestThread?.thinkingReason;
                const resetLabel = formatResetCountdown(quota.resetAt);

                return (
                  <button
                    key={agent.id}
                    type="button"
                    data-testid={`footer-agent-quota-${agent.id}`}
                    data-active={isBusy ? 'true' : 'false'}
                    data-quota-level={tone.level}
                    onClick={() => handleItemClick(item)}
                    className="w-full px-3.5 py-2.5 text-left hover:bg-ao-hover transition-colors cursor-pointer flex flex-col gap-1.5"
                    style={{
                      backgroundColor: isBusy ? theme.softBg : undefined,
                    }}
                  >
                    {/* 第一行：身份 + 状态 + 累计 Token */}
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-1.5 min-w-0">
                        <CliBrandIcon
                          agentIdOrName={agent.id || agent.name}
                          kind={agent.kind}
                          size={14}
                        />
                        <span className="text-ao-body font-semibold text-ao-primary truncate">
                          {agent.displayName}
                        </span>
                        {agent.isSupervisor && (
                          <Crown className="w-3 h-3 text-ao-muted shrink-0" />
                        )}
                        {isBusy ? (
                          <span
                            className="inline-flex items-center gap-1 px-1.5 py-[1px] rounded text-ao-caption font-medium shrink-0"
                            style={{ color: theme.brandColor }}
                          >
                            <Loader2 className="w-2.5 h-2.5 animate-spin" />
                            使用中
                          </span>
                        ) : !agent.installed ? (
                          <span className="px-1.5 py-[1px] rounded bg-ao-elevated text-ao-caption text-ao-muted shrink-0">
                            未安装
                          </span>
                        ) : null}
                      </div>

                      <span
                        data-testid={`footer-agent-usage-${agent.id}`}
                        className="text-ao-body font-mono-tabular font-semibold shrink-0"
                        style={{ color: tone.color }}
                      >
                        {usedLabel}
                      </span>
                    </div>

                    {/* 第二行：模型 + 思考强度 + 输入/输出或来源 */}
                    <div className="flex items-center justify-between gap-2 pl-5">
                      <div className="flex items-center gap-1.5 min-w-0">
                        <span
                          data-testid={`footer-agent-model-${agent.id}`}
                          className="text-ao-caption font-mono-tabular text-ao-secondary truncate"
                          title={quota.modelId}
                        >
                          {formatShortModelName(quota.modelId)}
                        </span>
                        {thinkingLevel && (
                          <ThinkingLevelBadge
                            level={thinkingLevel}
                            compact
                            reason={thinkingReason}
                            testId={`footer-agent-thinking-${agent.id}`}
                          />
                        )}
                      </div>

                      <span className="text-ao-caption font-mono-tabular text-ao-muted shrink-0">
                        {quota.promptTokens !== undefined || quota.completionTokens !== undefined
                          ? `入 ${formatTokenCount(quota.promptTokens ?? 0)} / 出 ${formatTokenCount(quota.completionTokens ?? 0)}`
                          : resetLabel ?? getQuotaSourceLabel(quota.source)}
                      </span>
                    </div>
                  </button>
                );
              })
            )}
          </div>

          {/* 面板底栏提示 */}
          <div className="px-3.5 py-2 border-t border-ao-hairline  text-ao-caption text-ao-muted flex items-center justify-between">
            <span>点击任意 Agent 定位终端或插入 @点名</span>
            <span className="font-mono-tabular">ESC 关闭</span>
          </div>
        </div>
      )}
    </footer>
  );
};
