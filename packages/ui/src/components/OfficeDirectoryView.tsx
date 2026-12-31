import React, { useMemo, useState } from 'react';
import { tabList } from './tabList.ts';
import {
  AtSign,
  Cpu,
  Crown,
  FileDiff,
  ListChecks,
  RefreshCw,
  RotateCcw,
  Terminal,
  Users,
} from 'lucide-react';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { CliBrandIcon, getCliTheme, getCliTileStyle } from '../utils/cliTheme';
import {
  formatDuration,
  formatTimeHms,
  getThreadStatusMeta,
  SIGNAL_COLORS,
} from '../utils/format';
import { isLiveThread, threadNow } from '../utils/memberState';
import { shownStatus } from '../utils/shownStatus';
import { ToneSign } from './MemberToneMark';
import { useSignals } from './useSignals';
import { useOfficeData } from '../office3d/hooks/useOfficeData';
import { memberStatus, type StatusKey } from '../office3d/logic/members.ts';
import { StatusIcon } from '../office3d/ui/Lists';
import {
  formatShortModelName,
  formatTokenCount,
  formatUsedTokensLabel,
  getQuotaSourceLabel,
  getUsageVisualTone,
  resolveAgentQuota,
} from '../utils/modelQuota';
import { plainGitStart } from '../utils/gitStartText.ts';
import { groupThreadsIntoRuns, newestRun, unplacedAmong } from '../utils/threadBatches';
import { EditProfileButton } from './world/EditProfileButton';
import { MemberTitle } from './org/MemberTitle';
import { orgText } from './org/orgText.ts';
import { useMemberOrgs } from '../org/hooks';
import { supervisorRefusal } from '../org/refusal.ts';
import { useOrgStore } from '../org/store.ts';
import { MemberNameLabel } from './world/MemberNameLabel';
import { useMemberNames } from '../world/hooks';
import {
  ROSTER_ACTION_BUTTON,
  ROSTER_ACTION_ROW,
  ROSTER_OFFLINE_NOTE,
  ROSTER_UNINSTALLED_MENTION_HINT,
  ROSTER_UNINSTALLED_MENTION_HINT_ID,
  rosterMentionProps,
  rosterTaskLine,
} from './rosterCard.ts';
import { UI_TERMS } from './uiNames';

/** Colour of the roster state chip; the icon and the word (same as the office view) carry the meaning. */
const STATUS_COLOR: Record<StatusKey, string> = {
  paused: 'var(--ao-text-primary)', partly: 'var(--ao-text-primary)',
  working: SIGNAL_COLORS.running, reviewing: SIGNAL_COLORS.running, accepting: SIGNAL_COLORS.running, reworking: SIGNAL_COLORS.thinking,
  waitingUser: SIGNAL_COLORS.thinking, failed: SIGNAL_COLORS.error, waitingColleague: 'var(--ao-text-secondary)',
  resting: 'var(--ao-text-secondary)', absent: 'var(--ao-text-secondary)', offline: 'var(--ao-text-secondary)',
};

type RosterFilter = 'all' | 'ready' | 'busy' | 'offline';

/** What an empty roster means under each filter, instead of a blank area. */
const ROSTER_EMPTY_TEXT: Record<RosterFilter, string> = {
  all: '还没有成员。扫描一下本机装好的工具，或在设置里添加。',
  ready: `没有${UI_TERMS.memberReady}的成员。`,
  busy: '没有正在执行的成员。',
  offline: '没有未安装的成员。',
};
type LedgerScope = 'latest' | 'all';
type LedgerStatus = 'all' | 'active' | 'done' | 'failed';

/**
 * 办公室「完整列表」独立功能视图：
 * - 上区：完整智能体花名册（含 CLI / API 成员、当前模型与剩余额度、状态、@点名、切换主控）
 * - 下区：完整工作流任务明细台账（支持当前轮次 / 全部历史 / 状态筛选、直达终端 / Diff / 重试）
 */
