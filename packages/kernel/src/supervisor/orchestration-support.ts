import { type RecoveryInspection } from './run-recovery.js';
import type { RunAttempt, RunEvidence } from './run-evidence.js';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import {
  type Attachment,
  type ComplexityAssessment,
  type ModelRoutingPolicy,
  type ProposedTask,
  type SkillItem,
  type ThinkingLevel,
  type WsServerEvent,
} from '@agent-office/shared';
import type { KernelRepository } from '../db/repository.js';
import { RepoIndexer } from '../indexer/repo-indexer.js';
import type { ProviderRouter } from '../providers/provider-router.js';
import type { PtyManager } from '../pty/pty-manager.js';
import { WorktreeManager, type WorktreeContext } from '../pty/worktree-manager.js';
import type { CliScanner } from '../scanner/cli-scanner.js';
import { type ModelQuotaTracker } from '../scanner/model-quota-tracker.js';
import type { UploadManager } from '../uploads/upload-manager.js';
import { RunIntegration } from '../pty/run-integration.js';
import { type TaskRunState } from './task-graph.js';
import type { SkillManager } from './skill-manager.js';
import type { CallEntry } from '@agent-office/shared';

export const runGitFile = promisify(execFile);

export interface ThreadRuntimeState {
  meter?:CallEntry;
  threadId: string;
  sessionId: string;
  agentId: string;
  worktreeCtx?: WorktreeContext;
  readbackBlobs?: Map<string,string>;
  abortController: AbortController;
  abortedByUser: boolean;
  /** 因执行超时被内核停止，区别于用户终止。 */
  timedOut?: boolean;
  paused: boolean;
  startedAt: number;
  exitCode: number | null;
  onClosed?: (code: number) => void;
  awaitingExit?: boolean;
  /** 超过确认时限仍有进程存活，已放弃等待：现场须隔离。 */
  exitAbandoned?: { reason: string; pids: number[] };
  closed?: Promise<void>;
  logBuffer: string;
  assistantOutput: string;
}

export interface RunBatchState {
  runId: string;
  sessionId: string;
  userGoal: string;
  threadIds: string[];
  feedbackEmitted: boolean;
  startedAt: number;
  streamMessageId?: string;
  streamTextByThread: Map<string, string>;
  lastStreamPersistAt: number;
  managed?: ManagedRun;
}

export interface ManagedRun {
  workspace: string;
  workspaceKey: string;
  disablePrerequisites?: boolean;
  policy: ModelRoutingPolicy;
  supervisorId: string;
  tasks: ProposedTask[];
  threads: Map<string, string>;
  states: Map<string, TaskRunState>;
  assessments: Map<string, ComplexityAssessment>;
  commits: Map<string, string>;
  locks: Map<string, string>;
  cancelled: boolean;
  finalizing: boolean;
  controller: AbortController;
  integration?: RunIntegration;
  prepareLock?: string;
  allowAutoPublish: boolean;
  evidence: Partial<RunEvidence> & { attempts: RunAttempt[] };
}

export interface DispatchPlanOptions {
  recovery?: RecoveryInspection;
  attachments?: Attachment[];
  runId?: string;
  prepareLock?: string;
  allowAutoPublish?: boolean;
  lockedAgentIds?: Record<string, string>;
  disablePrerequisites?: boolean;
}

export const ACTIVE_THREAD_STATUSES = new Set([
  'PENDING',
  'DISPATCHING',
  'RUNNING',
  'REVIEWING',
  'REWORKING',
]);

export const CLI_AGENT_ALIASES: Record<string, string> = {
  agy: 'antigravity',
  antigravity: 'antigravity',
  antigravitycli: 'antigravity',
  '反重力': 'antigravity',
  '反重力cli': 'antigravity',
  grok: 'grok',
  gork: 'grok',
  grokcli: 'grok',
  gorkcli: 'grok',
  cursor: 'cursor',
  cursoragent: 'cursor',
  'cursor-agent': 'cursor',
  cursorcli: 'cursor',
  codebuddy: 'codebuddy',
  workbuddy: 'codebuddy',
  cbc: 'codebuddy',
  '腾讯': 'codebuddy',
  gemini: 'gemini',
  geminicli: 'gemini',
  qwen: 'qwen',
  qwencode: 'qwen',
  tongyi: 'qwen',
  '千问': 'qwen',
  kimi: 'kimi',
  kimicode: 'kimi',
  moonshot: 'kimi',
  copilot: 'copilot',
  ghcopilot: 'copilot',
};

export const STREAM_JSON_CLI_IDS = new Set([
  'antigravity',
  'grok',
  'cursor',
  'codebuddy',
  'gemini',
  'qwen',
  'kimi',
  'copilot',
]);

