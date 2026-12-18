import React, { useCallback, useEffect, useState } from 'react';
import type { WorkspaceCommandRequest } from '@agent-office/shared';
import { apiClient } from '../api/client';

const STATUS_LABEL: Record<WorkspaceCommandRequest['status'], { text: string; cls: string }> = {
  pending: { text: '等你确认', cls: 'text-amber-700 dark:text-amber-300 border-amber-500/25 bg-amber-500/10' },
  approved: { text: '已允许执行', cls: 'text-emerald-600 dark:text-emerald-400 border-emerald-500/25 bg-emerald-500/10' },
  refused: { text: '已选择不执行', cls: 'text-ao-secondary border-ao-hairline bg-ao-elevated' },
};

/**
 * 当前工作区里写好的命令：第一次出现或内容变化时在这里等你确认。
 */
export const WorkspaceCommandsPanel: React.FC<{ workspacePath: string }> = ({ workspacePath }) => {
  // Remember which workspace a list belongs to, so another workspace never shows it.
  const [loaded, setLoaded] = useState<{ workspacePath: string; requests: WorkspaceCommandRequest[] } | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const requests = workspacePath && loaded?.workspacePath === workspacePath ? loaded.requests : [];

  const load = useCallback((path: string): Promise<void> => apiClient.listWorkspaceCommands(path).then(
    ({ requests: next }) => setLoaded({ workspacePath: path, requests: next }),
    (err: unknown) => setError(err instanceof Error ? err.message : String(err)),
  ), []);

  const refresh = useCallback(async () => {
    if (workspacePath) await load(workspacePath);
  }, [load, workspacePath]);

  useEffect(() => {
    if (workspacePath) void load(workspacePath);
  }, [load, workspacePath]);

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
        <div className="text-ao-body font-medium text-ao-primary">工作区命令</div>
        <button
          type="button"
          onClick={() => void refresh()}
          className="h-6 px-2 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary hover:text-ao-primary cursor-pointer"
        >
          刷新
        </button>
      </div>
      <p className="text-ao-caption text-ao-muted">
        项目里写好的命令（例如 package.json 的 test）第一次要执行、或内容有变化时，会先停下来等你在这里看过原文再决定。撤销后，下次遇到会重新询问。
      </p>
      {error && <div className="text-ao-caption text-red-600 dark:text-red-400">{error}</div>}
      {requests.length === 0 ? (
        <div className="text-ao-caption text-ao-muted">还没有遇到需要确认的命令。</div>
      ) : (
        requests.map((request) => {
          const status = STATUS_LABEL[request.status];
          return (
            <div key={request.id} className="p-2.5 rounded-md border border-ao-hairline bg-ao-surface space-y-1.5">
              <div className="flex flex-wrap items-center gap-1.5 text-ao-caption">
                <span className={`px-1.5 py-0.5 rounded text-ao-caption border ${status.cls}`}>{status.text}</span>
                <span className="text-ao-secondary">来自 {request.origin}</span>
              </div>
              <pre className="text-ao-caption font-mono text-ao-primary whitespace-pre-wrap break-all bg-ao-canvas border border-ao-hairline rounded p-2">
                {request.commands.map((c) => `${c.name}: ${c.command}`).join('\n')}
              </pre>
              <div className="flex flex-wrap gap-2">
                {request.status !== 'approved' && (
                  <button
                    type="button"
                    disabled={busy === request.id}
                    onClick={() => void act(request, 'approve')}
                    className="h-6 px-2.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 text-ao-caption text-emerald-700 dark:text-emerald-300 cursor-pointer disabled:opacity-50"
                  >
                    允许执行
                  </button>
                )}
                {request.status !== 'refused' && (
                  <button
                    type="button"
                    disabled={busy === request.id}
                    onClick={() => void act(request, 'refuse')}
                    className="h-6 px-2.5 rounded-md border border-ao-hairline text-ao-caption text-ao-secondary cursor-pointer disabled:opacity-50"
                  >
                    不执行
                  </button>
                )}
                <button
                  type="button"
                  disabled={busy === request.id}
                  onClick={() => void act(request, 'revoke')}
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
