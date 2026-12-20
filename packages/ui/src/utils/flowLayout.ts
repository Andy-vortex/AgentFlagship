import dagre from '@dagrejs/dagre';
import type { ThreadNode } from '@agent-office/shared';

export const SUPERVISOR_NODE_WIDTH = 196;
export const SUPERVISOR_NODE_HEIGHT = 76;
export const TASK_NODE_WIDTH = 206;
export const TASK_NODE_HEIGHT = 96;
/** 线程卡片底部退出确认/工作区已隔离紧凑条的固定高度（px），布局与卡片样式共用此常量 */
export const EXIT_CONFIRM_STRIP_HEIGHT = 28;

export function getTaskNodeHeight(thread: Pick<ThreadNode, 'exitConfirmation'>): number {
  return thread.exitConfirmation
    ? TASK_NODE_HEIGHT + EXIT_CONFIRM_STRIP_HEIGHT
    : TASK_NODE_HEIGHT;
}

/** 使用 @dagrejs/dagre 计算 2D 流程图各节点左上角坐标，按节点实际高度排布避免上下重叠 */
export function computeFlow2DLayout(
  supervisorId: string,
  taskThreads: ReadonlyArray<Pick<ThreadNode, 'id' | 'exitConfirmation'>>,
  edges: ReadonlyArray<{ source: string; target: string }>,
): Map<string, { x: number; y: number }> {
  const g = new dagre.graphlib.Graph();
  g.setDefaultEdgeLabel(() => ({}));
  g.setGraph({
    rankdir: 'TB',
    nodesep: 48,
    ranksep: 96,
    marginx: 28,
    marginy: 28,
  });

  g.setNode(supervisorId, {
    width: SUPERVISOR_NODE_WIDTH,
    height: SUPERVISOR_NODE_HEIGHT,
  });

  const heightById = new Map<string, number>();
  for (const thread of taskThreads) {
    const height = getTaskNodeHeight(thread);
    heightById.set(thread.id, height);
    g.setNode(thread.id, {
      width: TASK_NODE_WIDTH,
      height,
    });
  }

  for (const edge of edges) {
    g.setEdge(edge.source, edge.target);
  }

  dagre.layout(g);

  const positions = new Map<string, { x: number; y: number }>();
  const supLayout = g.node(supervisorId);
  positions.set(supervisorId, {
    x: supLayout ? supLayout.x - SUPERVISOR_NODE_WIDTH / 2 : 0,
    y: supLayout ? supLayout.y - SUPERVISOR_NODE_HEIGHT / 2 : 0,
  });

  for (const thread of taskThreads) {
    const pos = g.node(thread.id);
    const height = heightById.get(thread.id) ?? TASK_NODE_HEIGHT;
    positions.set(thread.id, {
      x: pos ? pos.x - TASK_NODE_WIDTH / 2 : 0,
      y: pos ? pos.y - height / 2 : 160,
    });
  }

  return positions;
}
