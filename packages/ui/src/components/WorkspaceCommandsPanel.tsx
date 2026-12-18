import React, { useCallback, useEffect, useState } from 'react';
import {
  invisibleCommandCharacters,
  revealInvisibleCommandCharacters,
  type WorkspaceCommandRequest,
} from '@agent-office/shared';
import { apiClient } from '../api/client';

const STATUS_LABEL: Record<WorkspaceCommandRequest['status'], { text: string; cls: string }> = {
  pending: { text: '等你确认', cls: 'text-amber-700 dark:text-amber-300 border-amber-500/25 bg-amber-500/10' },
  approved: { text: '已允许执行', cls: 'text-emerald-600 dark:text-emerald-400 border-emerald-500/25 bg-emerald-500/10' },
  refused: { text: '已选择不执行', cls: 'text-ao-secondary border-ao-hairline bg-ao-elevated' },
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

/**
 * 当前工作区里写好的命令：第一次出现或内容变化时在这里等你确认。
 */
export const WorkspaceCommandsPanel: React.FC<{ workspacePath: string }> = ({ workspacePath }) => {
  const [requests, setRequests] = useState<WorkspaceCommandRequest[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (!workspacePath) {
      setRequests([]);
      return;
    }
    try {
      setRequests((await apiClient.listWorkspaceCommands(workspacePath)).requests);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [workspacePath]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const act = async (request: WorkspaceCommandRequest, action: 'approve' | 'refuse' | 'revoke') => {
    setBusy(request.id);
    setError(null);
    try {
      if (action === 'revoke') await apiClient.revokeWorkspaceCommands(request.id);
      else await apiClient.decideWorkspaceCommands(request.id, { decision: action, contentHash: request.contentHash });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(null);
      await refresh();
    }
  };

  return (
    <div className="mt-3 space-y-2" data-testid="workspace-commands-panel">
      <div className="flex items-center justify-between gap-2">
        <div className="text-[12px] font-medium text-ao-primary">工作区命令</div>
        <button
          type="button"
          onClick={() => void refresh()}
          className="h-6 px-2 rounded-md border border-ao-hairline text-[11px] text-ao-secondary hover:text-ao-primary cursor-pointer"
        >
          刷新
        </button>
      </div>
      <p className="text-[11px] text-ao-muted">
        项目里写好的命令（例如 package.json 的 test）第一次要执行、或内容有变化时，会先停下来等你在这里看过原文再决定。
        你确认的只是这一行命令文字没变：允许后，每次验收都会用它运行执行成员这一轮改过的候选代码（命令调用的文件可能已被改写），运行时不断网。
        撤销后，下次遇到会重新询问。
      </p>
      {error && <div className="text-[11px] text-red-600 dark:text-red-400">{error}</div>}
      {requests.length === 0 ? (
        <div className="text-[11px] text-ao-muted">还没有遇到需要确认的命令。</div>
      ) : (
        requests.map((request) => {
          const status = STATUS_LABEL[request.status];
          const hidden = hiddenCharacters(request);
          return (
            <div key={request.id} className="p-2.5 rounded-md border border-ao-hairline bg-ao-surface space-y-1.5">
              <div className="flex flex-wrap items-center gap-1.5 text-[11.5px]">
                <span className={`px-1.5 py-0.5 rounded text-[10px] border ${status.cls}`}>{status.text}</span>
                <span className="text-ao-secondary">来自 {request.origin}</span>
              </div>
              {hidden.length > 0 && (
                <div className="text-[11px] text-red-600 dark:text-red-400">
                  含看不见的字符（{hidden.join('、')}），下面已显示为转义写法。显示的和实际执行的可能不一样，不会执行。
                </div>
              )}
              <pre className="text-[11px] font-mono text-ao-primary whitespace-pre-wrap break-all bg-ao-canvas border border-ao-hairline rounded p-2">
                {commandText(request)}
              </pre>
              <div className="flex flex-wrap gap-2">
                {request.status !== 'approved' && (
                  <button
                    type="button"
                    disabled={busy === request.id || hidden.length > 0}
                    onClick={() => void act(request, 'approve')}
                    className="h-6 px-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 text-[11px] text-emerald-700 dark:text-emerald-300 cursor-pointer disabled:opacity-50"
                  >
                    允许执行
                  </button>
                )}
                {request.status !== 'refused' && (
                  <button
                    type="button"
                    disabled={busy === request.id}
                    onClick={() => void act(request, 'refuse')}
                    className="h-6 px-2.5 rounded-md border border-ao-hairline text-[11px] text-ao-secondary cursor-pointer disabled:opacity-50"
                  >
                    不执行
                  </button>
                )}
                <button
                  type="button"
                  disabled={busy === request.id}
                  onClick={() => void act(request, 'revoke')}
                  className="h-6 px-2.5 rounded-md border border-ao-hairline text-[11px] text-ao-muted cursor-pointer disabled:opacity-50"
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
