import React, { useMemo } from 'react';
import { AnimatePresence, motion } from 'framer-motion';
import { RefreshCw } from 'lucide-react';
import type { AgentInfo, AgentModelQuota, ThreadNode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { isAgentBusy } from '../utils/shownStatus';
import {
  formatResetCountdown,
  formatShortModelName,
  formatTokenCount,
  formatUsedTokensLabel,
  getQuotaSourceLabel,
  getUsageVisualTone,
  resolveAgentQuota,
} from '../utils/modelQuota';
import { MOTION_FAST } from '../utils/motion';
import { TONE_NAMES } from '../utils/memberState';
import { MemberAvatar } from './MemberAvatar';
import { ThinkingLevelBadge } from './ThinkingLevelBadge';
import { usePopover } from './usePopover';
import { teamUsageSummary } from './uiNames.ts';
import { useTeam } from './useTeam';

interface UsageItem {
  agent: AgentInfo;
  quota: AgentModelQuota;
  activeThread?: ThreadNode;
  latestThread?: ThreadNode;
  isBusy: boolean;
}

const BUSY_THREAD = new Set(['DISPATCHING', 'RUNNING', 'REVIEWING', 'REWORKING']);

/** 团队人数与用量：名单标题旁的一句「几人可用」，点开看每个人用了多少、用的哪个模型。 */
export const TeamUsage: React.FC<{ compact?: boolean }> = ({ compact = false }) => {
  const agents = useOfficeStore((s) => s.agents);
  const providers = useOfficeStore((s) => s.providers);
  const customAgents = useOfficeStore((s) => s.customAgents);
  const threads = useOfficeStore((s) => s.threads);
  const ptyBuffers = useOfficeStore((s) => s.ptyBuffers);
  const refreshing = useOfficeStore((s) => s.refreshingQuotas);
  const refresh = useOfficeStore((s) => s.refreshAgentQuotas);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const wsStatus = useOfficeStore((s) => s.wsStatus);
  // What each is at: the same answer as at the avatars of the rail.
  const { members } = useTeam();
  const nowOf = new Map(members.map((m) => [m.agent.id, m]));
  const { open, setOpen, triggerRef, panelRef, style } = usePopover({ width: 360, placement: compact ? 'right' : 'below' });

  const items = useMemo<UsageItem[]>(() => {
    const mapped = agents.map((agent) => {
      const own = threads.filter((t) => t.agentId === agent.id).sort((a, b) => b.updatedAt - a.updatedAt);
      const activeThread = own.find((t) => BUSY_THREAD.has(t.status));
      const latestThread = own[0];
      return {
        agent,
        activeThread,
        latestThread,
        isBusy: isAgentBusy(agent, own),
        quota: resolveAgentQuota({ agent, thread: activeThread ?? latestThread, providers, customAgents, threads, ptyBuffers }),
      };
    });
    const relevant = mapped.filter((i) => i.agent.installed || i.isBusy || Boolean(i.latestThread));
    return (relevant.length ? relevant : mapped).sort((a, b) => {
      if (a.isBusy !== b.isBusy) return a.isBusy ? -1 : 1;
      if (a.agent.installed !== b.agent.installed) return a.agent.installed ? -1 : 1;
      return a.agent.displayName.localeCompare(b.agent.displayName);
    });
  }, [agents, customAgents, providers, ptyBuffers, threads]);

  const ready = items.filter((i) => i.agent.installed && i.agent.status !== 'OFFLINE');
  const busy = ready.filter((i) => nowOf.get(i.agent.id)?.now?.tone === 'working').length;
  const total = items.reduce((sum, i) => sum + (i.quota.usedTokens ?? 0), 0);
  const summary = teamUsageSummary(busy, ready.length, wsStatus);

  const pick = (item: UsageItem) => {
    setOpen(false);
    const target = item.activeThread ?? item.latestThread;
    if (target) {
      selectThread(target.id, true, true, 'terminal');
      return;
    }
    window.dispatchEvent(new CustomEvent('ao:insert-composer-text', { detail: { text: `@${item.agent.name} ` } }));
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        data-testid="footer-agents-popover-trigger"
        data-ready={ready.length}
        data-busy={busy}
        data-live={summary.live ? 'true' : 'false'}
        aria-expanded={open}
        aria-haspopup="dialog"
        title={compact ? `${summary.text}，点开看每位成员用了多少` : '看看每位成员用了多少'}
        aria-label={compact ? `${summary.text}，看用量` : undefined}
        onClick={() => setOpen((v) => !v)}
        className={`h-6 px-2 rounded-md text-ao-caption ao-btn-quiet cursor-pointer whitespace-nowrap ${
          open ? 'bg-ao-active text-ao-primary' : summary.live ? 'text-ao-muted hover:text-ao-primary' : 'text-ao-muted'
        }`}
      >
        {compact ? `${ready.length} 人` : summary.text}
      </button>
      <AnimatePresence>
        {open && (
          <motion.div
            ref={panelRef}
            style={style}
            initial={{ opacity: 0, y: -4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -4 }}
            transition={MOTION_FAST}
            role="dialog"
            aria-label="成员用量"
            data-testid="footer-agents-popover"
            className="z-50 rounded-xl bg-ao-surface border border-ao-hairline shadow-ao-modal overflow-hidden flex flex-col"
          >
            <div className="h-10 px-3 flex items-center justify-between gap-2 border-b border-ao-hairline">
              <span className="text-ao-body font-medium text-ao-primary">
                用量{total > 0 && <span className="ml-2 text-ao-muted font-normal">一共 {formatUsedTokensLabel(total)}</span>}
              </span>
              <button
                type="button"
                data-testid="refresh-quotas-btn"
                aria-label="刷新模型用量"
                disabled={refreshing}
                onClick={() => void refresh()}
                className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 ao-btn-quiet cursor-pointer disabled:opacity-50"
              >
                <RefreshCw className={`w-3 h-3 ${refreshing ? 'animate-spin' : ''}`} aria-hidden="true" />
                刷新
              </button>
            </div>
            <div className="max-h-[360px] overflow-y-auto py-1">
              {items.length === 0 && <p className="px-3 py-6 text-center text-ao-body text-ao-muted">还没有成员</p>}
              {items.map((item) => {
                const { agent, quota, isBusy } = item;
                const presence = nowOf.get(agent.id)?.presence;
                const at = presence?.tone ?? (agent.installed ? undefined : 'absent');
                const tone = getUsageVisualTone(quota.usedTokens, isBusy);
                const level = item.activeThread?.thinkingLevel ?? item.latestThread?.thinkingLevel ?? quota.thinkingLevel;
                const reason = item.activeThread?.thinkingReason ?? item.latestThread?.thinkingReason;
                const detail =
                  quota.promptTokens !== undefined || quota.completionTokens !== undefined
                    ? `读 ${formatTokenCount(quota.promptTokens ?? 0)} · 写 ${formatTokenCount(quota.completionTokens ?? 0)}`
                    : formatResetCountdown(quota.resetAt) ?? getQuotaSourceLabel(quota.source);
                return (
                  <button
                    key={agent.id}
                    type="button"
                    data-testid={`footer-agent-quota-${agent.id}`}
                    data-active={isBusy ? 'true' : 'false'}
                    data-quota-level={tone.level}
                    onClick={() => pick(item)}
                    className="w-full px-3 py-2 flex items-start gap-3 text-left hover:bg-ao-hover transition-colors duration-ao-fast cursor-pointer"
                  >
                    <MemberAvatar agent={agent} size="md" tone={at} mark={presence?.mark} />
                    <span className="flex-1 min-w-0">
                      <span className="flex items-center justify-between gap-2">
                        <span className="text-ao-body font-medium text-ao-primary truncate">
                          {agent.displayName}
                          {at && TONE_NAMES[at] && <span aria-hidden="true" className={`ml-2 font-normal ${at === 'working' ? 'text-ao-accent' : 'text-ao-secondary'}`}>{presence?.mark ?? TONE_NAMES[at]}</span>}
                          {!agent.installed && <span className="ml-2 font-normal text-ao-muted">还没装好</span>}
                        </span>
                        <span data-testid={`footer-agent-usage-${agent.id}`} className="text-ao-body font-mono-tabular shrink-0" style={{ color: tone.color }}>
                          {formatUsedTokensLabel(quota.usedTokens)}
                        </span>
                      </span>
                      <span className="mt-1 flex items-center justify-between gap-2">
                        <span className="flex items-center gap-1 min-w-0">
                          <span data-testid={`footer-agent-model-${agent.id}`} title={quota.modelId} className="text-ao-caption text-ao-muted font-mono-tabular truncate">
                            {formatShortModelName(quota.modelId)}
                          </span>
                          {level && <ThinkingLevelBadge level={level} compact reason={reason} testId={`footer-agent-thinking-${agent.id}`} />}
                        </span>
                        <span className="text-ao-caption text-ao-muted font-mono-tabular shrink-0">{detail}</span>
                      </span>
                    </span>
                  </button>
                );
              })}
            </div>
            <p className="px-3 py-2 border-t border-ao-hairline text-ao-caption text-ao-muted">
              点一位成员：在忙就看它的过程，空着就在输入框里叫它。
            </p>
          </motion.div>
        )}
      </AnimatePresence>
    </>
  );
};
