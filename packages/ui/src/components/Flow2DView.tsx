import React, { useEffect, useMemo, useRef } from 'react';
import dagre from '@dagrejs/dagre';
import {
  Background,
  BackgroundVariant,
  BaseEdge,
  Controls,
  EdgeLabelRenderer,
  Handle,
  Position,
  ReactFlow,
  ReactFlowProvider,
  getBezierPath,
  useReactFlow,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeProps,
} from '@xyflow/react';
import { Crown, Maximize2, RotateCcw } from 'lucide-react';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { type ResolvedTheme, useOfficeStore } from '../store/useOfficeStore';
import { getPlanStatusMeta } from '../utils/format';
import { CliBrandIcon, getCliTheme, getCliTileStyle } from '../utils/cliTheme';
import {
  formatShortModelName,
  formatUsedTokensLabel,
  getUsageVisualTone,
  resolveAgentQuota,
} from '../utils/modelQuota';
import { flowSummary } from '../utils/flowEvents';
import { groupThreadsIntoRuns } from '../utils/threadBatches';
import { AgentTaskNode, type AgentTaskFlowNode } from './AgentTaskNode';
import { RecoveryPanel } from './RecoveryPanel';
import { flowPlanStatusLabel, UI_TERMS } from './uiNames';
import { useMemberNames } from '../world/hooks';

const SUPERVISOR_NODE_WIDTH = 196;
const SUPERVISOR_NODE_HEIGHT = 76;
const TASK_NODE_WIDTH = 206;
const TASK_NODE_HEIGHT = 96;

interface SupervisorNodeData {
  agentId: string;
  agentKind?: 'cli' | 'api';
  displayName: string;
  modelName: string;
  usedTokensText: string;
  usageColor: string;
  planStatusLabel: string;
  planStatusShort: string;
  planStatusColor: string;
  [key: string]: unknown;
}

type SupervisorFlowNode = Node<SupervisorNodeData, 'supervisorNode'>;

/** 极简主控枢纽节点（显示官方 Logo + 皇冠角标 + 成员显示名 + 两字中文状态 + Token 用量；模型名放进提示） */
const SupervisorNodeComponent: React.FC<NodeProps<SupervisorFlowNode>> = ({ data }) => {
  const cliTheme = getCliTheme(data.agentId || data.displayName, data.agentKind);

  return (
    <div
      title={`${data.displayName} · ${data.planStatusLabel}\n模型：${data.modelName} · ${data.usedTokensText}`}
      className="w-[196px] min-h-[76px] bg-ao-surface border border-ao-hairline rounded-xl px-3 py-2 flex items-center gap-2 select-none shadow-ao-card"
    >
      <div
        className="relative w-9 h-9 rounded-xl flex items-center justify-center shrink-0"
        style={getCliTileStyle(cliTheme, {
          isSupervisor: true,
          supervisorGapBg: 'var(--ao-bg-surface)',
        })}
      >
        <CliBrandIcon
          agentIdOrName={data.agentId || data.displayName}
          kind={data.agentKind}
          size={22}
          onTile
        />
        <span
          className="absolute -top-1 -right-1 w-3.5 h-3.5 rounded-full bg-ao-surface border border-ao-hairline flex items-center justify-center"
          aria-hidden="true"
        >
          <Crown className="w-2 h-2 text-ao-muted" />
        </span>
      </div>

      <div className="min-w-0 flex-1 space-y-0.5">
        <div className="flex items-center justify-between gap-1.5">
          <span
            data-testid="supervisor-node-title"
            className="text-ao-body font-semibold text-ao-primary truncate"
          >
            {data.displayName}
          </span>
          <span
            data-testid="supervisor-node-status"
            className="inline-flex items-center gap-1 shrink-0 text-ao-caption text-ao-secondary"
            title={data.planStatusLabel}
          >
            <span
              className="w-2 h-2 rounded-full shrink-0"
              style={{ backgroundColor: data.planStatusColor }}
              aria-hidden="true"
            />
            <span>{data.planStatusShort}</span>
          </span>
        </div>
        <div
          className="text-ao-body font-medium truncate"
          style={{ color: data.usageColor }}
        >
          {data.usedTokensText}
        </div>
      </div>

      <Handle type="source" position={Position.Bottom} />
    </div>
  );
};

