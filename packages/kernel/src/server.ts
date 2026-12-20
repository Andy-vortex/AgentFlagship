import { PluginRegistry } from './mcp/plugin-registry.js';
import { teamCatalog, previewTeam } from './supervisor/team.js';
import fs from 'node:fs';
import { projectInsights } from './supervisor/project-insights.js';
import { liveDeliveries } from './supervisor/delivery.js';
import path from 'node:path';
import type http from 'node:http';
import { once } from 'node:events';
import type { Duplex } from 'node:stream';
import { createAdaptorServer } from '@hono/node-server';
import { Hono, type Context } from 'hono';
import { localAccess, SOCKET_PROTOCOL } from './local-access.js';
import { closeHttpServer, trackRequests } from './http-shutdown.js';
import { uiContentSecurityPolicies } from './ui-csp.js';
import { WebSocket, WebSocketServer } from 'ws';
import {
  DEFAULT_KERNEL_PORT,
  PROTOCOL_VERSION,
  simulateWorkerRoutingCascade,
  summarizeRoutingPool,
  type ApiErrorResponse,
  type Attachment,
  type BootstrapPayload,
  type CreateCustomAgentRequest,
  type CreateSessionRequest,
  type ImportLocalRelayRequest,
  type InterveneThreadRequest,
  type ImportSkillRequest,
  type Office3DDiyConfig,
  type PlanApproveRequest,
  type PlanCancelRequest,
  type PlanReviseRequest,
  type RoutingPoolSummary,
  type SendMessageRequest,
  type SetCliModelOverrideRequest,
  type SimulateRoutingRequest,
  type TestProviderRequest,
  type UpdateModelRoutingPolicyRequest,
  type UpdateSessionRequest,
  type UpsertMemoryRequest,
  type UpsertProviderRequest,
  type UpsertSkillRequest,
  type WsClientEvent,
  type WsServerEvent,
} from '@agent-office/shared';
import { ProjectWorkbench, actionSchema } from './db/workbench.js';
import { snapshotBeforeWorkbench } from './db/workbench-backup.js';
import { ProviderKeyRequiredError } from './db/queries-settings.js';
import { planProviderTest } from './providers/provider-test-request.js';
import { isKnownWorkspace, resolvesOutside } from './utils/workspace-boundary.js';
import { getAgentHubRootDir, getHistoryDbPath } from './db/database.js';
import { openKernelDatabase } from './db/kernel-database.js';
import { KernelRepository } from './db/repository.js';
import { AgentOfficeMcpServer } from './mcp/mcp-server.js';
import { ProviderRouter } from './providers/provider-router.js';
import { PtyManager } from './pty/pty-manager.js';
import { WorktreeManager } from './pty/worktree-manager.js';
import { WorktreeQuarantine, appSettingsQuarantineStore } from './pty/worktree-quarantine.js';
import { CliInstaller } from './scanner/cli-installer.js';
import { CliScanner } from './scanner/cli-scanner.js';
import { LocalRelayScanner } from './scanner/local-relay-scanner.js';
import { ModelQuotaTracker } from './scanner/model-quota-tracker.js';
import { registerConsentRoutes } from './consent-routes.js';
import { Orchestrator } from './supervisor/orchestrator.js';
import { SkillManager } from './supervisor/skill-manager.js';
import { UploadManager } from './uploads/upload-manager.js';
import { receiveMultipartUploads, UploadRejectedError, type StagedUpload } from './uploads/multipart-stream.js';
import { appendKernelLog, readRecentKernelLogs } from './utils/logger.js';
import { sessionTitleOf } from './session-title.js';

interface WsClientContext {
  socket: WebSocket;
  subscribedSessionId?: string;
}

export interface KernelServerInstance {
  app: Hono;
  readonly sessionToken: string;
  port: number;
  repo: KernelRepository;
  mcpServer: AgentOfficeMcpServer;
  orchestrator: Orchestrator;
  close: () => Promise<void>;
}

function errorJson(
  c: Context,
  status: 400 | 403 | 404 | 409 | 500,
  error: string,
  code?: string
) {
  const body: ApiErrorResponse = { error, code };
  return c.json(body, status);
}

interface WorkspaceTreeNodeDto {
  name: string;
  path: string;
  type: 'dir' | 'file';
  children?: WorkspaceTreeNodeDto[];
}

const IGNORED_TREE_NAMES = new Set([
  '.git',
  'node_modules',
  'dist',
  'build',
  '.next',
  '.turbo',
  '.cache',
  '.DS_Store',
]);

function isSensitiveRelPath(relPath: string): boolean {
  const normalized = relPath.replace(/\\/g, '/').toLowerCase();
  const base = path.posix.basename(normalized);
  if (base === '.env' || base.startsWith('.env.')) return true;
  if (base.endsWith('.pem') || base.endsWith('.key') || base.endsWith('.p12')) return true;
  if (
    base.includes('credentials') ||
    base.includes('id_rsa') ||
    base.includes('id_ed25519') ||
    (base.includes('secret') && !base.endsWith('.md') && !base.endsWith('.ts'))
  ) {
    return true;
  }
  return false;
}

function buildWorkspaceTree(
  rootDir: string,
  maxDepth = 4,
  maxEntries = 300
): WorkspaceTreeNodeDto[] {
  if (!rootDir || !fs.existsSync(rootDir)) return [];
  let counter = 0;

  const walk = (dir: string, relPrefix: string, depth: number): WorkspaceTreeNodeDto[] => {
    if (depth > maxDepth || counter >= maxEntries) return [];
    let dirents: fs.Dirent[];
    try {
      dirents = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return [];
    }

    const sorted = dirents
      .filter((d) => !IGNORED_TREE_NAMES.has(d.name) && !d.isSymbolicLink())
      .sort((a, b) => {
        if (a.isDirectory() !== b.isDirectory()) return a.isDirectory() ? -1 : 1;
        return a.name.localeCompare(b.name);
      });

    const result: WorkspaceTreeNodeDto[] = [];
    for (const entry of sorted) {
      if (counter >= maxEntries) break;
      const rel = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
      if (isSensitiveRelPath(rel)) continue;
      counter += 1;

      if (entry.isDirectory()) {
        result.push({
          name: entry.name,
          path: rel,
          type: 'dir',
          children: walk(path.join(dir, entry.name), rel, depth + 1),
        });
      } else if (entry.isFile()) {
        result.push({
          name: entry.name,
          path: rel,
          type: 'file',
        });
      }
    }
    return result;
  };

  return walk(rootDir, '', 1);
}

const STATIC_MIME_TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.mjs': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.ico': 'image/x-icon',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
  '.json': 'application/json; charset=utf-8',
  '.glb': 'model/gltf-binary',
  '.gltf': 'model/gltf+json',
  '.bin': 'application/octet-stream',
  '.wasm': 'application/wasm',
  '.txt': 'text/plain; charset=utf-8',
};

/**
 * 启动 AgentOffice 后端调度内核（Hono HTTP + WebSocket + SQLite + MCP）
 */