/**
 * 识别不可重试的环境/配置致命错误，避免无意义返工 3 次刷屏
 */
export function isNonRetryableEnvFailure(
  exitCode: number,
  logs: string,
  durationMs: number
): string | null {
  const clean = (logs || '').replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '');
  const lower = clean.toLowerCase();

  if (clean.includes('[CLI 未安装]')) {
    return '目标 CLI 工具尚未安装';
  }
  if (clean.includes('[配置缺失]')) {
    return '缺少有效 API Key 或服务商配置';
  }
  if (lower.includes('database is not empty')) {
    return 'OpenCode 本地数据库状态异常 (Database is not empty)';
  }
  if (lower.includes('command not found') || lower.includes('enoent')) {
    return '找不到目标可执行命令或工作目录';
  }
  if (lower.includes('eacces') || lower.includes('permission denied')) {
    return '系统权限不足 (Permission Denied)';
  }
  if (
    lower.includes('invalid api key') ||
    lower.includes('authentication failed') ||
    lower.includes('unauthorized')
  ) {
    return '模型 API 鉴权失败，请检查配置凭据';
  }
  if (
    exitCode !== 0 &&
    durationMs < 3000 &&
    (lower.includes('unexpected error') || /\berror:\s+/i.test(clean))
  ) {
    const errLine = clean
      .split(/\r?\n/)
      .map((l) => l.trim())
      .find((l) => /error/i.test(l) && !l.startsWith('尝试轮次') && !l.startsWith('$ '));
    return errLine ? errLine.slice(0, 120) : `进程启动后快速异常退出 (code=${exitCode})`;
  }
  return null;
}

/** 判断是否需要拆分为主实现 + 验证核验双任务 */
export function shouldSplitVerificationTask(
  userGoal: string,
  attachments: Attachment[],
  extractedFiles: string[]
): boolean {
  if (attachments.length > 0 || extractedFiles.length > 0) return true;
  const trimmed = userGoal.trim();
  if (trimmed.length < 28) return false;
  return /(重构|实现|开发|新增|修复|测试|迁移|架构|组件|接口|页面|对接|构建|优化|spec|refactor|implement|build|fix|test)/i.test(
    trimmed
  );
}

/**
 * 根据目标 CLI 类型、思考强度档位与可选模型覆盖构造纯净无 MCP 的执行参数
 */
