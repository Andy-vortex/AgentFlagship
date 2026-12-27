import { replanFromRun } from './DeliveryBoard';
import { tokenSourceLabel } from '../utils/flowEvents';
import React from 'react';
import { Handle, Position, type Node, type NodeProps } from '@xyflow/react';
import { AlertTriangle, FileDiff, Loader2, RotateCcw, ShieldAlert, Terminal } from 'lucide-react';
import type { ThreadNode } from '@agent-office/shared';
import { useOfficeStore } from '../store/useOfficeStore';
import { CliBrandIcon, getCliTheme, getCliTileStyle } from '../utils/cliTheme';
import { describeExitConfirmation } from '../utils/exitConfirmation';
import {
  EXIT_CONFIRM_STRIP_HEIGHT,
  TASK_NODE_WIDTH,
  getTaskNodeHeight,
} from '../utils/flowLayout';
import { useSharedSecondClock } from '../utils/useSharedClock';
import {
  formatShortModelName,
  formatTokenCount,
  formatUsedTokensLabel,
  getUsageVisualTone,
  resolveAgentQuota,
} from '../utils/modelQuota';
import { useMemberDisplayName } from '../world/hooks';
import { flowThreadStatusLabel } from './uiNames';
import { shownStatus, stateNamed } from '../utils/shownStatus';
import { threadNow } from '../utils/memberState';
import { HaltMark } from './HaltMark';
import { TONE_MARKS } from './MemberToneMark';

export interface AgentTaskNodeData {
  thread: ThreadNode;
  agentKind?: 'cli' | 'api';
  displayName?: string;
  selected: boolean;
  [key: string]: unknown;
}

export type AgentTaskFlowNode = Node<AgentTaskNodeData, 'threadNode'>;

/**
 * 极简 2D 多 Agent 协同节点（206×96px）：
 * - 仅保留 4 项核心真实状态：官方 Logo 瓷砖、消费模型名、Token 用量、完成度进度
 * - 悬停右上角提供 [终端][Diff][重新规划] 快捷操作，点击节点查看右侧详情
 */
