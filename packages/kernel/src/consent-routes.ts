import os from 'node:os';
import type { Context, Hono } from 'hono';
import type {
  DecideWorkspaceCommandsRequest,
  ExternalSourceId,
  SetExternalSourceConsentRequest,
} from '@agent-office/shared';
import type { ConsentStore } from './db/consent-store.js';
import { describeExternalSources, isExternalSourceId } from './scanner/external-sources.js';

export interface ConsentRouteDeps {
  consents: ConsentStore;
  homeDir?: string;
  /** 同意状态变化后调用：丢弃缓存、按新状态重新探测 */
  onSourcesChanged?: (id: ExternalSourceId) => void | Promise<void>;
}

function fail(c: Context, status: 400 | 404 | 409, error: string, code: string) {
  return c.json({ error, code }, status);
}

/**
 * 用户同意相关接口：其他工具的配置来源，以及工作区命令的确认、拒绝与撤销。
 */
export function registerConsentRoutes(app: Hono, deps: ConsentRouteDeps): void {
  const { consents } = deps;
  const sources = () => describeExternalSources(deps.homeDir ?? os.homedir(), consents.sourceGrants());

  app.get('/api/external-sources', (c) => c.json({ sources: sources() }));

  app.put('/api/external-sources/:id', async (c) => {
    const id = c.req.param('id');
    if (!isExternalSourceId(id)) return fail(c, 404, '没有这个来源', 'EXTERNAL_SOURCE_NOT_FOUND');
    const body = (await c.req.json().catch(() => null)) as SetExternalSourceConsentRequest | null;
    if (typeof body?.granted !== 'boolean') return fail(c, 400, '请说明是否同意', 'INVALID_EXTERNAL_SOURCE_CONSENT');
    consents.setSourceGranted(id, body.granted);
    await deps.onSourcesChanged?.(id);
    return c.json({ sources: sources() });
  });

  app.get('/api/workspace-commands', (c) => {
    const workspacePath = c.req.query('workspacePath')?.trim();
    return c.json({ requests: consents.listCommandRequests(workspacePath || undefined) });
  });

  app.post('/api/workspace-commands/:id/decision', async (c) => {
    const id = c.req.param('id');
    const body = (await c.req.json().catch(() => null)) as DecideWorkspaceCommandsRequest | null;
    if ((body?.decision !== 'approve' && body?.decision !== 'refuse') || typeof body.contentHash !== 'string') {
      return fail(c, 400, '请选择执行或不执行', 'INVALID_WORKSPACE_COMMAND_DECISION');
    }
    if (!consents.getCommandRequest(id)) return fail(c, 404, '没有这条记录', 'WORKSPACE_COMMANDS_NOT_FOUND');
    const request = consents.decideCommands(id, body.decision, body.contentHash);
    if (!request) return fail(c, 409, '命令内容已经变化，请刷新后重新查看', 'WORKSPACE_COMMANDS_CHANGED');
    return c.json({ request });
  });

  app.delete('/api/workspace-commands/:id', (c) => {
    if (!consents.revokeCommands(c.req.param('id'))) {
      return fail(c, 404, '没有这条记录', 'WORKSPACE_COMMANDS_NOT_FOUND');
    }
    return c.json({ ok: true });
  });
}