interface DispatchEdgeData {
  handoff?: boolean;
  waitingReason?: string;
  threadId: string;
  status?: ThreadNode['status'];
  attempt?: number;
  reworkReason?: string;
  brandColor: string;
  theme: ResolvedTheme;
  [key: string]: unknown;
}

type DispatchFlowEdge = Edge<DispatchEdgeData, 'dispatchEdge'>;

/** 极简平滑贝塞尔交互链路：正向派发流光、反向回传验收/返工流光 + 中心微标签 */
const DispatchEdgeComponent: React.FC<EdgeProps<DispatchFlowEdge>> = ({
  id,
  sourceX,
  sourceY,
  targetX,
  targetY,
  sourcePosition,
  targetPosition,
  data,
}) => {
  const selectThread = useOfficeStore((s) => s.selectThread);

  const [edgePath, labelX, labelY] = getBezierPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
    curvature: 0.32,
  });

  const threadId = data?.threadId ?? '';
  const status = data?.status ?? 'PENDING';
  const attempt = data?.attempt ?? 1;
  const reworkReason = data?.reworkReason;
  const brandColor = data?.brandColor ?? '#10B981';
  const isLight = data?.theme === 'light';

  const isForwardStreaming = !data?.handoff && (status === 'DISPATCHING' || status === 'RUNNING');
  const isReverseReturn = !data?.handoff && status === 'REVIEWING';
  const isReworking = !data?.handoff && status === 'REWORKING';
  const showReworkDetail =
    isReworking || (!data?.handoff && attempt > 1 && status === 'FAILED' && Boolean(reworkReason));
  const isDone = status === 'DONE';
  const isFailed = status === 'FAILED';

  const strokeColor = data?.handoff ? '#0D9488' : isReworking
    ? '#F97316'
    : isFailed
      ? '#EF4444'
      : isDone
        ? isLight
          ? 'rgba(5, 150, 105, 0.56)'
          : 'rgba(16, 185, 129, 0.48)'
        : isForwardStreaming
          ? `${brandColor}B3`
          : status === 'REVIEWING'
            ? '#38BDF8CC'
            : isLight
              ? 'rgba(15, 23, 42, 0.16)'
              : 'rgba(255, 255, 255, 0.14)';

  const flowLabel = data?.handoff ? '已交接 ↓' :
    status === 'DISPATCHING'
      ? '派发中'
      : status === 'RUNNING'
        ? '执行中'
        : status === 'REVIEWING'
          ? '任务核验中'
          : status === 'PENDING'
            ? data?.waitingReason || '等待派发'
            : null;

  return (
    <>
      <BaseEdge
        id={id}
        path={edgePath}
        style={{
          stroke: strokeColor,
          strokeWidth: isForwardStreaming || isReverseReturn ? 2 : 1.3,
          strokeDasharray: isReworking ? '6 4' : undefined,
        }}
      />

      {/* 主控 -> 子 Agent 正向派发/执行流光粒子 */}
      {isForwardStreaming && (
        <>
          <circle r="4.5" fill={brandColor} opacity="0.28">
            <animateMotion dur="1.55s" repeatCount="indefinite" path={edgePath} />
          </circle>
          <circle r="2.4" fill={brandColor}>
            <animateMotion dur="1.55s" repeatCount="indefinite" path={edgePath} />
          </circle>
        </>
      )}

      {/* 子 Agent -> 主控 反向回传/返工流光粒子 */}
      {isReverseReturn && (
        <>
          <circle r="4.5" fill={isReworking ? '#F97316' : '#38BDF8'} opacity="0.28">
            <animateMotion
              dur="1.7s"
              repeatCount="indefinite"
              path={edgePath}
              keyPoints="1;0"
              keyTimes="0;1"
              calcMode="linear"
            />
          </circle>
          <circle r="2.4" fill={isReworking ? '#EF4444' : '#38BDF8'}>
            <animateMotion
              dur="1.7s"
              repeatCount="indefinite"
              path={edgePath}
              keyPoints="1;0"
              keyTimes="0;1"
              calcMode="linear"
            />
          </circle>
        </>
      )}

      {/* 运行态 / 回传态极简链路微标签 */}
      {flowLabel && !showReworkDetail && (
        <EdgeLabelRenderer>
          <div
            style={{
              position: 'absolute',
              transform: `translate(-50%, -50%) translate(${labelX}px, ${labelY}px)`,
              pointerEvents: 'auto',
            }}
            title={flowLabel}
            className="z-10 max-w-[190px] truncate px-2 py-0.5 rounded-full ao-glass text-ao-caption font-medium text-ao-secondary"
          >
            {flowLabel}
          </div>
        </EdgeLabelRenderer>
      )}

      {/* 返工时提供可点击微标签与悬停原因预览 */}
      {showReworkDetail && (
        <EdgeLabelRenderer>
          <div
            style={{
              position: 'absolute',
              transform: `translate(-50%, -50%) translate(${labelX}px, ${labelY}px)`,
              pointerEvents: 'all',
            }}
            className="nodrag nopan group/rework z-20"
          >
            <button
              type="button"
              data-testid={`rework-reason-badge-${threadId}`}
              onClick={(e) => {
                e.stopPropagation();
                if (threadId) {
                  selectThread(threadId, true, true, 'spec');
                }
              }}
              className="px-2 py-0.5 rounded-full bg-ao-surface hover:bg-ao-elevated border border-red-500/55 text-red-600 dark:text-amber-400 text-ao-caption font-medium shadow-sm flex items-center gap-1 transition-colors cursor-pointer"
            >
              <RotateCcw className="w-2 h-2 shrink-0" />
              <span>返工</span>
              {attempt > 1 && <span className="font-mono-tabular opacity-80">#{attempt}</span>}
            </button>

            <div
              data-testid={`rework-popover-${threadId}`}
              className="pointer-events-none opacity-0 translate-y-1 group-hover/rework:opacity-100 group-hover/rework:translate-y-0 group-focus-within/rework:opacity-100 transition-all duration-ao-fast absolute left-1/2 -translate-x-1/2 bottom-full mb-2 w-[236px] p-2 rounded-lg bg-ao-elevated border border-red-500/50 shadow-ao-card text-left"
            >
              <div className="text-ao-caption font-mono-tabular font-bold text-red-500 dark:text-amber-400 uppercase tracking-wider mb-1">
                REWORK · #{Math.max(1, attempt)}
              </div>
              <div className="text-ao-body text-ao-secondary leading-snug line-clamp-3">
                {reworkReason || '主控验收未通过，点击查看说明'}
              </div>
            </div>
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
};

const nodeTypes = {
  supervisorNode: SupervisorNodeComponent,
  threadNode: AgentTaskNode,
};

const edgeTypes = {
  dispatchEdge: DispatchEdgeComponent,
};

/** 使用 @dagrejs/dagre 自动计算居中的分层有向无环图布局坐标 */
function computeDagreLayout(
  supervisorNode: SupervisorFlowNode,
  taskNodes: AgentTaskFlowNode[],
  edges: DispatchFlowEdge[],
): Array<SupervisorFlowNode | AgentTaskFlowNode> {
  const g = new dagre.graphlib.Graph();
  g.setDefaultEdgeLabel(() => ({}));
  g.setGraph({
    rankdir: 'TB',
    nodesep: 48,
    ranksep: 96,
    marginx: 28,
    marginy: 28,
  });

  g.setNode(supervisorNode.id, {
    width: SUPERVISOR_NODE_WIDTH,
    height: SUPERVISOR_NODE_HEIGHT,
  });

  for (const node of taskNodes) {
    g.setNode(node.id, {
      width: TASK_NODE_WIDTH,
      height: TASK_NODE_HEIGHT,
    });
  }

  for (const edge of edges) {
    g.setEdge(edge.source, edge.target);
  }

  dagre.layout(g);

  const supLayout = g.node(supervisorNode.id);
  const positionedSupervisor: SupervisorFlowNode = {
    ...supervisorNode,
    position: {
      x: supLayout ? supLayout.x - SUPERVISOR_NODE_WIDTH / 2 : 0,
      y: supLayout ? supLayout.y - SUPERVISOR_NODE_HEIGHT / 2 : 0,
    },
  };

  const positionedTasks: AgentTaskFlowNode[] = taskNodes.map((node) => {
    const pos = g.node(node.id);
    return {
      ...node,
      position: {
        x: pos ? pos.x - TASK_NODE_WIDTH / 2 : 0,
        y: pos ? pos.y - TASK_NODE_HEIGHT / 2 : 160,
      },
    };
  });

  return [positionedSupervisor, ...positionedTasks];
}

/**
 * 上方舞台视图 A：极简 2D 多 Agent 链路拓扑（官方 Logo + 真实传送链路 + 模型/Token/完成度）
 */
const Flow2DInner: React.FC = () => {
  const activeSession = useOfficeStore((s) => s.activeSession);
  const agents = useOfficeStore((s) => s.agents);
  const providers = useOfficeStore((s) => s.providers);
  const customAgents = useOfficeStore((s) => s.customAgents);
  const threads = useOfficeStore((s) => s.threads);
  const ptyBuffers = useOfficeStore((s) => s.ptyBuffers);
  const selectedThreadId = useOfficeStore((s) => s.selectedThreadId);
  const deliveries = useOfficeStore(s => s.deliveries);
  const selectedRunId = useOfficeStore((s) => s.selectedRunId);
  const resolvedTheme = useOfficeStore((s) => s.resolvedTheme);
  const selectThread = useOfficeStore((s) => s.selectThread);
  const setSelectedRunId = useOfficeStore((s) => s.setSelectedRunId);
  const nameOf = useMemberNames();
  const { fitView } = useReactFlow();
  const containerRef = useRef<HTMLDivElement | null>(null);

  const runBatches = useMemo(() => groupThreadsIntoRuns(threads), [threads]);

  const visibleThreads = useMemo(() => {
    if (threads.length === 0) return [];
    if (selectedRunId === 'all') return threads;
    if (selectedRunId === 'latest') {
      return runBatches[0]?.threads ?? [];
    }
    return runBatches.find((b) => b.runId === selectedRunId)?.threads ?? runBatches[0]?.threads ?? [];
  }, [runBatches, selectedRunId, threads]);

  const events = useOfficeStore(s => s.flowEvents);
  const summary = useMemo(() => flowSummary(visibleThreads, events), [visibleThreads, events]);
  const agentMap = useMemo(() => {
    const map = new Map<string, AgentInfo>();
    agents.forEach((a) => map.set(a.id, a));
    return map;
  }, [agents]);

  const supervisor = useMemo(() => {
    if (!activeSession) return agents.find((a) => a.isSupervisor) ?? agents[0];
    return (
      agents.find((a) => a.id === activeSession.supervisorAgentId) ??
      agents.find((a) => a.isSupervisor) ??
      agents[0]
    );
  }, [activeSession, agents]);

  const supervisorQuota = useMemo(
    () =>
      supervisor
        ? resolveAgentQuota({
            agent: supervisor,
            providers,
            customAgents,
            threads,
            ptyBuffers,
          })
        : null,
    [customAgents, providers, ptyBuffers, supervisor, threads],
  );

  const { nodes, edges } = useMemo(() => {
    const planStatus = activeSession?.planStatus ?? 'IDLE';
    const planMeta = getPlanStatusMeta(planStatus);
    const supUsedTokens = supervisorQuota?.usedTokens;
    const supIsBusy =
      planStatus === 'PLANNING' ||
      planStatus === 'EXECUTING';
    const supTone = getUsageVisualTone(supUsedTokens, supIsBusy);

    const supNode: SupervisorFlowNode = {
      id: 'supervisor-hub',
      type: 'supervisorNode',
      position: { x: 0, y: 0 },
      draggable: false,
      selectable: false,
      data: {
        agentId: supervisor?.id ?? '',
        agentKind: supervisor?.kind,
        displayName: supervisor?.id ? nameOf(supervisor.id).name : UI_TERMS.leaderRole,
        modelName: formatShortModelName(supervisorQuota?.modelId ?? supervisor?.modelId ?? 'default'),
        usedTokensText: supUsedTokens === undefined ? '暂无用量' : `${supervisor?.quota ? '已用' : '约'} ${formatUsedTokensLabel(supUsedTokens)}`,
        usageColor: supTone.color,
        planStatusLabel: planMeta.label,
        planStatusShort: flowPlanStatusLabel(planStatus),
        planStatusColor: planMeta.color,
      },
    };

    const taskNodes: AgentTaskFlowNode[] = visibleThreads.map((thread) => {
      const agentObj = agentMap.get(thread.agentId);
      return {
        id: thread.id,
        type: 'threadNode',
        position: { x: 0, y: 0 },
        data: {
          thread,
          agentKind: agentObj?.kind,
          displayName: nameOf(thread.agentId).name || thread.agentName,
          selected: thread.id === selectedThreadId,
        },
      };
    });

    const flowEdges: DispatchFlowEdge[] = visibleThreads.map((thread) => {
      const agentObj = agentMap.get(thread.agentId);
      const cliTheme = getCliTheme(thread.agentId || thread.agentName, agentObj?.kind);
      return {
        id: `edge-sup-${thread.id}`,
        source: 'supervisor-hub',
        target: thread.id,
        type: 'dispatchEdge',
        data: {
          threadId: thread.id,
          status: thread.status,
          waitingReason: thread.latestLine,
          attempt: thread.attempt,
          reworkReason: thread.reworkReason,
          brandColor: cliTheme.brandColor,
          theme: resolvedTheme,
        },
      };
    });

    for (const event of summary.handoffs) {
      flowEdges.push({
        id: `handoff-${event.fromThreadId}-${event.toThreadId}`,
        source: event.fromThreadId,
        target: event.toThreadId,
        type: 'dispatchEdge',
        data: { handoff: true, threadId: event.toThreadId, brandColor: '#0D9488', theme: resolvedTheme },
      });
    }
    const layoutedNodes = computeDagreLayout(supNode, taskNodes, flowEdges);

    return {
      nodes: layoutedNodes,
      edges: flowEdges,
    };
  }, [
    activeSession?.planStatus,
    supervisor,
    nameOf,
    summary.handoffs,
    supervisorQuota?.modelId,
    supervisorQuota?.usedTokens,
    visibleThreads,
    selectedThreadId,
    resolvedTheme,
    agentMap,
  ]);

  const layoutSignature = useMemo(
    () =>
      `${activeSession?.id ?? ''}:${supervisor?.id ?? ''}:${selectedRunId}:${visibleThreads
        .map((t) => `${t.id}:${t.status}:${t.attempt}`)
        .join('|')}:${summary.handoffs.length}`,
    [activeSession?.id, selectedRunId, supervisor?.id, visibleThreads, summary.handoffs.length],
  );

  useEffect(() => {
    const raf = requestAnimationFrame(() => {
      void fitView({ padding: 0.26, duration: 280, maxZoom: 1.15 });
    });
    const settled = window.setTimeout(() => {
      void fitView({ padding: 0.26, duration: 220, maxZoom: 1.15 });
    }, 180);
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(settled);
    };
  }, [layoutSignature, fitView]);

  // 停靠监视栏折叠/展开或分屏变化时，自动平滑重新居中拓扑流
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    let timer: number | null = null;
    const observer = new ResizeObserver(() => {
      if (timer !== null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        void fitView({ padding: 0.26, duration: 240, maxZoom: 1.15 });
      }, 160);
    });
    observer.observe(el);
    return () => {
      observer.disconnect();
      if (timer !== null) window.clearTimeout(timer);
    };
  }, [fitView]);

  return (
    <div ref={containerRef} className="w-full h-full relative bg-ao-canvas">
      <RecoveryPanel flow runId={selectedRunId === 'latest' ? runBatches[0]?.runId : selectedRunId} />
      {/* 仅在存在多轮历史任务时展示轻量轮次切换控件 */}
      {runBatches.length > 1 && (
        <div
          data-testid="flow-run-selector"
          className="pointer-events-auto absolute left-3 top-3 z-10 px-2 py-1 rounded-md ao-glass flex items-center gap-1 text-ao-caption font-mono-tabular text-ao-secondary"
        >
          <button
            type="button"
            data-testid="flow-run-latest-btn"
            onClick={() => setSelectedRunId('latest')}
            className={`px-1 py-0.5 rounded-md transition-colors cursor-pointer ${
              selectedRunId === 'latest'
                ? 'bg-ao-active text-ao-primary font-medium'
                : 'text-ao-secondary hover:text-ao-primary hover:bg-ao-hover'
            }`}
          >
            当前轮次 ({runBatches[0]?.threads.length ?? 0})
          </button>

          <select
            aria-label="选择历史任务轮次"
            data-testid="flow-run-history-select"
            value={
              selectedRunId !== 'latest' && selectedRunId !== 'all' ? selectedRunId : ''
            }
            onChange={(e) => {
              if (e.target.value) setSelectedRunId(e.target.value);
            }}
            className="h-6 px-1 rounded-md bg-ao-surface border border-ao-hairline text-ao-caption text-ao-secondary outline-none cursor-pointer max-w-[130px]"
          >
            <option value="" disabled>
              历史轮次 ({runBatches.length})
            </option>
            {runBatches.map((b) => (
              <option key={b.runId} value={b.runId}>
                {b.label} · {b.threads.length} 项
              </option>
            ))}
          </select>

          <button
            type="button"
            data-testid="flow-run-all-btn"
            onClick={() => setSelectedRunId('all')}
            className={`px-1 py-0.5 rounded-md transition-colors cursor-pointer ${
              selectedRunId === 'all'
                ? 'bg-ao-active text-ao-primary font-medium'
                : 'text-ao-secondary hover:text-ao-primary hover:bg-ao-hover'
            }`}
          >
            全部 ({threads.length})
          </button>
        </div>
      )}

      {visibleThreads.length > 0 && (
        <div data-testid="flow-run-summary" role="status" className="absolute bottom-2 left-3 right-3 z-10 flex gap-3 items-center overflow-x-auto whitespace-nowrap text-ao-caption text-ao-secondary ao-glass rounded-md px-2 py-1 w-fit max-w-[94%]">
          <span>任务 {summary.total} · 运行实例 {summary.running} · 执行成员 {summary.members} · 等待 {summary.waiting}{summary.handoffs.length > 0 && ` · 交接链路 ${summary.handoffs.length}`}</span>
          {deliveries.filter(d => visibleThreads.some(t => t.runId === d.runId)).map(d =>
            <span key={d.runId}>回传 {d.completed}/{d.total} · {d.integration === 'pending' ? '验收通过，待合入' :
              d.integration === 'merged' ? '已合入' : d.review === 'rework' ? '需返工' :
              d.review === 'none' ? '无代码变更' : d.attention ? '等你处理' : '待验收'}</span>)}
          {summary.reviews.filter(r => !deliveries.some(d => d.runId === r.runId)).map(review => (
            <span key={review.runId} title={review.reason}>
              {selectedRunId === 'all' && `${runBatches.find(b => b.runId === review.runId)?.label} · `}
              批次验收{{ REVIEWING: '中', PASSED: '通过', FAILED: '未通过', NEEDS_REWORK: '需返工' }[review.status]}
            </span>
          ))}
        </div>
      )}

      {/* 右上角快捷居中适应按钮 */}
      <button
        type="button"
        data-testid="flow-fit-view-button"
        onClick={() => void fitView({ padding: 0.26, duration: 280, maxZoom: 1.15 })}
        title="自动居中对齐拓扑图"
        className="absolute right-11 top-3 z-10 h-6 px-2 rounded-md ao-glass hover:bg-ao-surface text-ao-caption font-mono-tabular text-ao-secondary hover:text-ao-primary flex items-center gap-1 transition-colors cursor-pointer"
      >
        <Maximize2 className="w-2.5 h-2.5" />
        <span className="hidden sm:inline">居中</span>
      </button>

      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        fitView
        fitViewOptions={{ padding: 0.26, maxZoom: 1.15 }}
        minZoom={0.35}
        maxZoom={1.6}
        proOptions={{ hideAttribution: true }}
        onNodeClick={(_, node) => {
          if (node.type === 'threadNode') {
            selectThread(node.id, true, true);
          }
        }}
      >
        <Background
          variant={BackgroundVariant.Dots}
          gap={20}
          size={1}
          color={resolvedTheme === 'light' ? 'rgba(15, 23, 42, 0.1)' : 'rgba(255, 255, 255, 0.06)'}
        />
        <Controls
          position="top-right"
          showInteractive={false}
          className="ao-glass !rounded-md !shadow-none [&_button]:!bg-transparent [&_button]:!border-ao-hairline [&_button]:!text-ao-muted [&_button:hover]:!bg-ao-hover [&_button:hover]:!text-ao-primary"
        />
      </ReactFlow>
    </div>
  );
};

export const Flow2DView: React.FC = () => {
  return (
    <ReactFlowProvider>
      <Flow2DInner />
    </ReactFlowProvider>
  );
};