export const OfficeDirectoryView: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const agents = useOfficeStore((s) => s.agents);
  const threads = useOfficeStore((s) => s.threads);
  const providers = useOfficeStore((s) => s.providers);
  const customAgents = useOfficeStore((s) => s.customAgents);
  const ptyBuffers = useOfficeStore((s) => s.ptyBuffers);
  const scanningAgents = useOfficeStore((s) => s.scanningAgents);
  const refreshingQuotas = useOfficeStore((s) => s.refreshingQuotas);

  const scanAgents = useOfficeStore((s) => s.scanAgents);
  const refreshAgentQuotas = useOfficeStore((s) => s.refreshAgentQuotas);
  const updateActiveSession = useOfficeStore((s) => s.updateActiveSession);
  const requestInsertMention = useOfficeStore((s) => s.requestInsertMention);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const interveneThread = useOfficeStore((s) => s.interveneThread);
  const closeStageFloat = useOfficeStore((s) => s.closeStageFloat);
  const openSettings = useOfficeStore((s) => s.openSettings);
  const connected = useOfficeStore((s) => s.wsStatus === 'connected');

  const [rosterFilter, setRosterFilter] = useState<RosterFilter>('all');
  const [ledgerScope, setLedgerScope] = useState<LedgerScope>('latest');
  const [ledgerStatus, setLedgerStatus] = useState<LedgerStatus>('all');
  // The roster's filters and the ledger's two filter rows are tab lists (tabList.ts): one Tab stop each,
  // the arrow keys move and switch. Both ledger rows control the same list, which names both choices.
  const rosterTabs = tabList<RosterFilter>({ keys: ['all', 'ready', 'busy', 'offline'], active: rosterFilter, onSelect: setRosterFilter, idPrefix: 'directory-roster', label: '按状态筛选成员' });
  const scopeTabs = tabList<LedgerScope>({ keys: ['latest', 'all'], active: ledgerScope, onSelect: setLedgerScope, idPrefix: 'directory-ledger-scope', label: '任务范围', panelId: 'directory-ledger-panel' });
  const statusTabs = tabList<LedgerStatus>({ keys: ['all', 'active', 'done', 'failed'], active: ledgerStatus, onSelect: setLedgerStatus, idPrefix: 'directory-ledger-status', label: '按状态筛选任务', panelId: 'directory-ledger-panel' });

  const supervisorId = activeSession?.supervisorAgentId;
  // Same members as the office view, so the state chip says exactly what the name tag says.
  const { members: officeMembers } = useOfficeData();
  const signals = useSignals();
  const nameOf = useMemberNames();
  const org = useOrgStore((s) => s.org);
  const orgOf = useMemberOrgs();
  const memberById = useMemo(() => new Map(officeMembers.map((m) => [m.id, m])), [officeMembers]);
  const runBatches = useMemo(() => groupThreadsIntoRuns(threads), [threads]);

  const threadRunLabelMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const batch of runBatches) {
      for (const thr of batch.threads) {
        map.set(thr.id, batch.index === null ? batch.label : `第 ${batch.index} 轮`);
      }
    }
    return map;
  }, [runBatches]);

  const enrichedAgents = useMemo(() => {
    const list = agents.map((agent) => {
      const agentThreads = threads
        .filter((t) => t.agentId === agent.id)
        .sort((a, b) => b.updatedAt - a.updatedAt);
      const activeThread = agentThreads.find(isLiveThread);
      const latestThread = agentThreads[0];
      // The answer that the chip of the card gives: only who is 在做 is counted and listed under 执行中.
      const isBusy = memberById.get(agent.id)?.now?.tone === 'working';
      const isSupervisor = agent.id === supervisorId || agent.isSupervisor;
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
        activeThread,
        latestThread,
        isBusy,
        isSupervisor,
        quota,
      };
    });

    return list.sort((a, b) => {
      if (a.isSupervisor !== b.isSupervisor) return a.isSupervisor ? -1 : 1;
      if (a.isBusy !== b.isBusy) return a.isBusy ? -1 : 1;
      if (a.agent.installed !== b.agent.installed) return a.agent.installed ? -1 : 1;
      return a.agent.displayName.localeCompare(b.agent.displayName);
    });
  }, [agents, customAgents, memberById, providers, ptyBuffers, supervisorId, threads]);

  const rosterCounts = useMemo(() => {
    return {
      all: enrichedAgents.length,
      ready: enrichedAgents.filter((i) => i.agent.installed).length,
      busy: enrichedAgents.filter((i) => i.isBusy).length,
      offline: enrichedAgents.filter((i) => !i.agent.installed).length,
    };
  }, [enrichedAgents]);

  const filteredAgents = useMemo(() => {
    switch (rosterFilter) {
      case 'ready':
        return enrichedAgents.filter((i) => i.agent.installed);
      case 'busy':
        return enrichedAgents.filter((i) => i.isBusy);
      case 'offline':
        return enrichedAgents.filter((i) => !i.agent.installed);
      default:
        return enrichedAgents;
    }
  }, [enrichedAgents, rosterFilter]);

  const scopedThreads = useMemo<ThreadNode[]>(() => {
    const base =
      ledgerScope === 'latest'
        ? newestRun(threads)
        : [...threads].sort((a, b) => b.createdAt - a.createdAt);

    if (ledgerStatus === 'active') {
      return base.filter(isLiveThread);
    }
    if (ledgerStatus === 'done') {
      return base.filter((t) => shownStatus(t) === 'DONE');
    }
    if (ledgerStatus === 'failed') {
      return base.filter((t) => shownStatus(t) === 'FAILED');
    }
    return base;
  }, [ledgerScope, ledgerStatus, threads]);

  const handleSetSupervisor = async (agent: AgentInfo) => {
    if (!agent.installed) return;
    await updateActiveSession({ supervisorAgentId: agent.id });
  };

  const handleMentionAndReturn = (agentName: string) => {
    requestInsertMention(agentName);
    closeStageFloat();
  };

  return (
    <div
      data-testid="office-directory-view"
      className="w-full h-full overflow-y-auto bg-ao-canvas p-4 sm:p-4 space-y-5"
    >
      {/* 1. 完整智能体花名册 */}
      <section className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Users className="w-3.5 h-3.5 text-ao-accent" />
            <h3 className="text-ao-body font-semibold text-ao-primary">
              团队成员花名册
            </h3>
            <span className="text-ao-caption text-ao-muted">
              {UI_TERMS.memberReady} {rosterCounts.ready} / 共 {rosterCounts.all}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-1">
            <div {...rosterTabs.list} className="flex flex-wrap items-center gap-1">
            {(
              [
                { id: 'all', label: `全部 (${rosterCounts.all})` },
                { id: 'ready', label: `${UI_TERMS.memberReady} (${rosterCounts.ready})` },
                { id: 'busy', label: `执行中 (${rosterCounts.busy})` },
                { id: 'offline', label: `未安装 (${rosterCounts.offline})` },
              ] as const
            ).map((tab) => {
              const selected = rosterFilter === tab.id;
              return (
                <button
                  key={tab.id}
                  {...rosterTabs.tab(tab.id)}
                  type="button"
                  data-testid={`directory-roster-filter-${tab.id}`}
                  onClick={() => rosterTabs.select(tab.id)}
                  className={`relative h-6 px-2 rounded-md text-ao-caption border transition-colors cursor-pointer ${
                    selected
                      ? 'bg-ao-active border-ao-strong text-ao-primary font-medium'
                      : 'bg-ao-surface border-ao-hairline text-ao-secondary hover:text-ao-primary'
                  }`}
                >
                  <span>{tab.label}</span>
                  {selected && (
                    <span
                      aria-hidden="true"
                      data-testid="directory-roster-filter-indicator"
                      className="absolute left-1 right-1 bottom-0 h-[2px] rounded-full bg-ao-primary"
                    />
                  )}
                </button>
              );
            })}
            </div>

            <button
              type="button"
              onClick={() => void scanAgents()}
              disabled={scanningAgents}
              className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer disabled:opacity-50 ao-btn"
            >
              <RefreshCw className={`w-2.5 h-2.5 ${scanningAgents ? 'animate-spin' : ''}`} />
              <span>扫描</span>
            </button>

            <button
              type="button"
              onClick={() => void refreshAgentQuotas()}
              disabled={refreshingQuotas}
              className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer disabled:opacity-50 ao-btn"
            >
              <Cpu className={`w-2.5 h-2.5 ${refreshingQuotas ? 'animate-spin text-ao-accent' : ''}`} />
              <span>刷新用量</span>
            </button>
          </div>
        </div>

        <div {...rosterTabs.panel()} className="space-y-3">
        <span id={ROSTER_UNINSTALLED_MENTION_HINT_ID} className="sr-only">
          {ROSTER_UNINSTALLED_MENTION_HINT}
        </span>
        {!connected && (
          <p role="status" data-testid="directory-roster-offline" className="rounded-md border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-ao-caption text-amber-700 dark:text-amber-300 [text-wrap:balance]">
            {ROSTER_OFFLINE_NOTE}
          </p>
        )}
        {org && (
          <p data-testid="directory-org-note" className="flex flex-wrap items-center gap-x-2 text-ao-caption text-ao-muted">
            <span>{orgText(org.enforced).roster}</span>
            <button type="button" data-testid="directory-open-org" onClick={() => openSettings('org')} className="h-6 px-1.5 -ml-1 rounded-md text-ao-secondary hover:text-ao-primary underline underline-offset-2 cursor-pointer">安排职位</button>
          </p>
        )}
        {filteredAgents.length === 0 && (
          <div
            role="status"
            data-testid="directory-roster-empty"
            className="rounded-lg border border-dashed border-ao-hairline px-4 py-6 flex flex-col items-center gap-2 text-center text-ao-body text-ao-muted"
          >
            <Users className="w-4 h-4" aria-hidden="true" />
            <p>{ROSTER_EMPTY_TEXT[rosterFilter]}</p>
            {rosterFilter === 'all' ? (
              <button
                type="button"
                onClick={() => void scanAgents()}
                disabled={scanningAgents}
                className="h-7 px-2.5 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer disabled:opacity-50 ao-btn"
              >
                扫描本地工具
              </button>
            ) : (
              <button
                type="button"
                onClick={() => setRosterFilter('all')}
                className="h-7 px-2.5 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer ao-btn"
              >
                看全部成员
              </button>
            )}
          </div>
        )}

        <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-3">
          {filteredAgents.map(({ agent, activeThread, latestThread, isBusy, isSupervisor, quota }) => {
            const theme = getCliTheme(agent.id || agent.name, agent.kind);
            const officeMember = agent.installed ? memberById.get(agent.id) : undefined;
            const status = officeMember ? memberStatus(officeMember) : null;
            const tone = getUsageVisualTone(quota.usedTokens, isBusy);
            const usedLabel = formatUsedTokensLabel(quota.usedTokens);
            const name = nameOf(agent.id);
            const place = orgOf(agent.id);
            const refusal = supervisorRefusal(org, agent.id);
            // The thread the state chip is about (the office view's pick), so the line and the chip agree.
            const chipThread = officeMember?.threadId ? threads.find((t) => t.id === officeMember.threadId) : undefined;
            const taskLine = rosterTaskLine(chipThread && isLiveThread(chipThread) ? chipThread : undefined, connected);
            const mention = rosterMentionProps(agent.installed);

            return (
              <div
                key={agent.id}
                data-testid={`directory-agent-card-${agent.id}`}
                className="rounded-lg bg-ao-surface border border-ao-hairline hover:border-ao-strong transition-colors overflow-hidden flex flex-col justify-between"
              >
                <div>
                  <div className="p-3 space-y-2">
                    {/* 头部：品牌图标 + 名称 + 主控角标 + 状态 */}
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex items-center gap-2 min-w-0">
                        <span
                          className="w-6 h-6 rounded-md flex items-center justify-center shrink-0"
                          style={getCliTileStyle(theme)}
                        >
                          <CliBrandIcon
                            agentIdOrName={agent.id || agent.name}
                            kind={agent.kind}
                            size={16}
                            onTile
                          />
                        </span>
                        <div className="min-w-0">
                          <div className="flex items-center gap-1">
                            <span className="text-ao-body font-semibold text-ao-primary truncate" data-testid={`directory-agent-name-${agent.id}`}>
                              <MemberNameLabel name={name} />
                            </span>
                            {isSupervisor && (
                              <span className="inline-flex items-center gap-0.5 px-1  rounded bg-ao-hover text-ao-caption text-ao-secondary font-medium shrink-0">
                                <Crown className="w-2 h-2" />
                                主控
                              </span>
                            )}
                          </div>
                          <div className="text-ao-caption text-ao-muted truncate">
                            {agent.roleTag || (agent.kind === 'cli' ? '本地编程工具' : '在线模型')}
                            {agent.version ? ` · v${agent.version}` : ''}
                          </div>
                        </div>
                      </div>

                      <span
                        className="inline-flex items-center gap-1 px-1 py-0.5 rounded bg-ao-canvas border border-ao-hairline text-ao-caption font-medium shrink-0"
                        style={{ color: status ? STATUS_COLOR[status.key] : 'var(--ao-text-secondary)' }}
                        data-testid={`directory-agent-status-${agent.id}`}
                        data-status={status?.key ?? 'uninstalled'}
                      >
                        {status ? (
                          <StatusIcon icon={status.icon} size={10} />
                        ) : (
                          <span
                            className="w-1.5 h-1.5 rounded-full"
                            style={{ backgroundColor: 'var(--ao-text-secondary)' }}
                          />
                        )}
                        <span>{status ? status.label : '未安装'}</span>
                      </span>
                    </div>

                    {place?.position && (
                      <div data-testid={`directory-agent-position-${agent.id}`} className="min-w-0">
                        <MemberTitle agentId={agent.id} className="max-w-full text-ao-primary" />
                        {place.position.duties.summary && <p className="text-ao-caption text-ao-muted truncate" title={place.position.duties.summary}>{place.position.duties.summary}</p>}
                      </div>
                    )}

                    {/* 模型与实时已用 Token 面板（无限额模式） */}
                    <div className="px-2 py-2 rounded-md bg-ao-canvas border border-ao-hairline space-y-1 text-ao-caption">
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-ao-muted shrink-0">当前模型</span>
                        <span
                          className="font-mono-tabular text-ao-primary truncate"
                          title={quota.modelId}
                        >
                          {formatShortModelName(quota.modelId)}
                        </span>
                      </div>

                      <div className="flex items-center justify-between gap-2">
                        <span className="text-ao-muted shrink-0">
                          已用用量 · {getQuotaSourceLabel(quota.source)}
                        </span>
                        <span
                          className="font-semibold shrink-0"
                          style={{ color: tone.color }}
                        >
                          {usedLabel}
                          {(quota.promptTokens !== undefined || quota.completionTokens !== undefined)
                            ? ` (${formatTokenCount(quota.promptTokens ?? 0)}/${formatTokenCount(
                                quota.completionTokens ?? 0,
                              )})`
                            : ''}
                        </span>
                      </div>

                      <div className="flex items-center justify-between gap-2 text-ao-caption text-ao-muted">
                        <span>额度模式</span>
                        <span className="text-ao-secondary">无限额 · 实时累计</span>
                      </div>
                    </div>

                    {taskLine && (
                      <div data-testid={`directory-agent-task-${agent.id}`} title={taskLine} className="text-ao-caption text-ao-secondary bg-ao-elevated px-2 py-1 rounded truncate">
                        {taskLine}
                      </div>
                    )}
                  </div>
                </div>

                {/* 操作脚部 */}
                <div className={`px-3 py-2 bg-ao-rail border-t border-ao-hairline justify-between text-ao-caption ${ROSTER_ACTION_ROW}`}>
                  <div className={ROSTER_ACTION_ROW}>
                    <button
                      type="button"
                      aria-disabled={mention.ariaDisabled}
                      aria-describedby={mention.disabled ? ROSTER_UNINSTALLED_MENTION_HINT_ID : undefined}
                      data-disabled-tip={mention.hint}
                      onClick={() => { if (!mention.disabled) handleMentionAndReturn(agent.name); }}
                      className={`${ROSTER_ACTION_BUTTON} ${mention.disabled ? 'ao-btn-disabled-muted ao-disabled-tip' : 'text-ao-primary'}`}
                    >
                      <AtSign className={`w-2.5 h-2.5 ${mention.disabled ? '' : 'text-ao-accent'}`} />
                      <span>点名调用</span>
                    </button>

                    {!isSupervisor && agent.installed && (
                      <button
                        type="button"
                        aria-disabled={refusal ? true : undefined}
                        title={refusal ?? undefined}
                        onClick={() => { if (!refusal) void handleSetSupervisor(agent); }}
                        className={`${ROSTER_ACTION_BUTTON} ${refusal ? 'ao-btn-disabled-muted' : 'text-ao-secondary hover:text-ao-primary'}`}
                      >
                        <Crown className="w-2.5 h-2.5 text-ao-muted" />
                        <span>设为主控</span>
                      </button>
                    )}

                    <EditProfileButton
                      agentId={agent.id}
                      name={name.name}
                      className={`${ROSTER_ACTION_BUTTON} text-ao-secondary hover:text-ao-primary`}
                    />

                    {!agent.installed && agent.kind === 'cli' && (
                      <button
                        type="button"
                        onClick={() => openSettings('cli')}
                        className={`${ROSTER_ACTION_BUTTON} text-ao-primary`}
                      >
                        去安装
                      </button>
                    )}
                  </div>

                  {(activeThread || latestThread) && (
                    <button
                      type="button"
                      onClick={() =>
                        selectThread((activeThread ?? latestThread)!.id, true, true, 'terminal')
                      }
                      className={`${ROSTER_ACTION_BUTTON} text-ao-secondary hover:text-ao-primary`}
                    >
                      <Terminal className="w-2.5 h-2.5 text-ao-accent" />
                      <span>终端</span>
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
        </div>
      </section>

      {/* 2. 完整工作流任务执行台账 */}
      <section className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <ListChecks className="w-3.5 h-3.5 text-ao-accent" />
            <h3 className="text-ao-body font-semibold text-ao-primary">
              工作任务路由与执行明细列表
            </h3>
            <span className="text-ao-caption text-ao-muted">
              {scopedThreads.length} 条记录
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-1">
            <div {...scopeTabs.list} className="flex items-center rounded border border-ao-hairline bg-ao-surface p-0.5 text-ao-caption">
              <button
                {...scopeTabs.tab('latest')}
                type="button"
                data-testid="directory-ledger-scope-latest"
                onClick={() => scopeTabs.select('latest')}
                className={`relative px-2 py-0.5 rounded-md cursor-pointer ${
                  ledgerScope === 'latest'
                    ? 'bg-ao-active text-ao-primary font-medium'
                    : 'text-ao-muted hover:text-ao-primary'
                }`}
              >
                <span>{unplacedAmong(threads) ? '眼下' : '当前轮次'} ({newestRun(threads).length})</span>
                {ledgerScope === 'latest' && (
                  <span
                    aria-hidden="true"
                    data-testid="directory-ledger-scope-indicator"
                    className="absolute left-1 right-1 bottom-0 h-[2px] rounded-full bg-ao-primary"
                  />
                )}
              </button>
              <button
                {...scopeTabs.tab('all')}
                type="button"
                data-testid="directory-ledger-scope-all"
                onClick={() => scopeTabs.select('all')}
                className={`relative px-2 py-0.5 rounded-md cursor-pointer ${
                  ledgerScope === 'all'
                    ? 'bg-ao-active text-ao-primary font-medium'
                    : 'text-ao-muted hover:text-ao-primary'
                }`}
              >
                <span>全部历史 ({threads.length})</span>
                {ledgerScope === 'all' && (
                  <span
                    aria-hidden="true"
                    data-testid="directory-ledger-scope-indicator"
                    className="absolute left-1 right-1 bottom-0 h-[2px] rounded-full bg-ao-primary"
                  />
                )}
              </button>
            </div>

            <div {...statusTabs.list} className="flex flex-wrap items-center gap-1">
            {(
              [
                { id: 'all', label: '全部状态' },
                { id: 'active', label: '没结束' },
                { id: 'done', label: '已落地' },
                { id: 'failed', label: '失败' },
              ] as const
            ).map((sTab) => {
              const selected = ledgerStatus === sTab.id;
              return (
                <button
                  key={sTab.id}
                  {...statusTabs.tab(sTab.id)}
                  type="button"
                  data-testid={`directory-ledger-status-${sTab.id}`}
                  onClick={() => statusTabs.select(sTab.id)}
                  className={`relative h-6 px-2 rounded-md text-ao-caption border cursor-pointer ${
                    selected
                      ? 'bg-ao-active border-ao-strong text-ao-primary font-medium'
                      : 'bg-ao-surface border-ao-hairline text-ao-secondary hover:text-ao-primary'
                  }`}
                >
                  <span>{sTab.label}</span>
                  {selected && (
                    <span
                      aria-hidden="true"
                      data-testid="directory-ledger-status-indicator"
                      className="absolute left-1 right-1 bottom-0 h-[2px] rounded-full bg-ao-primary"
                    />
                  )}
                </button>
              );
            })}
            </div>
          </div>
        </div>

        <div {...scopeTabs.panel(statusTabs.tabId(ledgerStatus))}>
        {scopedThreads.length === 0 ? (
          <div className="rounded-lg border border-ao-hairline bg-ao-surface py-9 text-center text-ao-body text-ao-muted">
            当前筛选范围内暂无任务线程记录，可在主聊天框下达指令或使用 `@点名` 直接调度成员。
          </div>
        ) : (
          <div className="rounded-lg border border-ao-hairline bg-ao-surface divide-y divide-ao-hairline overflow-hidden">
            {scopedThreads.map((thr) => {
              const meta = getThreadStatusMeta(shownStatus(thr));
              const agentObj = agents.find((a) => a.id === thr.agentId);
              const theme = getCliTheme(thr.agentId || thr.agentName, agentObj?.kind);
              const dur =
                thr.receipt?.durationMs ??
                (thr.updatedAt > thr.createdAt ? thr.updatedAt - thr.createdAt : undefined);
              const runLabel = threadRunLabelMap.get(thr.id) ?? '历史';

              return (
                <div
                  key={thr.id}
                  data-testid={`directory-thread-row-${thr.id}`}
                  className="px-3 py-2 flex flex-wrap items-center justify-between gap-3 hover:bg-ao-hover transition-colors"
                >
                  <div className="flex items-start gap-2 min-w-0 flex-1">
                    <span
                      className="w-5 h-5 mt-0.5 rounded-md flex items-center justify-center shrink-0"
                      style={getCliTileStyle(theme)}
                    >
                      <CliBrandIcon
                        agentIdOrName={thr.agentId || thr.agentName}
                        kind={agentObj?.kind}
                        size={14}
                        onTile
                      />
                    </span>

                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1 text-ao-body">
                        <span className="px-1  rounded bg-ao-canvas border border-ao-hairline text-ao-caption text-ao-muted">
                          {runLabel}
                        </span>
                        <span className="font-medium text-ao-secondary">{thr.agentName}</span>
                        <span className="text-ao-muted">·</span>
                        <span className="font-semibold text-ao-primary truncate max-w-[360px]">
                          {thr.title}
                        </span>
                      </div>
                      <div className="mt-1 flex flex-wrap items-center gap-2 text-ao-caption text-ao-muted">
                        <span style={{ color: meta.color }} className="inline-flex items-center gap-1 font-medium">
                          <ToneSign tone={threadNow(thr, signals).tone} color={meta.color} />
                          <span>{meta.label}</span>
                        </span>
                        <span>·</span>
                        <span>{formatTimeHms(thr.createdAt)}</span>
                        <span>·</span>
                        <span>耗时 {formatDuration(dur)}</span>
                        {thr.receipt && thr.receipt.filesChanged > 0 && (
                          <>
                            <span>·</span>
                            <span className="text-emerald-600 dark:text-emerald-400">
                              {thr.receipt.filesChanged} 文件 (+{thr.receipt.additions}/-
                              {thr.receipt.deletions})
                            </span>
                          </>
                        )}
                        {thr.latestLine && (
                          <>
                            <span>·</span>
                            <span className="truncate max-w-[320px]" title={plainGitStart(thr.latestLine)}>{plainGitStart(thr.latestLine)}</span>
                          </>
                        )}
                      </div>
                    </div>
                  </div>

                  <div className="flex items-center gap-1 shrink-0">
                    <button
                      type="button"
                      onClick={() => selectThread(thr.id, true, true, 'terminal')}
                      className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
                    >
                      <Terminal className="w-2.5 h-2.5 text-ao-accent" />
                      <span>终端</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => selectThread(thr.id, true, true, 'receipt')}
                      className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
                    >
                      <FileDiff className="w-2.5 h-2.5 text-ao-muted" />
                      <span>改动</span>
                    </button>
                    <button
                      type="button"
                      aria-label="重试该线程"
                      onClick={() => void interveneThread(thr.id, { action: 'retry' })}
                      className="h-6 px-2 rounded-md text-ao-caption text-ao-secondary hover:text-ao-primary flex items-center gap-1 cursor-pointer ao-btn"
                    >
                      <RotateCcw className="w-2.5 h-2.5" />
                      <span>重试</span>
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
        </div>
      </section>
    </div>
  );
};