export const AgentTaskNode: React.FC<NodeProps<AgentTaskFlowNode>> = ({ data }) => {
  const { thread, agentKind, selected } = data;
  const worldDisplayName = useMemberDisplayName(thread.agentId);
  const memberDisplayName = data.displayName || worldDisplayName || thread.agentName;
  const isExitUnconfirmed = thread.exitConfirmation?.state === 'unconfirmed';
  const nowMs = useSharedSecondClock(isExitUnconfirmed);
  const exitView = describeExitConfirmation(thread.exitConfirmation, nowMs);
  const nodeHeight = getTaskNodeHeight(thread);
  const statusShortLabel = flowThreadStatusLabel(shownStatus(thread));
  const shown = shownStatus(thread);
  const { atWork: isRunningActive, shape, remedy } = stateNamed(shown);
  const impacted = useOfficeStore(s=>s.impactFocus?.threads.includes(thread.id));
  const selectThread = useOfficeStore((s) => s.selectThread);
  const interveneThread = useOfficeStore((s) => s.interveneThread);
  const agents = useOfficeStore((s) => s.agents);
  const providers = useOfficeStore((s) => s.providers);
  const customAgents = useOfficeStore((s) => s.customAgents);
  const threads = useOfficeStore((s) => s.threads);
  const ptyBuffers = useOfficeStore((s) => s.ptyBuffers);

  const cliTheme = getCliTheme(thread.agentId || thread.agentName, agentKind);
  const agentObj = agents.find((a) => a.id === thread.agentId);
  const quota = resolveAgentQuota({
    agent: agentObj,
    thread,
    providers,
    customAgents,
    threads,
    ptyBuffers,
  });

  const threadUsedTokens = thread.usedTokens;
  const usageTone = getUsageVisualTone(threadUsedTokens, isRunningActive);
  const usedTokensText = threadUsedTokens === undefined ? '暂无用量' : `${tokenSourceLabel(thread.tokenSource)} ${formatUsedTokensLabel(threadUsedTokens)}`;
  const { why, tone } = threadNow(thread);
  const waitingForMember = why === 'ask';
  // The sign of the left rail and of the office, beside the word; at work the ring at the picture turns.
  const sign = exitView || tone === 'working' ? null : TONE_MARKS[tone];
  const progress =
    thread.status === 'DONE' ? 100 : Math.min(100, Math.max(0, Math.round(thread.progress)));

  const ownColor =
    shown === 'FAILED'
      ? '#EF4444'
      : shown === 'ENDED'
        ? 'var(--ao-text-secondary)'
        : thread.status === 'REWORKING'
          ? '#F97316'
          : thread.status === 'DONE'
            ? '#10B981'
            : cliTheme.brandColor;
  const progressBarColor = exitView
    ? exitView.color
    : ownColor;
  const statusDotColor = exitView
    ? exitView.color
    : ownColor;

  const statusSign = shape ? (
    <HaltMark shape={shape} className="w-2.5 h-2.5 shrink-0 text-ao-primary" />
  ) : sign ? (
    <span aria-hidden="true" data-node-mark={tone} className={`shrink-0 ${sign.color}`}>{sign.shape}</span>
  ) : (
    <span className="w-2 h-2 rounded-full shrink-0" style={{ backgroundColor: statusDotColor }} aria-hidden="true" />
  );

  const exitTitleLines = exitView
    ? exitView.countdownText
      ? `${exitView.announcement}（${exitView.countdownText}）`
      : exitView.announcement
    : '';

  const hoverTitle = `${memberDisplayName} · ${statusShortLabel}${remedy ? `，${remedy}` : ''} · ${thread.title}\n模型：${formatShortModelName(thread.modelId ?? quota.modelId)} · ${usedTokensText}${
    thread.promptTokens !== undefined
      ? ` (输入 ${formatTokenCount(thread.promptTokens)} / 输出 ${formatTokenCount(
          thread.completionTokens,
        )})`
      : ''
  }${exitTitleLines ? `\n${exitTitleLines}` : ''}`;

  return (
    <div
      data-testid={`agent-task-node-${thread.id}`}
      data-impacted={impacted || undefined}
      title={impacted ? '受影响 · '+hoverTitle : hoverTitle}
      className="group relative rounded-xl bg-ao-surface border transition-all duration-ao-fast hover:-translate-y-[2px] cursor-pointer select-none px-3 py-2 flex flex-col justify-between gap-2"
      style={{
        width: TASK_NODE_WIDTH,
        minHeight: nodeHeight,
        ...(impacted
          ? { borderColor: '#f59e0b', boxShadow: 'var(--ao-card-shadow)' }
          : exitView
            ? {
                borderColor:
                  exitView.tone === 'warning'
                    ? 'rgba(245, 158, 11, 0.65)'
                    : 'rgba(239, 68, 68, 0.65)',
                boxShadow: 'var(--ao-card-shadow)',
              }
            : selected
              ? { borderColor: cliTheme.brandColor, boxShadow: 'var(--ao-card-shadow)' }
              : isRunningActive
                ? {
                    borderColor:
                      thread.status === 'REWORKING'
                        ? 'rgba(249, 115, 22, 0.55)'
                        : `${cliTheme.brandColor}66`,
                    boxShadow: 'var(--ao-card-shadow)',
                  }
                : {
                    borderColor:
                      shown === 'FAILED'
                        ? 'rgba(239, 68, 68, 0.45)'
                        : 'var(--ao-border-hairline)',
                    boxShadow: 'var(--ao-card-shadow)',
                  }),
      }}
    >
      {impacted && <span className="absolute -top-3 left-2 bg-amber-300 text-black rounded-md px-1 text-ao-caption">受影响 · {thread.title.slice(0,10)}</span>}
      <Handle type="target" position={Position.Top} />

      {/* 悬停右上角快捷操作坞 */}
      <div
        data-testid={`node-quick-actions-${thread.id}`}
        className="nodrag nopan absolute -top-7 right-1 z-20 opacity-0 translate-y-1 group-hover:opacity-100 group-hover:translate-y-0 focus-within:opacity-100 focus-within:translate-y-0 transition-all duration-ao-fast flex items-center gap-0.5 p-0.5 rounded-md bg-ao-surface border border-ao-hairline shadow-ao-card"
      >
        <button
          type="button"
          data-testid={`node-action-terminal-${thread.id}`}
          aria-label="查看终端"
          title="查看终端"
          onClick={(e) => {
            e.stopPropagation();
            selectThread(thread.id, true, true, 'terminal');
          }}
          className="h-6 px-1 rounded-md hover:bg-ao-active text-ao-secondary hover:text-ao-primary flex items-center gap-1 text-ao-caption transition-colors cursor-pointer"
        >
          <Terminal className="w-2.5 h-2.5 text-ao-accent" />
          <span>终端</span>
        </button>

        <button
          type="button"
          data-testid={`node-action-diff-${thread.id}`}
          aria-label="查看 Diff"
          title="查看 Diff"
          onClick={(e) => {
            e.stopPropagation();
            selectThread(thread.id, true, true, 'receipt');
          }}
          className="h-6 px-1 rounded-md hover:bg-ao-active text-ao-secondary hover:text-ao-primary flex items-center gap-1 text-ao-caption transition-colors cursor-pointer"
        >
          <FileDiff className="w-2.5 h-2.5 text-ao-muted" />
          <span>Diff</span>
        </button>

        <button
          type="button"
          data-testid={`node-action-replan-${thread.id}`}
          aria-label="重新规划"
          title="带回原指令，不自动发送"
          onClick={(e) => {
            e.stopPropagation();
            void replanFromRun(thread.runId, thread.title);
          }}
          className="h-6 w-6 rounded-md hover:bg-ao-active text-ao-secondary hover:text-ao-primary flex items-center justify-center transition-colors cursor-pointer"
        >
          <RotateCcw className="w-2.5 h-2.5" />
        </button>
      </div>

      {/* 顶部主体：官方 Logo 瓷砖 + 消费模型 + Token 用量 */}
      <div className="flex items-center gap-2 min-w-0">
        <div
          className="relative w-9 h-9 rounded-xl flex items-center justify-center shrink-0"
          style={{
            ...getCliTileStyle(cliTheme),
            ...(isRunningActive
              ? { boxShadow: `0 0 0 2px ${cliTheme.brandColor}44, 0 4px 12px ${cliTheme.brandColor}40` }
              : {}),
          }}
        >
          <CliBrandIcon
            agentIdOrName={thread.agentId || thread.agentName}
            kind={agentKind}
            size={22}
            onTile
          />
          <span
            className="absolute -bottom-0.5 -right-0.5 w-3 h-3 rounded-full bg-ao-surface flex items-center justify-center border border-ao-hairline"
            aria-hidden="true"
          >
            {shape ? (
              <HaltMark shape={shape} className="w-2 h-2 text-ao-primary" />
            ) : isRunningActive ? (
              <Loader2
                className="w-2 h-2 animate-spin"
                style={{ color: statusDotColor }}
              />
            ) : (
              <span
                className="w-2 h-2 rounded-full"
                style={{ backgroundColor: statusDotColor }}
              />
            )}
          </span>
        </div>

        <div className="min-w-0 flex-1 space-y-0.5">
          <div className="flex items-center justify-between gap-1.5">
            <span
              data-testid={`node-member-name-${thread.id}`}
              className="text-ao-body font-semibold text-ao-primary truncate leading-snug"
            >
              {memberDisplayName}
            </span>
            <span
              data-testid={`node-status-${thread.id}`}
              className="inline-flex items-center gap-1 shrink-0 text-ao-caption text-ao-secondary"
            >
              {statusSign}
              <span>{statusShortLabel}</span>
            </span>
          </div>
          <div
            data-testid={`node-model-quota-${thread.id}`}
            className="text-ao-body font-medium truncate"
            style={{ color: usageTone.color }}
          >
            {waitingForMember ? (
              <span className="nodrag flex gap-3">
                {(['resume', 'abort'] as const).map(action => (
                  <button key={action} type="button" className="hover:underline" onClick={e => {
                    e.stopPropagation();
                    void interveneThread(thread.id, { action });
                  }}>{action === 'resume' ? '恢复' : '取消任务'}</button>
                ))}
              </span>
            ) : usedTokensText}
          </div>
        </div>
      </div>

      {/* 底部：完成度平滑进度条 + 百分比 */}
      <div className="flex items-center gap-2">
        <div className="flex-1 h-[4px] rounded-full bg-ao-elevated overflow-hidden">
          <div
            className="h-full rounded-full transition-[width] duration-ao-slow ease-ao"
            style={{
              width: `${progress}%`,
              backgroundColor: progressBarColor,
            }}
          />
        </div>
        <span className="text-ao-body font-medium text-ao-secondary shrink-0">
          {progress}%
        </span>
      </div>

      {/* 退出确认 / 工作区已隔离紧凑条（固定高度，点击打开监视栏详情） */}
      {exitView && (
        <>
          <button
            type="button"
            data-testid={`node-exit-confirmation-${thread.id}`}
            data-exit-state={exitView.state}
            aria-label={`${exitView.shortLabel}，查看监视栏详情`}
            onClick={(e) => {
              e.stopPropagation();
              selectThread(thread.id, true, true);
            }}
            style={{ height: EXIT_CONFIRM_STRIP_HEIGHT }}
            className={`nodrag nopan w-full rounded-lg border px-2 text-ao-caption leading-tight flex items-center justify-between gap-1.5 overflow-hidden cursor-pointer transition-colors ${
              exitView.tone === 'warning'
                ? 'bg-amber-500/10 hover:bg-amber-500/15 border-amber-500/35 text-amber-800 dark:text-amber-200'
                : 'bg-red-500/10 hover:bg-red-500/15 border-red-500/35 text-red-800 dark:text-red-200'
            }`}
          >
            <span className="inline-flex items-center gap-1 min-w-0">
              {exitView.tone === 'warning' ? (
                <AlertTriangle className="w-3 h-3 shrink-0" aria-hidden="true" />
              ) : (
                <ShieldAlert className="w-3 h-3 shrink-0" aria-hidden="true" />
              )}
              <span className="font-medium truncate">{exitView.shortLabel}</span>
            </span>
            {exitView.countdownText && (
              <span
                aria-hidden="true"
                className="shrink-0 font-mono-tabular whitespace-nowrap opacity-90"
              >
                {exitView.countdownText}
              </span>
            )}
          </button>
          <span
            className="sr-only"
            role={exitView.liveRole}
            aria-live={exitView.ariaLive}
          >
            {exitView.announcement}
          </span>
        </>
      )}

      <Handle type="source" position={Position.Bottom} />
    </div>
  );
};