export async function startKernelServer(options?: {
  port?: number;
  hostname?: string;
  workspacePath?: string;
  dbPath?: string;
  mcpEntryPath?: string;
  uiDistDir?: string;
  devUi?: boolean;
}): Promise<KernelServerInstance> {
  let port = options?.port ?? Number(process.env.PORT || DEFAULT_KERNEL_PORT);
  if (options?.hostname && !['127.0.0.1', 'localhost'].includes(options.hostname)) {
    throw new Error('内核只允许本机回环监听');
  }
  const access = localAccess(() => port, options?.devUi);
  const defaultWorkspacePath = options?.workspacePath ?? process.cwd();

  await snapshotBeforeWorkbench(options?.dbPath ?? getHistoryDbPath());
  const db = openKernelDatabase(options?.dbPath);
  const repo = new KernelRepository(db);
  const workbench = new ProjectWorkbench(db, repo);
  const uploadManager = new UploadManager(repo);
  const canReadSource = (id: Parameters<typeof repo.consents.isSourceGranted>[0]) => repo.consents.isSourceGranted(id);
  const quotaTracker = new ModelQuotaTracker(undefined, { canRead: canReadSource });
  const scanner = new CliScanner(quotaTracker);
  const ptyManager = new PtyManager();
  const worktreeManager = new WorktreeManager({
    quarantine: new WorktreeQuarantine(appSettingsQuarantineStore(db)),
    confirmCommands: (check) => repo.consents.checkCommands(check).status,
  });
  const providerRouter = new ProviderRouter(uploadManager);
  const skillManager = new SkillManager();
  const plugins = new PluginRegistry(db,repo,skillManager);
  const cliInstaller = new CliInstaller(scanner, ptyManager);
  const localRelayScanner = new LocalRelayScanner({ canRead: canReadSource });

  // 启动时执行一次全量本地 CLI 扫描与模型/额度配置探测
  const initialCliStore = await scanner.scanCliTools();
  await quotaTracker.refreshAll(repo.listProviders(false), repo.listCustomAgents());
  const firstInstalledCli = initialCliStore.find((c) => c.installed)?.id ?? 'claude';
  repo.ensureDefaultSession(defaultWorkspacePath, firstInstalledCli);
  repo.recoverManagedRuns();

  // 后台异步回收已无进程的隔离目录，再清理残留的孤儿 worktree 目录（隔离目录始终跳过）
  const activeSessionIds = new Set(repo.listSessions().map((s) => s.id));
  void worktreeManager.reclaimQuarantined()
    .catch((err) => appendKernelLog('WARN', 'WORKTREE', '隔离目录回收失败', err))
    .then(() => worktreeManager.pruneStaleWorktrees(activeSessionIds))
    .catch(() => {});

  // WebSocket 客户端注册表与广播函数
  const wsClients = new Set<WsClientContext>();
  const broadcast = (event: WsServerEvent): void => {
    const payload = JSON.stringify(event);
    for (const client of wsClients) {
      if (client.socket.readyState !== WebSocket.OPEN) continue;

      if (
        (event.type === 'PTY_DATA' || event.type === 'MESSAGE_STREAM_DELTA') &&
        client.subscribedSessionId &&
        client.subscribedSessionId !== event.sessionId
      ) {
        continue;
      }
      try {
        client.socket.send(payload);
      } catch (err) {
        appendKernelLog('WARN', 'WS', 'WebSocket 广播发送失败', err);
      }
    }
  };

  let supervisorMcpConfigPath: string | undefined;

  const orchestrator = new Orchestrator({
    repo,
    uploadManager,
    scanner,
    quotaTracker,
    ptyManager,
    worktreeManager,
    providerRouter,
    skillManager, plugins,
    broadcast,
    getSupervisorMcpConfigPath: () => supervisorMcpConfigPath,
  });

  await orchestrator.reconcileRuns();
  const mcpServer = new AgentOfficeMcpServer(orchestrator,plugins);
  if (options?.mcpEntryPath) {
    supervisorMcpConfigPath = mcpServer.ensureSupervisorMcpConfigFile(options.mcpEntryPath);
  }

  const app = new Hono();
  app.use('*', access.guard);
  app.use('/api/*', access.authenticate);

  // 全局未捕获 HTTP 异常日志落盘并返回规范 JSON 错误
  app.onError((err, c) => {
    const reqLine = `${c.req.method} ${c.req.path}`;
    appendKernelLog('ERROR', 'HTTP', `请求处理异常: ${reqLine}`, err);
    console.error(`[AgentOffice Kernel] HTTP 异常 (${reqLine}):`, err);
    const message = err instanceof Error ? err.message : '内核内部错误';
    return c.json(
      {
        error: message,
        code: 'INTERNAL_ERROR',
      } satisfies ApiErrorResponse,
      500
    );
  });

  const resolveActiveSession = (requestedSessionId?: string) => {
    if (requestedSessionId) {
      const found = repo.getSessionById(requestedSessionId);
      if (found) return found;
    }
    return workbench.active() ?? repo.ensureDefaultSession(defaultWorkspacePath, firstInstalledCli);
  };

  const getSupervisorIdFallback = (): string => {
    return repo.listSessions()[0]?.supervisorAgentId ?? firstInstalledCli;
  };

  const buildCurrentRoutingPool = (
    supervisorId: string = getSupervisorIdFallback()
  ): RoutingPoolSummary => {
    const policy = repo.getModelRoutingPolicy();
    const providers = repo.listProviders(true);
    const agents = orchestrator.getAgents(supervisorId);
    return summarizeRoutingPool({
      supervisorAgentId: supervisorId,
      agents,
      providers,
      policy,
    });
  };

  // ==========================================================================
  // 健康检查与全量初始化
  // ==========================================================================

  app.get('/api/health', (c) => {
    return c.json({ ok: true, timestamp: Date.now(), protocolVersion: PROTOCOL_VERSION });
  });

  app.get('/api/logs/recent', (c) => {
    const rawLines = Number(c.req.query('lines') ?? 200);
    const maxLines = Number.isFinite(rawLines) ? Math.min(1000, Math.max(1, Math.floor(rawLines))) : 200;
    return c.json(readRecentKernelLogs(maxLines));
  });

  app.get('/api/bootstrap', (c) => {
    const requestedId = c.req.query('sessionId');
    if (!requestedId && c.req.query('timeline') === '1') workbench.initialize();
    const summary = resolveActiveSession(requestedId);
    const activeSession = repo.getSessionDetail(summary.id, c.req.query('timeline') === '1' ? {} : undefined);
    if (!activeSession) {
      return errorJson(c, 500, '无法初始化激活会话');
    }

    const cliStore = scanner.getCachedCliStore();
    const providers = repo.listProviders(true);
    const customAgents = repo.listCustomAgents();
    const agents = scanner.buildAgentsList({
      cliStore,
      customAgents,
      providers,
      supervisorAgentId: summary.supervisorAgentId,
    });

    const routingPolicy = repo.getModelRoutingPolicy();
    const routingPool = summarizeRoutingPool({
      supervisorAgentId: summary.supervisorAgentId,
      agents,
      providers,
      policy: routingPolicy,
    });

    const payload: BootstrapPayload = {
      activeSession,
      sessions: repo.listSessions(),
      agents,
      cliStore,
      skills: skillManager.listSkills(),
      providers,
      customAgents,
      memories: repo.listMemoriesByWorkspace(summary.workspacePath),
      workspacePath: summary.workspacePath,
      routingPolicy,
      routingPool,
    };
    return c.json(payload);
  });

  // ==========================================================================
  // 智能体扫描与 CLI 一键安装商店
  // ==========================================================================

  app.get('/api/agents', (c) => {
    const cliStore = scanner.getCachedCliStore();
    const agents = orchestrator.getAgents(getSupervisorIdFallback());
    return c.json({ agents, cliStore });
  });

  app.post('/api/agents/scan', async (c) => {
    const cliStore = await scanner.scanCliTools();
    await quotaTracker.refreshAll(repo.listProviders(false), repo.listCustomAgents());
    const agents = orchestrator.getAgents(getSupervisorIdFallback());
    broadcast({ type: 'AGENTS_UPDATED', agents, cliStore });
    void localRelayScanner
      .scan({
        providers: repo.listProviders(true),
        cliModelOverrides: repo.getCliModelOverrides(),
        force: true,
      })
      .catch(() => {});
    return c.json({ agents, cliStore });
  });

  app.post('/api/agents/quota/refresh', async (c) => {
    await quotaTracker.refreshAll(repo.listProviders(false), repo.listCustomAgents());
    const cliStore = scanner.getCachedCliStore();
    const agents = orchestrator.getAgents(getSupervisorIdFallback());
    broadcast({ type: 'AGENTS_UPDATED', agents, cliStore });
    return c.json({ ok: true, agents });
  });

  app.get('/api/cli-store', (c) => {
    return c.json({ cliStore: scanner.getCachedCliStore() });
  });

  app.post('/api/cli-store/:id/install', (c) => {
    const cliId = c.req.param('id');
    void cliInstaller.installCli(cliId, {
      onProgress: (progress) => {
        broadcast({ type: 'CLI_INSTALL_PROGRESS', payload: progress });
      },
      onCompleted: (cliStore) => {
        const agents = orchestrator.getAgents(getSupervisorIdFallback());
        broadcast({ type: 'AGENTS_UPDATED', agents, cliStore });
      },
    });
    return c.json({ ok: true, cliId });
  });

  // ==========================================================================
  // 会话管理 (Sessions)
  // ==========================================================================

  const withPluginUsage=async (board:ReturnType<ProjectWorkbench['overview']>)=>{
    const pending = board.projects.flatMap(card=>card.merges);
    const rows = await liveDeliveries(pending.flatMap(m=>{
      const run=repo.getManagedRun(m.runId);
      return run && run.sessionId===m.sessionId ? [run] : [];
    }));
    const allowed = new Set(rows.filter(r=>r.integration==='pending').map(r=>r.runId));
    for (const card of board.projects) {
      card.pluginUsage=plugins.usage(card.path);
      card.merges=card.merges.filter(m=>allowed.has(m.runId));
    }
    return board;
  };
  app.get('/api/workbench', async (c) => {
    c.header('Cache-Control', 'no-store');
    return c.json(await withPluginUsage(workbench.overview()));
  });
  app.patch('/api/workbench', async (c) => {
    const action = actionSchema.safeParse(await c.req.json().catch(() => null));
    if (!action.success) return errorJson(c, 400, '工作台操作无效');
    try { return c.json(await withPluginUsage(workbench.change(action.data))); }
    catch (err) { return errorJson(c, 409, err instanceof Error ? err.message : '无法更新标签'); }
  });
  app.get('/api/sessions/:id/draft', (c) => {
    const id = c.req.param('id');
    if (!repo.getSessionById(id)) return errorJson(c, 404, '会话不存在');
    c.header('Cache-Control', 'no-store');
    return c.json(workbench.draft(id));
  });
  app.put('/api/sessions/:id/draft', async (c) => {
    const body = await c.req.json().catch(() => null);
    try { return c.json(workbench.saveDraft(c.req.param('id'), body)); }
    catch (err) { return errorJson(c, 409, err instanceof Error ? err.message : '无法保存草稿'); }
  });

  app.get('/api/sessions', (c) => {
    return c.json({ sessions: repo.listSessions() });
  });

  app.post('/api/sessions', async (c) => {
    const body = (await c.req.json().catch(() => ({}))) as CreateSessionRequest;
    const title = sessionTitleOf(body.title, true);
    if (!title.ok) return errorJson(c, 400, title.error, 'INVALID_SESSION');
    const summary = repo.createSession({ ...body, title: title.title }, defaultWorkspacePath, firstInstalledCli);
    const detail = repo.getSessionDetail(summary.id, c.req.query('timeline') === '1' ? {} : undefined);
    if (!detail) {
      return errorJson(c, 500, '创建会话失败');
    }
    broadcast({ type: 'SESSION_UPDATED', session: summary });
    return c.json({ session: detail }, 201);
  });

  app.get('/api/sessions/:id/timeline', (c) => {
    const before = c.req.query('before');
    const after = c.req.query('after');
    if ((before !== undefined && after !== undefined) || [before, after].some(id => id !== undefined && (!id || id.length > 256))) {
      return errorJson(c, 400, '历史分页参数无效');
    }
    const page = repo.timeline(c.req.param('id'), { before, after });
    if (!page) return errorJson(c, 409, '历史定位已失效，请回到最新消息');
    c.header('Cache-Control', 'no-store');
    return c.json(page);
  });

  app.get('/api/sessions/:id/original-instruction', (c) => {
    const runId = c.req.query('runId');
    if (!runId) return errorJson(c, 400, '缺少任务编号');
    c.header('Cache-Control', 'no-store');
    return c.json({ text: repo.originalInstruction(c.req.param('id'), runId) });
  });

  app.get('/api/sessions/:id', (c) => {
    const sessionId = c.req.param('id');
    const detail = repo.getSessionDetail(sessionId, c.req.query('timeline') === '1' ? {} : undefined);
    if (!detail) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }
    return c.json({ session: detail });
  });

  app.patch('/api/sessions/:id', async (c) => {
    const sessionId = c.req.param('id');
    const body = (await c.req.json().catch(() => ({}))) as UpdateSessionRequest;
    const title = sessionTitleOf(body.title, false);
    if (!title.ok) return errorJson(c, 400, title.error, 'INVALID_SESSION');
    if (body.workspacePath !== undefined && body.workspacePath !== repo.getSessionById(sessionId)?.workspacePath) {
      return errorJson(c, 409, '不可移动原会话，请打开另一个项目或新建会话');
    }
    const updated = repo.updateSession(sessionId, { ...body, title: title.title });
    if (!updated) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }
    broadcast({ type: 'SESSION_UPDATED', session: updated });

    if (body.supervisorAgentId !== undefined) {
      const agents = orchestrator.getAgents(updated.supervisorAgentId);
      broadcast({
        type: 'AGENTS_UPDATED',
        agents,
        cliStore: scanner.getCachedCliStore(),
      });
    }
    return c.json({ session: updated });
  });

  app.delete('/api/sessions/:id', (c) => {
    const sessionId = c.req.param('id');
    const deleted = repo.deleteSession(sessionId);
    if (!deleted) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }
    workbench.forget(sessionId);
    orchestrator.cleanupSessionState(sessionId);
    if (sessionId && !sessionId.includes('/') && !sessionId.includes('\\') && !sessionId.includes('..')) {
      const uploadsBase = path.resolve(getAgentHubRootDir(), 'uploads');
      const sessionUploadsDir = path.resolve(uploadsBase, sessionId);
      if (sessionUploadsDir.startsWith(`${uploadsBase}${path.sep}`)) {
        void fs.promises.rm(sessionUploadsDir, { recursive: true, force: true }).catch(() => {});
      }
      void worktreeManager.cleanupSessionWorktrees(sessionId).catch(() => {});
    }
    return c.json({ ok: true });
  });

  // ==========================================================================
  // 群聊消息、附件上传与文件下载
  // ==========================================================================

  app.post('/api/sessions/:id/messages', async (c) => {
    const sessionId = c.req.param('id');
    const body = (await c.req.json().catch(() => null)) as SendMessageRequest | null;
    if (!body || typeof body.content !== 'string' || !body.content.trim()) {
      return errorJson(c, 400, '消息内容不能为空', 'INVALID_MESSAGE');
    }
    if (!repo.getSessionById(sessionId)) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }
    const explicit=body.skillName?.trim() || body.content.match(/\/skill:([^\s]+)/i)?.[1];
    if (explicit && !skillManager.matchAndLoadSkill('',explicit,repo.getSessionById(sessionId)!.workspacePath)) {
      return errorJson(c,409,'本项目未启用该技能，请在 Skill / MCP 核对授权。');
    }
    const message = await orchestrator.handleUserMessage(sessionId, body);
    return c.json({ message }, 201);
  });

  app.post('/api/sessions/:id/compact', async (c) => {
    const sessionId = c.req.param('id');
    if (!repo.getSessionById(sessionId)) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }
    const result = await orchestrator.compactSessionHistory(sessionId, { force: true });
    return c.json(result);
  });

  app.get('/api/sessions/:id/history/search', async (c) => {
    const sessionId = c.req.param('id');
    if (!repo.getSessionById(sessionId)) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }
    const q = (c.req.query('q') ?? '').trim();
    const dateHint = (c.req.query('dateHint') ?? '').trim() || undefined;
    const crossSession = c.req.query('crossSession') !== 'false';
    const limitParam = Number(c.req.query('limit') ?? 10);
    const limit = Number.isFinite(limitParam) ? Math.min(20, Math.max(1, limitParam)) : 10;
    const result = await orchestrator.searchConversationHistory({
      sessionId,
      query: q,
      dateHint,
      includeCrossSession: crossSession,
      limit,
    });
    return c.json(result);
  });

  app.get('/api/messages/:id/detail', async (c) => {
    const messageId = c.req.param('id');
    const radiusParam = Number(c.req.query('radius') ?? 1);
    const neighborRadius = Number.isFinite(radiusParam) ? Math.min(5, Math.max(0, radiusParam)) : 1;
    const detail = await orchestrator.readHistoryMessage({ messageId, neighborRadius });
    if (!detail.found) {
      return errorJson(c, 404, '未找到对应历史消息', 'MESSAGE_NOT_FOUND');
    }
    return c.json(detail);
  });

  app.get('/api/sessions/:id/context-packs', (c) => {
    const sessionId = c.req.param('id');
    if (!repo.getSessionById(sessionId)) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }
    const limitParam = Number(c.req.query('limit') ?? 20);
    const limit = Number.isFinite(limitParam) ? Math.min(100, Math.max(1, limitParam)) : 20;
    const packs = orchestrator.listSessionContextPacks(sessionId, limit);
    return c.json({ total: packs.length, packs });
  });

  app.post('/api/sessions/:id/uploads', async (c) => {
    const sessionId = c.req.param('id');
    if (!repo.getSessionById(sessionId)) {
      return errorJson(c, 404, '会话不存在', 'SESSION_NOT_FOUND');
    }

    // Files are streamed to disk under size and count limits, never buffered whole.
    let uploadedFiles: StagedUpload[];
    try {
      uploadedFiles = await receiveMultipartUploads(c.req.raw, uploadManager.ensureSessionUploadDir(sessionId));
    } catch (err) {
      if (err instanceof UploadRejectedError) return c.json({ error: err.message, code: err.code }, err.status);
      throw err;
    }

    if (uploadedFiles.length === 0) {
      return errorJson(c, 400, '未接收到上传文件', 'NO_FILE_UPLOADED');
    }

    const savedAttachments: Attachment[] = [];
    try {
      for (const file of uploadedFiles) {
        savedAttachments.push(await uploadManager.saveStagedUpload({ sessionId, ...file }));
      }
    } finally {
      await Promise.all(uploadedFiles.map(file => fs.promises.rm(file.tempPath, { force: true })));
    }

    return c.json(
      {
        attachment: savedAttachments[0],
        attachments: savedAttachments,
      },
      201
    );
  });

  app.get('/api/uploads/:sessionId/:filename', async (c) => {
    const sessionId = c.req.param('sessionId');
    const filename = c.req.param('filename');
    const resolved = uploadManager.resolveUploadFilePath(sessionId, filename);
    if (!resolved) {
      return errorJson(c, 404, '附件不存在或路径非法', 'FILE_NOT_FOUND');
    }

    const data = await fs.promises.readFile(resolved.filePath);
    return new Response(data, {
      status: 200,
      headers: {
        'Content-Type': resolved.mimeType,
        'Content-Length': String(data.length),
        'Cache-Control': 'private, max-age=3600',
      },
    });
  });

  // ==========================================================================
  // 两阶段方案审批门禁 & 线程干预
  // ==========================================================================

  app.get('/api/sessions/:id/recoveries', async c => {
    const sessionId = c.req.param('id');
    if (!repo.getSessionById(sessionId)) return errorJson(c, 404, '会话不存在');
    c.header('Cache-Control', 'no-store');
    const recoveries = await orchestrator.recoveryPreviews(sessionId);
    if (c.req.header('X-Delivery-View') !== '1') return c.json(recoveries);
    const session = repo.getSessionById(sessionId);
    const deliveries = await liveDeliveries(repo.listManagedRuns(sessionId)
      .filter(r => (r.workspaceKey ?? r.workspace) === session?.workspacePath));
    return c.json({recoveries, deliveries});
  });

  app.get('/api/sessions/:id/project-insights', c => {
    c.header('Cache-Control','no-store');
    const session = repo.getSessionById(c.req.param('id'));
    if (!session) return errorJson(c, 404, '会话不存在');
    return c.json(projectInsights(session.workspacePath, repo.listSessions(), repo.listManagedRuns()));
  });

  app.get('/api/deliveries/pending', async c => {
    c.header('Cache-Control', 'no-store');
    const sessions = new Map(repo.listSessions().map(s => [s.id,s.workspacePath]));
    return c.json((await liveDeliveries(repo.listManagedRuns().filter(r => sessions.get(r.sessionId) === (r.workspaceKey ?? r.workspace))))
      .filter(d => d.attention));
  });

  app.post('/api/sessions/:id/deliveries/:runId/check', async c => {
    try {
      return c.json(await orchestrator.checkDelivery(c.req.param('id'), c.req.param('runId'), await c.req.json()));
    } catch (e) {
      return errorJson(c, 409, e instanceof Error ? e.message : '核对失败', 'DELIVERY_CONFLICT');
    }
  });

  app.post('/api/sessions/:id/recoveries/:runId', async c => {
    const body = await c.req.json().catch(() => null);
    if (!body) return errorJson(c, 400, '缺少恢复操作');
    try {
      return c.json(await orchestrator.confirmRecovery(c.req.param('id'), c.req.param('runId'), body));
    } catch (error) {
      return errorJson(c, 409, error instanceof Error ? error.message : '请重新核对现场', 'RECOVERY_CONFLICT');
    }
  });

  app.get('/api/sessions/:id/plan/:planId/teams', c => {
    c.header('Cache-Control','no-store');
    try { return c.json(teamCatalog(orchestrator.teamContext(c.req.param('id'),c.req.param('planId')))); }
    catch (err) { return errorJson(c,409,err instanceof Error ? err.message : '当前方案不可用'); }
  });
  app.post('/api/sessions/:id/plan/:planId/teams', async c => {
    const raw=await c.req.text();
    if (Buffer.byteLength(raw)>16384) return errorJson(c,400,'模板不能超过 16 KiB');
    try {
      const value:unknown=JSON.parse(raw);
      return c.json(previewTeam(orchestrator.teamContext(c.req.param('id'),c.req.param('planId')),value));
    } catch (err) { return errorJson(c,400,err instanceof Error ? err.message : '模板无效'); }
  });

  app.get('/api/sessions/:id/plan/:planId/dispatch-preview', c => {
    c.header('Cache-Control','no-store');
    try {
      return c.json(orchestrator.dispatchPreview(c.req.param('id'),c.req.param('planId')));
    } catch {
      return errorJson(c,409,'无法读取待确认方案，请刷新会话。');
    }
  });

  app.post('/api/sessions/:id/plan/approve', async (c) => {
    const sessionId = c.req.param('id');
    const body = (await c.req.json().catch(() => null)) as PlanApproveRequest | null;
    if (!body?.planId) {
      return errorJson(c, 400, '缺少 planId', 'INVALID_PLAN_REQUEST');
    }
    try {
      await orchestrator.approvePlan(sessionId, body);
      return c.json({ ok: true });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return errorJson(c, 404, msg);
    }
  });

  app.post('/api/sessions/:id/plan/revise', async (c) => {
    const sessionId = c.req.param('id');
    const body = (await c.req.json().catch(() => null)) as PlanReviseRequest | null;
    if (!body?.planId || !body.feedback?.trim()) {
      return errorJson(c, 400, '请提供有效的修改意见', 'INVALID_REVISE_REQUEST');
    }
    try {
      await orchestrator.revisePlan(sessionId, body);
      return c.json({ ok: true });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return errorJson(c, 404, msg);
    }
  });

  app.post('/api/sessions/:id/plan/cancel', async (c) => {
    const sessionId = c.req.param('id');
    const body = (await c.req.json().catch(() => null)) as PlanCancelRequest | null;
    if (!body?.planId) {
      return errorJson(c, 400, '缺少 planId', 'INVALID_CANCEL_REQUEST');
    }
    try {
      await orchestrator.cancelPlan(sessionId, body);
      return c.json({ ok: true });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return errorJson(c, 404, msg);
    }
  });

  app.post('/api/sessions/:id/stop-all', async (c) => {
    const sessionId = c.req.param('id');
    await orchestrator.stopAll(sessionId);
    return c.json({ ok: true });
  });

  app.post('/api/threads/:id/intervene', async (c) => {
    const threadId = c.req.param('id');
    const body = (await c.req.json().catch(() => null)) as InterveneThreadRequest | null;
    if (!body?.action) {
      return errorJson(c, 400, '缺少干预动作 action', 'INVALID_INTERVENE');
    }
    try {
      const thread = await orchestrator.interveneThread(threadId, body);
      return c.json({ ok: true, thread });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      return errorJson(c, 404, msg);
    }
  });

  // ==========================================================================
  // Skill 技能库管理
  // ==========================================================================

  app.get('/api/sessions/:id/enabled-skills', c => {
    const session=repo.getSessionById(c.req.param('id'));
    if(!session)return errorJson(c,404,'会话不存在');
    c.header('Cache-Control','no-store');
    return c.json({skills:skillManager.listSkills(session.workspacePath).filter(s=>s.enabled).map(s=>({...s,content:''}))});
  });
  app.get('/api/sessions/:id/plugins', c => {
    const id=c.req.param('id');
    if (!repo.getSessionById(id)) return errorJson(c,404,'会话不存在');
    c.header('Cache-Control','no-store');
    return c.json(plugins.catalog(id));
  });
  app.patch('/api/sessions/:id/plugins', async c => {
    const body:unknown=await c.req.json().catch(()=>null);
    try { return c.json(plugins.change(c.req.param('id'),body)); }
    catch(err) { return errorJson(c,409,err instanceof Error?err.message:'权限变更失败'); }
  });

  app.get('/api/skills', (c) => {
    return c.json({ skills: skillManager.listSkills() });
  });

  app.post('/api/skills', async (c) => {
    const body = (await c.req.json().catch(() => null)) as UpsertSkillRequest | null;
    if (!body || !body.name?.trim() || typeof body.content !== 'string') {
      return errorJson(c, 400, '技能名称和内容不能为空', 'INVALID_SKILL');
    }
    const skill = skillManager.upsertSkill(body);
    const skills = skillManager.listSkills();
    broadcast({ type: 'SKILLS_UPDATED', skills });
    return c.json({ skill, skills });
  });

  app.post('/api/skills/import', async (c) => {
    const body = (await c.req.json().catch(() => null)) as ImportSkillRequest | null;
    if (!body?.filename?.trim() || typeof body.content !== 'string') {
      return errorJson(c, 400, '请提供有效的 Markdown 文件名与内容', 'INVALID_IMPORT_SKILL');
    }
    const skill = skillManager.importSkill(body);
    const skills = skillManager.listSkills();
    broadcast({ type: 'SKILLS_UPDATED', skills });
    return c.json({ skill, skills });
  });

  app.delete('/api/skills/:id', (c) => {
    const skillId = c.req.param('id');
    const ok = skillManager.deleteSkill(skillId);
    if (!ok) {
      return errorJson(c, 404, 'Skill 不存在', 'SKILL_NOT_FOUND');
    }
    const skills = skillManager.listSkills();
    broadcast({ type: 'SKILLS_UPDATED', skills });
    return c.json({ ok: true, skills });
  });

  // ==========================================================================
  // 第三方模型服务商 & 自定义 API 虚拟群成员
  // ==========================================================================

  app.get('/api/providers', (c) => {
    return c.json({
      providers: repo.listProviders(true),
      customAgents: repo.listCustomAgents(),
    });
  });

  app.post('/api/providers', async (c) => {
    const body = (await c.req.json().catch(() => null)) as
      | (UpsertProviderRequest & { isVerified?: boolean })
      | null;
    if (!body?.name?.trim() || !body.baseUrl?.trim()) {
      return errorJson(c, 400, '服务商名称与 Base URL 不能为空', 'INVALID_PROVIDER');
    }
    let provider;
    try {
      provider = repo.upsertProvider(body);
    } catch (err) {
      if (err instanceof ProviderKeyRequiredError) return errorJson(c, 400, err.message, 'API_KEY_REQUIRED');
      throw err;
    }
    const providers = repo.listProviders(true);
    const customAgents = repo.listCustomAgents();
    await quotaTracker.refreshProviders(repo.listProviders(false), customAgents);

    broadcast({ type: 'PROVIDERS_UPDATED', providers, customAgents });
    broadcast({
      type: 'AGENTS_UPDATED',
      agents: orchestrator.getAgents(getSupervisorIdFallback()),
      cliStore: scanner.getCachedCliStore(),
    });
    return c.json({ provider, providers });
  });

  app.delete('/api/providers/:id', async (c) => {
    const providerId = c.req.param('id');
    const ok = repo.deleteProvider(providerId);
    if (!ok) {
      return errorJson(c, 404, '服务商不存在', 'PROVIDER_NOT_FOUND');
    }
    const providers = repo.listProviders(true);
    const customAgents = repo.listCustomAgents();
    await quotaTracker.refreshProviders(repo.listProviders(false), customAgents);

    broadcast({ type: 'PROVIDERS_UPDATED', providers, customAgents });
    broadcast({
      type: 'AGENTS_UPDATED',
      agents: orchestrator.getAgents(getSupervisorIdFallback()),
      cliStore: scanner.getCachedCliStore(),
    });
    return c.json({ ok: true, providers, customAgents });
  });

  app.post('/api/providers/test', async (c) => {
    const body = (await c.req.json().catch(() => null)) as TestProviderRequest | null;
    if (!body?.baseUrl?.trim()) {
      return errorJson(c, 400, 'Base URL 不能为空', 'INVALID_TEST_REQUEST');
    }

    const plan = planProviderTest(body, (id) => repo.getProviderRawById(id));
    if (!plan.ok) return c.json(plan.result);
    const result = await providerRouter.testAndFetchModels(body, plan.apiKey);
    return c.json(result);
  });

  app.post('/api/custom-agents', async (c) => {
    const body = (await c.req.json().catch(() => null)) as CreateCustomAgentRequest | null;
    if (!body?.name?.trim() || !body.displayName?.trim() || !body.providerId || !body.modelId) {
      return errorJson(c, 400, '自定义成员信息不完整', 'INVALID_CUSTOM_AGENT');
    }
    if (!repo.getProviderRawById(body.providerId)) {
      return errorJson(c, 404, '关联的模型服务商不存在', 'PROVIDER_NOT_FOUND');
    }

    const customAgent = repo.upsertCustomAgent(body);
    const providers = repo.listProviders(true);
    const customAgents = repo.listCustomAgents();
    await quotaTracker.refreshProviders(repo.listProviders(false), customAgents);

    broadcast({ type: 'PROVIDERS_UPDATED', providers, customAgents });
    broadcast({
      type: 'AGENTS_UPDATED',
      agents: orchestrator.getAgents(getSupervisorIdFallback()),
      cliStore: scanner.getCachedCliStore(),
    });
    return c.json({ customAgent, customAgents });
  });

  app.delete('/api/custom-agents/:id', (c) => {
    const agentId = c.req.param('id');
    const ok = repo.deleteCustomAgent(agentId);
    if (!ok) {
      return errorJson(c, 404, '自定义成员不存在', 'CUSTOM_AGENT_NOT_FOUND');
    }
    const providers = repo.listProviders(true);
    const customAgents = repo.listCustomAgents();

    broadcast({ type: 'PROVIDERS_UPDATED', providers, customAgents });
    broadcast({
      type: 'AGENTS_UPDATED',
      agents: orchestrator.getAgents(getSupervisorIdFallback()),
      cliStore: scanner.getCachedCliStore(),
    });
    return c.json({ ok: true, customAgents });
  });

  // ==========================================================================
  // 成本感知分层模型路由策略与三级仿真演练 (Model Routing Policy & Simulation)
  // ==========================================================================

  app.get('/api/routing-policy', (c) => {
    const supervisorId = getSupervisorIdFallback();
    const policy = repo.getModelRoutingPolicy();
    const pool = buildCurrentRoutingPool(supervisorId);
    return c.json({ policy, pool });
  });

  app.put('/api/routing-policy', async (c) => {
    const body = (await c.req.json().catch(() => null)) as UpdateModelRoutingPolicyRequest | null;
    if (!body || typeof body !== 'object') {
      return errorJson(c, 400, '无效的路由策略请求载荷', 'INVALID_ROUTING_POLICY');
    }

    if (body.manualFallback) {
      const fb = body.manualFallback;
      if (!fb.modelId?.trim()) {
        return errorJson(c, 400, '手工兜底模型 ID 不能为空', 'INVALID_MANUAL_FALLBACK');
      }
      if (fb.targetKind === 'api' && (!fb.providerId || !repo.getProviderRawById(fb.providerId))) {
        return errorJson(c, 404, '手工兜底关联的模型服务商不存在', 'PROVIDER_NOT_FOUND');
      }
    }

    const policy = repo.saveModelRoutingPolicy(body);
    const pool = buildCurrentRoutingPool();
    broadcast({ type: 'ROUTING_POLICY_UPDATED', policy, pool });
    return c.json({ policy, pool });
  });

  app.post('/api/routing-policy/simulate', async (c) => {
    const body = (await c.req.json().catch(() => null)) as SimulateRoutingRequest | null;
    const supervisorId = getSupervisorIdFallback();
    const stored = repo.getModelRoutingPolicy();
    const effectivePolicy = body?.policy
      ? {
          ...stored,
          ...body.policy,
          ...(body.policy.manualFallback !== undefined
            ? { manualFallback: body.policy.manualFallback }
            : {}),
        }
      : stored;

    const providers = repo.listProviders(true);
    const agents = orchestrator.getAgents(supervisorId);
    const pool = summarizeRoutingPool({
      supervisorAgentId: supervisorId,
      agents,
      providers,
      policy: effectivePolicy,
    });
    const report = simulateWorkerRoutingCascade({
      supervisorAgentId: supervisorId,
      agents,
      providers,
      policy: effectivePolicy,
    });

    return c.json({ report, policy: effectivePolicy, pool });
  });

  app.get('/api/routing-policy/dispatch-logs', (c) => {
    const rawLimit = Number(c.req.query('limit') || 30);
    const limit = Number.isFinite(rawLimit)
      ? Math.max(1, Math.min(100, Math.round(rawLimit)))
      : 30;
    const sessionId = c.req.query('sessionId')?.trim() || undefined;
    return c.json({ logs: orchestrator.listRecentDispatchTranscripts(limit, sessionId) });
  });

  app.delete('/api/routing-policy/dispatch-logs', (c) => {
    const sessionId = c.req.query('sessionId')?.trim() || undefined;
    const deleted = repo.clearDispatchTranscripts(sessionId);
    return c.json({ ok: true, deleted });
  });

  app.get('/api/telemetry/token-efficiency', (c) => {
    const sessionId = c.req.query('sessionId')?.trim() || undefined;
    return c.json(orchestrator.getTokenEfficiencySummary(sessionId));
  });

  app.get('/api/office3d/diy-config', (c) => {
    return c.json({ config: repo.getOffice3DDiyConfig() });
  });

  app.put('/api/office3d/diy-config', async (c) => {
    const body = (await c.req.json().catch(() => null)) as Partial<Office3DDiyConfig> | null;
    if (!body || typeof body !== 'object') {
      return errorJson(c, 400, '无效的 3D 工作室 DIY 配置', 'INVALID_OFFICE3D_DIY_CONFIG');
    }
    const config = repo.saveOffice3DDiyConfig(body);
    return c.json({ config });
  });

  // ==========================================================================
  // 本地智能代理 / 中转程序扫描与受控导入 (Magpie / CC Switch / 本地代理)
  // ==========================================================================

  app.get('/api/local-relays', async (c) => {
    const snapshot = await localRelayScanner.scan({
      providers: repo.listProviders(true),
      cliModelOverrides: repo.getCliModelOverrides(),
      force: !localRelayScanner.getCachedSnapshot(),
    });
    return c.json(snapshot);
  });

  app.post('/api/local-relays/scan', async (c) => {
    quotaTracker.probeLocalCliModels();
    const snapshot = await localRelayScanner.scan({
      providers: repo.listProviders(true),
      cliModelOverrides: repo.getCliModelOverrides(),
      force: true,
    });
    const supervisorId = getSupervisorIdFallback();
    const agents = orchestrator.getAgents(supervisorId);
    const pool = buildCurrentRoutingPool(supervisorId);
    broadcast({ type: 'AGENTS_UPDATED', agents, cliStore: scanner.getCachedCliStore() });
    broadcast({
      type: 'ROUTING_POLICY_UPDATED',
      policy: repo.getModelRoutingPolicy(),
      pool,
    });
    return c.json(snapshot);
  });

  app.post('/api/local-relays/import', async (c) => {
    const body = (await c.req.json().catch(() => null)) as ImportLocalRelayRequest | null;
    if (!body?.relayId?.trim()) {
      return errorJson(c, 400, '缺少本地中转程序 ID', 'INVALID_LOCAL_RELAY_IMPORT');
    }

    const upsertPayload = await localRelayScanner.resolveImportPayload({
      relayId: body.relayId.trim(),
      channelId: body.channelId?.trim(),
      providerName: body.providerName?.trim(),
      selectedModel: body.selectedModel?.trim(),
    });
    if (!upsertPayload) {
      return errorJson(c, 404, '未找到可导入的本地中转通道或端点配置', 'LOCAL_RELAY_NOT_FOUND');
    }

    const provider = repo.upsertProvider({
      ...upsertPayload,
      isVerified: true,
    });
    const providers = repo.listProviders(true);
    const customAgents = repo.listCustomAgents();
    await quotaTracker.refreshProviders(repo.listProviders(false), customAgents);

    if (body.setAsManualFallback) {
      const fbModel = provider.selectedModel || provider.models[0] || '';
      if (fbModel) {
        repo.saveModelRoutingPolicy({
          manualFallback: {
            targetKind: 'api',
            providerId: provider.id,
            modelId: fbModel,
            label: provider.name,
          },
        });
      }
    }

    const routingPolicy = repo.getModelRoutingPolicy();
    const routingPool = buildCurrentRoutingPool();
    const agents = orchestrator.getAgents(getSupervisorIdFallback());

    broadcast({ type: 'PROVIDERS_UPDATED', providers, customAgents });
    broadcast({ type: 'AGENTS_UPDATED', agents, cliStore: scanner.getCachedCliStore() });
    broadcast({ type: 'ROUTING_POLICY_UPDATED', policy: routingPolicy, pool: routingPool });

    const snapshot = await localRelayScanner.scan({
      providers,
      cliModelOverrides: repo.getCliModelOverrides(),
      force: false,
    });
    return c.json({
      provider,
      providers,
      routingPolicy,
      routingPool,
      snapshot,
    });
  });

  registerConsentRoutes(app, {
    consents: repo.consents,
    onSourcesChanged: () => {
      localRelayScanner.forget();
      quotaTracker.probeLocalCliModels();
    },
  });

  app.put('/api/local-relays/cli-override', async (c) => {
    const body = (await c.req.json().catch(() => null)) as SetCliModelOverrideRequest | null;
    if (!body?.agentId?.trim()) {
      return errorJson(c, 400, '缺少目标 CLI 智能体 ID', 'INVALID_CLI_OVERRIDE');
    }

    const cliModelOverrides = repo.setCliModelOverride(
      body.agentId.trim(),
      body.modelId === null ? null : body.modelId?.trim() || null
    );
    if (!body.modelId || !body.modelId.trim()) {
      quotaTracker.probeLocalCliModels();
    }

    const supervisorId = getSupervisorIdFallback();
    const agents = orchestrator.getAgents(supervisorId);
    const pool = buildCurrentRoutingPool(supervisorId);
    broadcast({ type: 'AGENTS_UPDATED', agents, cliStore: scanner.getCachedCliStore() });
    broadcast({
      type: 'ROUTING_POLICY_UPDATED',
      policy: repo.getModelRoutingPolicy(),
      pool,
    });

    const snapshot = await localRelayScanner.scan({
      providers: repo.listProviders(true),
      cliModelOverrides,
      force: false,
    });
    return c.json({ cliModelOverrides, agents, pool, snapshot });
  });

  // ==========================================================================
  // 只读代码工作树与文件预览 (Workspace Tree & File Preview)
  // ==========================================================================

  const resolveWorkspaceRootForQuery = (sessionId?: string, threadId?: string): {
    rootPath: string;
    changedFiles: unknown[];
  } => {
    if (threadId) {
      const thr = repo.getThreadById(threadId);
      if (thr) {
        const sess = repo.getSessionById(thr.sessionId);
        const candidate =
          thr.worktreePath && fs.existsSync(thr.worktreePath)
            ? thr.worktreePath
            : sess?.workspacePath || defaultWorkspacePath;
        return {
          rootPath: candidate,
          changedFiles: thr.receipt?.files ?? [],
        };
      }
    }
    if (sessionId) {
      const sess = repo.getSessionById(sessionId);
      if (sess?.workspacePath) {
        return { rootPath: sess.workspacePath, changedFiles: [] };
      }
    }
    const fallbackSess = repo.listSessions()[0];
    return {
      rootPath: fallbackSess?.workspacePath || defaultWorkspacePath,
      changedFiles: [],
    };
  };

  app.get('/api/workspace/tree', (c) => {
    const sessionId = c.req.query('sessionId');
    const threadId = c.req.query('threadId');
    const { rootPath, changedFiles } = resolveWorkspaceRootForQuery(sessionId, threadId);
    const nodes = buildWorkspaceTree(rootPath, 4, 300);
    return c.json({
      rootPath,
      nodes,
      changedFiles,
    });
  });

  // ==========================================================================
  // AST 代码骨架索引与精准查档 (Repo Map / Symbol / References)
  // ==========================================================================

  // Index routes read source code: an explicit workspacePath must be a project the kernel already knows.
  app.use('/api/repo/*', async (c, next) => {
    const requested = [c.req.query('workspacePath')];
    if (c.req.method === 'POST') {
      const body = (await c.req.json().catch(() => null)) as { workspacePath?: unknown } | null;
      requested.push(typeof body?.workspacePath === 'string' ? body.workspacePath : undefined);
    }
    const known = [defaultWorkspacePath, ...repo.listSessions().map((s) => s.workspacePath)];
    for (const value of requested) {
      if (value?.trim() && !isKnownWorkspace(value.trim(), known)) {
        return errorJson(c, 403, '只能访问已打开的项目目录', 'WORKSPACE_FORBIDDEN');
      }
    }
    await next();
  });

  const resolveRepoTargetWorkspace = (sessionId?: string, explicitWorkspace?: string): string => {
    if (explicitWorkspace?.trim()) {
      return path.resolve(explicitWorkspace.trim());
    }
    return resolveWorkspaceRootForQuery(sessionId).rootPath;
  };

  app.get('/api/repo/status', (c) => {
    const workspace = resolveRepoTargetWorkspace(
      c.req.query('sessionId'),
      c.req.query('workspacePath')
    );
    return c.json(orchestrator.getRepoIndexStatus(workspace));
  });

  app.post('/api/repo/index', async (c) => {
    const body = (await c.req.json().catch(() => ({}))) as {
      sessionId?: string;
      workspacePath?: string;
      force?: boolean;
    };
    const workspace = resolveRepoTargetWorkspace(
      body.sessionId ?? c.req.query('sessionId'),
      body.workspacePath ?? c.req.query('workspacePath')
    );
    const result = await orchestrator.indexWorkspaceRepo(workspace, Boolean(body.force));
    return c.json({
      schemaVersion: repo.getSchemaVersion(),
      ...result,
    });
  });

  app.get('/api/repo/map', async (c) => {
    const workspace = resolveRepoTargetWorkspace(
      c.req.query('sessionId'),
      c.req.query('workspacePath')
    );
    const focusDir = c.req.query('focusDir') ?? undefined;
    const query = c.req.query('query') ?? undefined;
    const maxCharsParam = Number(c.req.query('maxChars') ?? 6000);
    const maxChars = Number.isFinite(maxCharsParam) ? maxCharsParam : 6000;
    const result = await orchestrator.getRepoMap({
      workspacePath: workspace,
      focusDir,
      query,
      maxChars,
    });
    return c.json(result);
  });

  app.get('/api/repo/symbols/search', async (c) => {
    const q = (c.req.query('q') ?? '').trim();
    if (!q) {
      return errorJson(c, 400, '缺少查询关键词参数 q', 'MISSING_QUERY');
    }
    const workspace = resolveRepoTargetWorkspace(
      c.req.query('sessionId'),
      c.req.query('workspacePath')
    );
    const kind = c.req.query('kind') ?? undefined;
    const filePrefix = c.req.query('filePrefix') ?? undefined;
    const limitParam = Number(c.req.query('limit') ?? 15);
    const limit = Number.isFinite(limitParam) ? limitParam : 15;
    const result = await orchestrator.findSymbol({
      workspacePath: workspace,
      query: q,
      kind,
      filePrefix,
      limit,
    });
    return c.json(result);
  });

  app.get('/api/repo/symbol/body', async (c) => {
    const filePath = (c.req.query('file') ?? '').trim();
    if (!filePath) {
      return errorJson(c, 400, '缺少文件路径参数 file', 'MISSING_FILE');
    }
    const workspace = resolveRepoTargetWorkspace(
      c.req.query('sessionId'),
      c.req.query('workspacePath')
    );
    const symbolName = c.req.query('symbol') ?? undefined;
    const startRaw = c.req.query('startLine');
    const endRaw = c.req.query('endLine');
    const ctxRaw = c.req.query('contextLines');
    const startLine = startRaw !== undefined && Number.isFinite(Number(startRaw)) ? Number(startRaw) : undefined;
    const endLine = endRaw !== undefined && Number.isFinite(Number(endRaw)) ? Number(endRaw) : undefined;
    const contextLines = ctxRaw !== undefined && Number.isFinite(Number(ctxRaw)) ? Number(ctxRaw) : undefined;
    const result = await orchestrator.readSymbolBody({
      workspacePath: workspace,
      filePath,
      symbolName,
      startLine,
      endLine,
      contextLines,
    });
    if (!result.found) {
      const status = result.error?.includes('禁止') ? 403 : 404;
      return errorJson(c, status, result.error || '未找到目标源码片段', 'SYMBOL_NOT_FOUND');
    }
    return c.json(result);
  });

  app.get('/api/repo/references', async (c) => {
    const symbolName = (c.req.query('symbol') ?? '').trim();
    if (!symbolName) {
      return errorJson(c, 400, '缺少符号名称参数 symbol', 'MISSING_SYMBOL');
    }
    const workspace = resolveRepoTargetWorkspace(
      c.req.query('sessionId'),
      c.req.query('workspacePath')
    );
    const limitParam = Number(c.req.query('limit') ?? 30);
    const limit = Number.isFinite(limitParam) ? limitParam : 30;
    const result = await orchestrator.findReferences({
      workspacePath: workspace,
      symbolName,
      limit,
    });
    return c.json(result);
  });

  app.get('/api/repo/blueprint', async (c) => {
    const workspace = resolveRepoTargetWorkspace(
      c.req.query('sessionId'),
      c.req.query('workspacePath')
    );
    const force = c.req.query('force') === 'true';
    const result = await orchestrator.getProjectBlueprint({
      workspacePath: workspace,
      force,
    });
    return c.json(result);
  });

  app.post('/api/repo/context-pack', async (c) => {
    const body = (await c.req.json().catch(() => null)) as {
      sessionId?: string;
      threadId?: string;
      workspacePath?: string;
      taskTitle?: string;
      executionSpec?: string;
      targetFiles?: string[];
      siblingTargetFiles?: string[];
      maxChars?: number;
    } | null;
    if (!body || typeof body.taskTitle !== 'string' || !body.taskTitle.trim()) {
      return errorJson(c, 400, '缺少任务标题 taskTitle', 'MISSING_TASK_TITLE');
    }
    const activeSession = resolveActiveSession(body.sessionId);
    const result = await orchestrator.buildTaskContextPack({
      sessionId: activeSession.id,
      threadId: body.threadId,
      workspacePath: body.workspacePath ?? activeSession.workspacePath,
      taskTitle: body.taskTitle.trim(),
      executionSpec: body.executionSpec ?? '',
      targetFiles: Array.isArray(body.targetFiles) ? body.targetFiles : [],
      siblingTargetFiles: Array.isArray(body.siblingTargetFiles)
        ? body.siblingTargetFiles
        : undefined,
      maxChars: body.maxChars,
    });
    return c.json(result);
  });

  app.get('/api/workspace/file', async (c) => {
    const relPath = (c.req.query('path') ?? '').trim();
    const sessionId = c.req.query('sessionId');
    const threadId = c.req.query('threadId');
    if (!relPath) {
      return errorJson(c, 400, '缺少文件路径参数 path', 'MISSING_PATH');
    }
    if (path.isAbsolute(relPath) || relPath.split(/[\\/]/).includes('..')) {
      return errorJson(c, 403, '禁止越权访问工作区之外的路径', 'PATH_FORBIDDEN');
    }
    if (isSensitiveRelPath(relPath)) {
      return errorJson(c, 403, '安全策略禁止读取敏感配置文件', 'SENSITIVE_FILE_BLOCKED');
    }

    const { rootPath } = resolveWorkspaceRootForQuery(sessionId, threadId);
    const resolvedRoot = path.resolve(rootPath);
    const targetPath = path.resolve(resolvedRoot, relPath);
    const relCheck = path.relative(resolvedRoot, targetPath);
    if (!relCheck || relCheck.startsWith('..') || path.isAbsolute(relCheck)) {
      return errorJson(c, 403, '禁止越权访问工作区之外的路径', 'PATH_FORBIDDEN');
    }
    if (await resolvesOutside(resolvedRoot, targetPath)) {
      return errorJson(c, 403, '禁止越权访问工作区之外的路径', 'PATH_FORBIDDEN');
    }

    try {
      const lstat = await fs.promises.lstat(targetPath);
      if (lstat.isSymbolicLink() || !lstat.isFile()) {
        return errorJson(c, 404, '目标文件不存在或不可预览', 'FILE_NOT_FOUND');
      }
      const maxBytes = 40 * 1024;
      const buf = await fs.promises.readFile(targetPath);
      const truncated = buf.length > maxBytes;
      const content = buf.subarray(0, maxBytes).toString('utf8');
      return c.json({
        path: relPath.replace(/\\/g, '/'),
        content,
        truncated,
      });
    } catch {
      return errorJson(c, 404, '文件不存在或无法读取', 'FILE_NOT_FOUND');
    }
  });

  const WORKSPACE_ASSET_MIME_BY_EXT: Record<string, string> = {
    '.png': 'image/png',
    '.jpg': 'image/jpeg',
    '.jpeg': 'image/jpeg',
    '.webp': 'image/webp',
    '.gif': 'image/gif',
    '.bmp': 'image/bmp',
    '.avif': 'image/avif',
    '.svg': 'image/svg+xml',
    '.html': 'text/html; charset=utf-8',
    '.htm': 'text/html; charset=utf-8',
    '.pdf': 'application/pdf',
  };

  app.get('/api/workspace/asset', async (c) => {
    const relPath = (c.req.query('path') ?? '').trim();
    const sessionId = c.req.query('sessionId');
    const threadId = c.req.query('threadId');
    if (!relPath) {
      return errorJson(c, 400, '缺少文件路径参数 path', 'MISSING_PATH');
    }
    if (path.isAbsolute(relPath) || relPath.split(/[\\/]/).includes('..')) {
      return errorJson(c, 403, '禁止越权访问工作区之外的路径', 'PATH_FORBIDDEN');
    }
    if (isSensitiveRelPath(relPath)) {
      return errorJson(c, 403, '安全策略禁止读取敏感配置文件', 'SENSITIVE_FILE_BLOCKED');
    }

    const ext = path.extname(relPath).toLowerCase();
    const mimeType = WORKSPACE_ASSET_MIME_BY_EXT[ext];
    if (!mimeType) {
      return errorJson(c, 403, '仅允许预览图片、SVG、HTML 或 PDF 资产文件', 'UNSUPPORTED_ASSET_TYPE');
    }

    const { rootPath } = resolveWorkspaceRootForQuery(sessionId, threadId);
    const resolvedRoot = path.resolve(rootPath);
    const targetPath = path.resolve(resolvedRoot, relPath);
    const relCheck = path.relative(resolvedRoot, targetPath);
    if (!relCheck || relCheck.startsWith('..') || path.isAbsolute(relCheck)) {
      return errorJson(c, 403, '禁止越权访问工作区之外的路径', 'PATH_FORBIDDEN');
    }
    if (await resolvesOutside(resolvedRoot, targetPath)) {
      return errorJson(c, 403, '禁止越权访问工作区之外的路径', 'PATH_FORBIDDEN');
    }

    try {
      const lstat = await fs.promises.lstat(targetPath);
      if (lstat.isSymbolicLink() || !lstat.isFile()) {
        return errorJson(c, 404, '目标资产不存在或不可访问', 'FILE_NOT_FOUND');
      }
      if (lstat.size > 10 * 1024 * 1024) {
        return errorJson(c, 403, '资产文件超过 10MB 预览上限', 'FILE_TOO_LARGE');
      }
      const data = await fs.promises.readFile(targetPath);
      return new Response(data, {
        status: 200,
        headers: {
          'Content-Type': mimeType,
          'Content-Length': String(data.length),
          'X-Content-Type-Options': 'nosniff',
          'Cache-Control': 'private, max-age=60',
        },
      });
    } catch {
      return errorJson(c, 404, '资产文件不存在或无法读取', 'FILE_NOT_FOUND');
    }
  });

  // ==========================================================================
  // 项目长期记忆 (Memories)
  // ==========================================================================

  app.get('/api/memories', (c) => {
    const workspacePath = c.req.query('workspacePath');
    const memories = workspacePath
      ? repo.listMemoriesByWorkspace(workspacePath)
      : repo.listAllMemories();
    return c.json({ memories });
  });

  app.post('/api/memories', async (c) => {
    const body = (await c.req.json().catch(() => null)) as UpsertMemoryRequest | null;
    if (!body || !body.workspacePath?.trim() || !body.ruleSummary?.trim()) {
      return errorJson(c, 400, '工作区路径与记忆内容不能为空', 'INVALID_MEMORY');
    }
    const memory = repo.upsertMemory({
      id: body.id,
      workspacePath: body.workspacePath.trim(),
      ruleSummary: body.ruleSummary.trim(),
      category: body.category,
      pinned: body.pinned,
    });
    broadcast({ type: 'MEMORY_ADDED', memory });
    const memories = repo.listMemoriesByWorkspace(memory.workspacePath);
    return c.json({ memory, memories });
  });

  app.patch('/api/memories/:id', async (c) => {
    const memoryId = c.req.param('id');
    const existing = repo.getMemoryById(memoryId);
    if (!existing) {
      return errorJson(c, 404, '记忆条目不存在', 'MEMORY_NOT_FOUND');
    }
    const body = (await c.req.json().catch(() => null)) as Partial<UpsertMemoryRequest> | null;
    if (!body || typeof body !== 'object') {
      return errorJson(c, 400, '无效的记忆更新请求', 'INVALID_MEMORY_PATCH');
    }
    const memory = repo.upsertMemory({
      id: existing.id,
      workspacePath: existing.workspacePath,
      ruleSummary:
        typeof body.ruleSummary === 'string' && body.ruleSummary.trim()
          ? body.ruleSummary.trim()
          : existing.ruleSummary,
      category: body.category ?? existing.category,
      pinned: body.pinned !== undefined ? body.pinned : existing.pinned,
    });
    broadcast({ type: 'MEMORY_ADDED', memory });
    const memories = repo.listMemoriesByWorkspace(memory.workspacePath);
    return c.json({ memory, memories });
  });

  app.delete('/api/memories/:id', (c) => {
    const memoryId = c.req.param('id');
    const ok = repo.deleteMemory(memoryId);
    if (!ok) {
      return errorJson(c, 404, '记忆条目不存在', 'MEMORY_NOT_FOUND');
    }
    return c.json({ ok: true });
  });

  // ==========================================================================
  // 静态前端 UI 托管（桌面端或单进程生产运行模式）
  // ==========================================================================
  const resolvedUiDistRaw = options?.uiDistDir || process.env.AGENT_OFFICE_UI_DIST;
  if (resolvedUiDistRaw) {
    const uiRootDir = path.resolve(resolvedUiDistRaw);
    const indexHtmlPath = path.join(uiRootDir, 'index.html');
    if (fs.existsSync(indexHtmlPath)) {
      const cspFor = uiContentSecurityPolicies(uiRootDir);
      app.get('*', (c) => {
        const reqPath = c.req.path || '/';
        if (reqPath === '/api' || reqPath.startsWith('/api/') || reqPath === '/ws' || reqPath.startsWith('/ws/')) {
          return c.notFound();
        }

        let decodedPath: string;
        try {
          decodedPath = decodeURIComponent(reqPath);
        } catch {
          return c.text('Bad Request', 400);
        }

        const relPath = decodedPath.replace(/^\/+/, '');
        const candidatePath =
          relPath === '' ? indexHtmlPath : path.resolve(uiRootDir, relPath);

        // 防止目录穿越越权读取 uiRootDir 外部文件
        if (candidatePath !== uiRootDir && !candidatePath.startsWith(`${uiRootDir}${path.sep}`)) {
          return c.text('Forbidden', 403);
        }

        let targetFile = candidatePath;
        const isExistingFile =
          fs.existsSync(targetFile) && fs.statSync(targetFile).isFile();

        if (!isExistingFile) {
          if (path.posix.extname(decodedPath)) {
            return c.notFound();
          }
          targetFile = indexHtmlPath;
        }

        const ext = path.extname(targetFile).toLowerCase();
        const contentType = STATIC_MIME_TYPES[ext] ?? 'application/octet-stream';
        const isHtml = ext === '.html';
        const cacheControl = isHtml
          ? 'no-cache, no-store, must-revalidate'
          : 'public, max-age=31536000, immutable';

        const data = fs.readFileSync(targetFile);
        return c.body(data, 200, {
          'Content-Type': contentType,
          'Cache-Control': cacheControl,
          'Content-Security-Policy': cspFor(targetFile),
        });
      });
    }
  }

  // ==========================================================================
  // HTTP Server & /ws WebSocket 网关启动
  // ==========================================================================

  const httpServer = createAdaptorServer({ fetch: app.fetch }) as http.Server;
  const requests = trackRequests(httpServer);
  const wss = new WebSocketServer({ noServer: true, handleProtocols: () => SOCKET_PROTOCOL });

  wss.on('connection', (socket: WebSocket) => {
    const clientCtx: WsClientContext = { socket };
    wsClients.add(clientCtx);
    let resumed = false;

    socket.on('message', (raw) => {
      try {
        const parsed = JSON.parse(raw.toString('utf8')) as WsClientEvent;
        if (parsed.type === 'SUBSCRIBE_SESSION') {
          if (typeof parsed.sessionId !== 'string' || !parsed.sessionId) return;
          clientCtx.subscribedSessionId = parsed.sessionId;
          // A snapshot on this socket precedes subsequent live changes. Never broadcast it to other windows.
          // Only the first reconnect subscription may request it; heartbeats remain cheap.
          if (parsed.resume === true && !resumed) {
            resumed = true;
            const sessionId = parsed.sessionId;
            const cursor = parsed.timeline;
            const end = typeof cursor?.end === 'string' && cursor.end.length <= 256 ? cursor.end : undefined;
            const detail = repo.getSessionDetail(sessionId, cursor ? { end } : undefined);
            const history = detail?.history;
            const order = history && detail?.messages.map(m => m.id);
            // The receiving window reconstructs this exact order. Missing IDs represent deletions.
            if (history && detail && cursor?.known) {
              detail.messages = detail.messages.filter(m => cursor.known[m.id] !== history.versions[m.id]);
            }
            const event: WsServerEvent = { type:'SESSION_RESUMED', sessionId, detail, order };
            socket.send(JSON.stringify(event));
          }
        } else if (parsed.type === 'PTY_INPUT') {
          orchestrator.handlePtyInput(parsed.threadId, parsed.data);
        } else if (parsed.type === 'PTY_RESIZE') {
          orchestrator.handlePtyResize(parsed.threadId, parsed.cols, parsed.rows);
        }
      } catch {
        // 忽略非法客户端帧
      }
    });

    socket.on('error', (err) => {
      appendKernelLog('WARN', 'WS', 'WebSocket 客户端连接异常', err);
    });

    socket.on('close', () => {
      wsClients.delete(clientCtx);
    });
  });

  httpServer.on('upgrade', (request: http.IncomingMessage, socket: Duplex, head: Buffer) => {
    // Node hands the raw socket over without its own error listener; a client that resets
    // the connection during the handshake must not become an uncaught error.
    socket.on('error', (err) => appendKernelLog('WARN', 'WS', 'WebSocket 握手连接中断', err));
    const status = access.checkUpgrade(request);
    if (status !== 101) {
      socket.end('HTTP/1.1 ' + status + ' Rejected\r\nConnection: close\r\nContent-Length: 0\r\n\r\n');
      return;
    }
    wss.handleUpgrade(request, socket, head, ws => wss.emit('connection', ws, request));
  });
  try {
    httpServer.listen(port, '127.0.0.1');
    await once(httpServer, 'listening');
    const address = httpServer.address();
    if (!address || typeof address === 'string') throw new Error('监听端口不可用');
    port = address.port;
  } catch (error) {
    httpServer.close();
    wss.close();
    await orchestrator.shutdown();
    db.close();
    throw error;
  }

  return {
    app,
    port,
    get sessionToken() { return access.token; },
    repo,
    mcpServer,
    orchestrator,
    close: async () => {
      await orchestrator.shutdown();
      // Bounded: connections a client still holds (even one that never sent a request) cannot hold the exit.
      await closeHttpServer(httpServer, wss, requests);
      wsClients.clear();
      db.close();
    },
  };
}