export function buildPurifiedCliArgs(
  agentId: string,
  prompt: string,
  executionDir: string,
  thinkingLevel: ThinkingLevel = 'medium',
  modelOverride?: string
): { args: string[]; envPatch: Record<string, string | undefined> } {
  const model = modelOverride?.trim();
  if (agentId === 'claude') {
    const args = [
      '-p',
      prompt,
      '--effort',
      thinkingLevel,
      '--permission-mode',
      'acceptEdits',
      '--output-format',
      'stream-json',
      '--verbose',
      '--include-partial-messages',

    ];
    if (model) {
      args.push('--model', model);
    }
    return {
      args,
      envPatch: { CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1' },
    };
  }
  if (agentId === 'codex') {
    const args = [
      'exec',
      '-c',
      `model_reasoning_effort=${thinkingLevel}`,

      '--sandbox',
      'workspace-write',
      '--skip-git-repo-check',
      '--cd',
      executionDir,
    ];
    if (model) {
      args.push('-m', model);
    }
    args.push(prompt);
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'opencode') {
    const args = ['run', '--format', 'json'];
    if (model) {
      args.push('-m', model);
    }
    args.push(prompt);
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'aider') {
    const args = [
      '--yes',
      '--no-auto-commits',
      '--no-pretty',
      '--stream',
      '--no-show-model-warnings',
    ];
    if (model) {
      args.push('--model', model);
    }
    args.push('--message', prompt);
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'antigravity') {
    const args = [
      '-p',
      prompt,
      '--output-format',
      'stream-json',

      '--effort',
      thinkingLevel,
      '--add-dir',
      executionDir,
    ];
    if (model) {
      args.push('--model', model);
    }
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'grok') {
    const args = ['-p', prompt, '--output-format', 'streaming-json'];
    if (model) {
      args.push('-m', model);
    }
    return {
      args,
      envPatch: { GROK_DISABLE_AUTOUPDATER: '1' },
    };
  }
  if (agentId === 'cursor') {
    const args = [
      '-p',
      '--output-format',
      'stream-json',
      '--stream-partial-output',


      '--workspace',
      executionDir,
    ];
    if (model) {
      args.push('--model', model);
    }
    args.push(prompt);
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'codebuddy') {
    const args = ['-p', prompt, '--output-format', 'stream-json'];
    if (model) {
      args.push('--model', model);
    }
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'gemini') {
    const args = ['-p', prompt, '--output-format', 'stream-json'];
    if (model) {
      args.push('-m', model);
    }
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'qwen') {
    const args = ['-p', prompt, '--output-format', 'stream-json'];
    if (model) {
      args.push('-m', model);
    }
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'kimi') {
    const args = ['-p', prompt, '--output-format', 'stream-json'];
    if (model) {
      args.push('-m', model);
    }
    return {
      args,
      envPatch: {},
    };
  }
  if (agentId === 'copilot') {
    const args = ['-p', prompt, '--output-format', 'json', '--no-ask-user'];
    if (model) {
      args.push('--model', model);
    }
    return {
      args,
      envPatch: {},
    };
  }
  return {
    args: [prompt],
    envPatch: {},
  };
}

export interface OrchestratorDeps {
  repo: KernelRepository;
  repoIndexer?: RepoIndexer;
  uploadManager: UploadManager;
  scanner: CliScanner;
  quotaTracker?: ModelQuotaTracker;
  ptyManager: PtyManager;
  worktreeManager: WorktreeManager;
  providerRouter: ProviderRouter;
  skillManager: SkillManager;
  plugins?: import('../mcp/plugin-registry.js').PluginRegistry;
  broadcast: (event: WsServerEvent) => void;
  getSupervisorMcpConfigPath: () => string | undefined;
}

export const SOURCE_CODE_FILE_RE =
  /\.(?:ts|tsx|js|jsx|mjs|cjs|py|go|rs|java|kt|swift|c|cpp|h|hpp|cs|rb|php|vue|svelte)$/i;

export function detectVerificationEvidence(logs: string): boolean {
  if (!logs) return false;
  return /(?:tsc\b|typecheck|vitest|jest\b|pytest\b|go\s+test|cargo\s+test|cargo\s+check|eslint\b|npm\s+run\s+(?:build|test|typecheck|lint|check)|pnpm\s+(?:-\w+\s+)*(?:build|test|typecheck|lint|check)|yarn\s+(?:build|test|typecheck|lint|check)|\d+\s+passed\b|0\s+errors?\b|✓\s+built\s+in)/i.test(
    logs
  );
}

export function stripSkillFrontmatter(raw: string): string {
  return raw.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n?/, '').trim();
}

export function prerequisiteSkillsSection(skills: SkillItem[]): string {
  if (skills.length === 0) return '';
  const blocks = skills.map((s) => `### ${s.name}\n${s.content.slice(0, 2200)}`);
  return `[前置技能规范（高优先级，先于具体领域规范执行）]\n${blocks.join('\n\n')}`;
}

export function buildWorkerPrerequisiteHint(skills: SkillItem[]): string {
  if (skills.length === 0) return '';
  const names = skills.map((s) => s.name).join('、');
  const bodies = skills
    .map((s) => `### ${s.name}\n${stripSkillFrontmatter(s.content).slice(0, 1800)}`)
    .join('\n\n');
  return `[前置工程纪律: ${names}]\n${bodies}`;
}

export function matchedSkillSection(skill: SkillItem | null): string {
  if (!skill) return '';
  return `[挂载 Skill: ${skill.name}]\n${skill.content.slice(0, 2500)}`;
}

/**
 * 从正在流式生成的规划 JSON 文本中增量提取已生成的 planMarkdown 正文，避免在群聊卡片暴露原始 JSON 骨架
 */
export function extractPartialPlanMarkdown(rawText: string): string {
  const match = /"planMarkdown"\s*:\s*"/.exec(rawText);
  if (!match) return '';
  let i = match.index + match[0].length;
  let out = '';
  while (i < rawText.length) {
    const ch = rawText[i];
    if (ch === '\\') {
      if (i + 1 >= rawText.length) break;
      const next = rawText[i + 1];
      if (next === 'n') out += '\n';
      else if (next === 'r') out += '\r';
      else if (next === 't') out += '\t';
      else if (next === '"') out += '"';
      else if (next === '\\') out += '\\';
      else if (next === '/') out += '/';
      else if (next === 'u' && i + 5 < rawText.length) {
        const hex = rawText.slice(i + 2, i + 6);
        const code = Number.parseInt(hex, 16);
        if (!Number.isNaN(code)) {
          out += String.fromCharCode(code);
          i += 6;
          continue;
        }
      } else {
        out += next;
      }
      i += 2;
      continue;
    }
    if (ch === '"') {
      break;
    }
    out += ch;
    i += 1;
  }
  return out;
}
