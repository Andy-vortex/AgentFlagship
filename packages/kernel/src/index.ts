import { PluginRegistry } from './mcp/plugin-registry.js';
import path from 'node:path';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { DEFAULT_KERNEL_PORT } from '@agent-office/shared';
import { openKernelDatabase } from './db/kernel-database.js';
import { KernelRepository } from './db/repository.js';
import { AgentOfficeMcpServer } from './mcp/mcp-server.js';
import { ProviderRouter } from './providers/provider-router.js';
import { PtyManager } from './pty/pty-manager.js';
import { WorktreeManager } from './pty/worktree-manager.js';
import { CliScanner } from './scanner/cli-scanner.js';
import { readyFileFromArgv, writeReadyFile } from './ready-file.js';
import { startKernelServer } from './server.js';
import { Orchestrator } from './supervisor/orchestrator.js';
import { SkillManager } from './supervisor/skill-manager.js';
import { UploadManager } from './uploads/upload-manager.js';
import { appendKernelLog } from './utils/logger.js';

const __filename = fileURLToPath(import.meta.url);

process.on('uncaughtException', (err) => {
  appendKernelLog('ERROR', 'PROCESS', '捕获未处理异常 uncaughtException', err);
  console.error('[AgentFlagship Kernel] uncaughtException:', err);
});

process.on('unhandledRejection', (reason) => {
  appendKernelLog('ERROR', 'PROCESS', '捕获未处理 Promise 拒绝 unhandledRejection', reason);
  console.error('[AgentFlagship Kernel] unhandledRejection:', reason);
});

async function runStdioMcpMode(): Promise<void> {
  const db = openKernelDatabase();
  const repo = new KernelRepository(db);
  const uploadManager = new UploadManager(repo);
  const scanner = new CliScanner();
  await scanner.scanCliTools();
  const ptyManager = new PtyManager();
  const worktreeManager = new WorktreeManager();
  const providerRouter = new ProviderRouter(uploadManager);
  const skillManager = new SkillManager();
  const plugins = new PluginRegistry(db,repo,skillManager);

  const orchestrator = new Orchestrator({
    repo,
    uploadManager,
    scanner,
    ptyManager,
    worktreeManager,
    providerRouter,
    skillManager, plugins,
    broadcast: () => {
      // stdio 子进程模式下不向 stdout 输出非 MCP 帧
    },
    getSupervisorMcpConfigPath: () => undefined,
  });

  const mcpServer = new AgentOfficeMcpServer(orchestrator,plugins);
  await mcpServer.connectStdio();
}

async function main(): Promise<void> {
  if (process.argv.includes('--mcp-stdio')) {
    await runStdioMcpMode();
    return;
  }

  const port = Number(process.env.PORT || DEFAULT_KERNEL_PORT);
  const hostname = process.env.HOST || process.env.AGENT_OFFICE_HOST || '127.0.0.1';
  const uiDistDir = process.env.AGENT_OFFICE_UI_DIST || undefined;
  const devUi = process.argv.includes('--dev-ui');
  const kernel = await startKernelServer({
    devUi,
    port,
    hostname,
    workspacePath:
      process.env.AGENT_OFFICE_WORKSPACE || process.env.INIT_CWD || process.cwd(),
    mcpEntryPath: path.resolve(__filename),
    uiDistDir,
  });

  appendKernelLog(
    'INFO',
    'BOOT',
    `HTTP & WS 网关启动成功 http://${hostname}:${kernel.port}`,
    {
      port: kernel.port,
      entry: path.resolve(__filename),
      uiDistDir: uiDistDir ?? null,
    }
  );
  console.log(`[AgentFlagship Kernel] HTTP & WS 网关已启动: http://${hostname}:${kernel.port}`);
  console.log(`[AgentFlagship Kernel] WebSocket 端点: ws://${hostname}:${kernel.port}/ws`);
  if (uiDistDir) {
    console.log(`[AgentFlagship Kernel] 静态前端 UI 已托管: ${uiDistDir}`);
  }

  const readyFile = readyFileFromArgv(process.argv);
  if (readyFile) writeReadyFile(readyFile, { type: 'kernel-ready', port: kernel.port, token: kernel.sessionToken });
  if (process.send && !devUi) {
    process.send({ type: 'kernel-ready', port: kernel.port, token: kernel.sessionToken });
  } else if (devUi) {
    // Explicit web development only. Keep the secret out of stdout, argv and the Vite root.
    const dir = mkdtempSync(path.join(tmpdir(), 'af-dev-'));
    const file = path.join(dir, 'session');
    process.on('exit', () => rmSync(dir, { recursive: true, force: true }));
    writeFileSync(file, kernel.sessionToken, { mode: 0o600, flag: 'wx' });
    console.log('[AgentFlagship] 本机开发凭据文件（请勿分享）:', file);
  }
  const shutdown = async () => {
    appendKernelLog('INFO', 'BOOT', '收到退出信号，正在优雅关闭内核');
    await kernel.close();
    process.exit(0);
  };

  if (process.send && !devUi) process.once('disconnect', () => void shutdown());
  process.on('SIGINT', () => {
    void shutdown();
  });
  process.on('SIGTERM', () => {
    void shutdown();
  });
}

void main().catch((err) => {
  appendKernelLog('ERROR', 'BOOT', '内核启动失败', err);
  console.error('[AgentFlagship Kernel] 启动失败:', err);
  process.exit(1);
});
