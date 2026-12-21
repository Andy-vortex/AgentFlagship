import React, { useEffect, useRef, useState } from 'react';
import {
  invisibleCommandCharacters,
  revealInvisibleCommandCharacters,
  type WorkspaceCommandRequest,
} from '@agent-office/shared';
import { apiClient } from '../api/client';
import {
  initialCommandListState,
  visibleCommandListState,
  WorkspaceCommandList,
  type CommandListApi,
  type CommandListState,
} from './consentPanelState';

const STATUS_LABEL: Record<WorkspaceCommandRequest['status'], { text: string; cls: string }> = {
  pending: { text: '等你确认', cls: 'text-amber-700 dark:text-amber-300 border-amber-500/25 bg-amber-500/10' },
  approved: { text: '已允许执行', cls: 'text-emerald-600 dark:text-emerald-400 border-emerald-500/25 bg-emerald-500/10' },
  refused: { text: '已选择不执行', cls: 'text-ao-secondary border-ao-hairline bg-ao-elevated' },
};

const defaultApi: CommandListApi = {
  list: (workspacePath) => apiClient.listWorkspaceCommands(workspacePath),
  decide: (id, decision, contentHash) => apiClient.decideWorkspaceCommands(id, { decision, contentHash }),
  revoke: (id) => apiClient.revokeWorkspaceCommands(id),
};

/** 记录里出现的不可见字符（已写成 \uXXXX）。 */
function hiddenCharacters(request: WorkspaceCommandRequest): string[] {
  return [...new Set(request.commands.flatMap((c) => invisibleCommandCharacters(c.name + c.command)))];
}

/** 命令原文，不可见字符显示为转义写法，显示的就是会执行的。 */
export function commandText(request: WorkspaceCommandRequest): string {
  return request.commands
    .map((c) => `${revealInvisibleCommandCharacters(c.name)}: ${revealInvisibleCommandCharacters(c.command)}`)
    .join('\n');
}

export interface WorkspaceCommandsViewProps {
  state: CommandListState;
  onRefresh: () => void;
  onAct: (request: WorkspaceCommandRequest, action: 'approve' | 'refuse' | 'revoke') => void;
}

export const WorkspaceCommandsView: React.FC<WorkspaceCommandsViewProps> = ({ state, onRefresh, onAct }) => {
  const { requests, loading, loadError, actionError, busy } = state;
  return (
    <div className="mt-3 space-y-2" data-testid="workspace-commands-panel">
      <div className="flex items-center justify-between gap-2">
        <div className="text-ao-body font-medium text-ao-primary">工作区命令</div>
        <button
          type="button"
          onClick={onRefresh}
          disabled={loading}
          className="h-6 px-2 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer disabled:opacity-50"
        >
          刷新
        </button>
      </div>
      <p className="text-ao-caption text-ao-muted">
        项目里写好的命令（例如 package.json 的 test）第一次要执行、或内容有变化时，会先停下来等你在这里看过原文再决定。
        你确认的只是这一行命令文字没变：允许后，每次验收都会用它运行执行成员这一轮改过的候选代码（命令调用的文件可能已被改写），运行时不断网。
        撤销后，下次遇到会重新询问。
      </p>
      {loadError && <div role="alert" className="text-ao-caption text-red-600 dark:text-red-400">读取失败：{loadError}</div>}
      {actionError && <div role="alert" className="text-ao-caption text-red-600 dark:text-red-400">{actionError}</div>}
      {requests.length === 0 ? (
        loading ? (
          <div className="text-ao-caption text-ao-muted">正在读取…</div>
        ) : loadError ? null : (
          <div className="text-ao-caption text-ao-muted">还没有遇到需要确认的命令。</div>
        )
      ) : (
        requests.map((request) => {
          const status = STATUS_LABEL[request.status];
          const hidden = hiddenCharacters(request);
          return (
            <div key={request.id} className="p-2.5 rounded-md border border-ao-hairline bg-ao-surface space-y-1.5">
              <div className="flex flex-wrap items-center gap-1.5 text-ao-caption">
                <span className={`px-1.5 py-0.5 rounded text-ao-caption border ${status.cls}`}>{status.text}</span>
                <span className="text-ao-secondary">来自 {request.origin}</span>
              </div>
              {hidden.length > 0 && (
                <div className="text-ao-caption text-red-600 dark:text-red-400">
                  含看不见的字符（{hidden.join('、')}），下面已显示为转义写法。显示的和实际执行的可能不一样，不会执行。
                </div>
              )}
              <pre
                aria-label={`来自 ${request.origin} 的命令原文`}
                className="text-ao-caption font-mono text-ao-primary whitespace-pre-wrap break-all bg-ao-canvas border border-ao-hairline rounded p-2">
                {commandText(request)}
              </pre>
              <div className="flex flex-wrap gap-2">
                {request.status !== 'approved' && (
                  <button
                    type="button"
                    disabled={busy === request.id || hidden.length > 0}
                    onClick={() => onAct(request, 'approve')}
                    className="h-6 px-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 text-ao-caption text-emerald-700 dark:text-emerald-300 cursor-pointer disabled:opacity-50"
                  >
                    允许执行
                  </button>
                )}
                {request.status !== 'refused' && (
                  <button
                    type="button"
                    disabled={busy === request.id}
                    onClick={() => onAct(request, 'refuse')}
                    className="h-6 px-2.5 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary cursor-pointer disabled:opacity-50"
                  >
                    不执行
                  </button>
                )}
                <button
                  type="button"
                  disabled={busy === request.id}
                  onClick={() => onAct(request, 'revoke')}
                  title="删掉这条记录；下次遇到同样的命令会重新询问"
                  className="h-6 px-2.5 rounded-md border border-ao-hairline text-ao-caption text-ao-muted cursor-pointer disabled:opacity-50"
                >
                  撤销
                </button>
              </div>
            </div>
          );
        })
      )}
    </div>
  );
};

/**
 * 当前工作区里写好的命令：第一次出现或内容变化时在这里等你确认。
 * 换工作区时换一个读取器：旧工作区还没回来的结果直接作废，列表先清空再读；渲染时只显示属于当前工作区的状态。
 */
export const WorkspaceCommandsPanel: React.FC<{ workspacePath: string; api?: CommandListApi }> = ({ workspacePath, api = defaultApi }) => {
  const [state, setState] = useState<CommandListState>(() => initialCommandListState(workspacePath));
  const list = useRef<WorkspaceCommandList | null>(null);

  useEffect(() => {
    const current = new WorkspaceCommandList(api, setState, workspacePath);
    list.current = current;
    void current.load(workspacePath);
    return () => current.dispose();
  }, [api, workspacePath]);

  return (
    <WorkspaceCommandsView
      state={visibleCommandListState(state, workspacePath)}
      onRefresh={() => void list.current?.load()}
      onAct={(request, action) => void list.current?.act(request, action)}
    />
  );
};
