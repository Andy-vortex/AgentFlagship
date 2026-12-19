import { execFileSync } from 'node:child_process';
import { realpathSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import type { SQLOutputValue } from 'node:sqlite';
import type { RunEvidence } from '../supervisor/run-evidence.js';
import { type ModelRoutingPolicy, type PlanPayload, type ProjectMemoryCategory } from '@agent-office/shared';

export interface RepoFileRecord {
  id: string;
  workspacePath: string;
  relPath: string;
  language: string;
  sizeBytes: number;
  lineCount: number;
  mtimeMs: number;
  contentHash: string;
  importsCount: number;
  exportsCount: number;
  summary: string;
  indexedAt: number;
}

export interface RepoSymbolRecord {
  id: string;
  workspacePath: string;
  relPath: string;
  name: string;
  qualifiedName: string;
  kind: string;
  signature: string;
  startLine: number;
  endLine: number;
  exported: boolean;
  docSummary: string;
}

export interface RepoEdgeRecord {
  id: string;
  workspacePath: string;
  sourceRelPath: string;
  targetSpecifier: string;
  resolvedRelPath: string | null;
  importedNames: string[];
  kind: string;
}

export interface RepoIndexStats {
  workspacePath: string;
  fileCount: number;
  symbolCount: number;
  edgeCount: number;
  lastIndexedAt: number | null;
}

export interface ProjectBlueprintModuleInfo {
  name: string;
  fileCount: number;
  entries: string[];
}

export interface ProjectBlueprintRecord {
  workspacePath: string;
  techStack: string[];
  packageManager: string;
  scripts: Record<string, string>;
  moduleMap: ProjectBlueprintModuleInfo[];
  conventions: string[];
  blueprintMarkdown: string;
  sourceFingerprint: string;
  updatedAt: number;
}

export interface ContextPackRecord {
  id: string;
  sessionId: string;
  threadId: string | null;
  workspacePath: string;
  taskTitle: string;
  targetFiles: string[];
  forbiddenFiles: string[];
  dependencyFiles: string[];
  packText: string;
  estimatedTokens: number;
  createdAt: number;
}

export type TokenTelemetryPhase = 'planning' | 'worker' | 'rework';

export interface TaskTokenTelemetryRecord {
  id: string;
  sessionId: string;
  threadId: string | null;
  agentId: string;
  agentName: string;
  modelId: string;
  phase: TokenTelemetryPhase;
  attempt: number;
  promptTokens: number;
  completionTokens: number;
  cachedPromptTokens: number;
  staticPrefixTokens: number;
  contextPackTokens: number;
  reworkWasteTokens: number;
  savedDiagChars: number;
  prefixHash: string;
  createdAt: number;
}

export interface TokenEfficiencyPhaseBreakdown {
  phase: TokenTelemetryPhase;
  calls: number;
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
}

export interface TokenEfficiencySummary {
  sessionId?: string;
  totalCalls: number;
  totalTokens: number;
  promptTokens: number;
  completionTokens: number;
  cachedPromptTokens: number;
  staticPrefixTokens: number;
  cacheablePrefixRatio: number;
  prefixRepeatHits: number;
  planningTokens: number;
  workerTokens: number;
  reworkWasteTokens: number;
  reworkWasteRatio: number;
  avgContextPackTokens: number;
  totalSavedDiagChars: number;
  byPhase: TokenEfficiencyPhaseBreakdown[];
  recent: TaskTokenTelemetryRecord[];
}

export function normalizeMemoryCategory(raw: unknown): ProjectMemoryCategory {
  if (raw === 'preference' || raw === 'architecture' || raw === 'pitfall' || raw === 'experience') {
    return raw;
  }
  return 'experience';
}

export function normalizeMemoryKey(text: string): string {
  return text.trim().toLowerCase().replace(/[\s,，。、；;：:！!？?`'"()（）]/g, '');
}

export type DbRow = Record<string, SQLOutputValue>;

export const MAX_PERSISTED_LOG_SNAPSHOT_CHARS = 16_000;

export const MAX_OLD_THREAD_LOG_SNAPSHOT_CHARS = 4_000;

export const MAX_DISPATCH_TRANSCRIPTS = 50;

export const MAX_TRANSCRIPT_PROMPT_CHARS = 4_000;

export const MAX_TRANSCRIPT_SYSTEM_CHARS = 1_500;

export function trimLogTail(raw: string | undefined, maxChars = MAX_PERSISTED_LOG_SNAPSHOT_CHARS): string {
  if (!raw) return '';
  return raw.length > maxChars ? raw.slice(-maxChars) : raw;
}

export function asString(val: SQLOutputValue | undefined, fallback = ''): string {
  return typeof val === 'string' ? val : fallback;
}

export function asOptionalString(val: SQLOutputValue | undefined): string | undefined {
  return typeof val === 'string' && val.length > 0 ? val : undefined;
}

export function asNumber(val: SQLOutputValue | undefined, fallback = 0): number {
  if (typeof val === 'number') return val;
  if (typeof val === 'bigint') return Number(val);
  return fallback;
}

export function safeParseJson<T>(raw: SQLOutputValue | undefined, fallback: T): T {
  if (typeof raw !== 'string' || raw.trim().length === 0) {
    return fallback;
  }
  try {
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

/**
 * 将 API Key 脱敏处理（例如 sk-****1234）
 */
export function maskApiKey(apiKey: string): string {
  const trimmed = apiKey.trim();
  if (!trimmed) return '';
  if (trimmed.length <= 8) {
    return `${trimmed.slice(0, 2)}****`;
  }
  const prefix = trimmed.slice(0, Math.min(4, trimmed.length - 4));
  const suffix = trimmed.slice(-4);
  return `${prefix}****${suffix}`;
}

export interface ManagedRunSnapshot extends Partial<RunEvidence> {
  schemaVersion?: 1; revision?: number; interruptedPhase?: string; cancelled?: boolean;
  repository?: string; originalBranch?: string; workspaceKey?: string; supervisorId?: string; allowAutoPublish?: boolean;
  runId?: string; sessionId: string; workspace: string; phase: string; threadIds: string[]; goal: string;
  planId?: string; revisionCount?: number; originMessageId?: string; attachmentIds?: string[];
  tasks?: PlanPayload['proposedTasks']; policy?: ModelRoutingPolicy; disablePrerequisites?: boolean;
  team?: PlanPayload['team'];
  dispatchDecisions?: PlanPayload['dispatchDecisions'];
  lockedAgentIds?: Record<string, string>;
  candidateBranch?: string; candidatePath?: string; candidateSha?: string; originalSha?: string; summary?: string;
}

/** 仅在审批时取证。非 Git、分离 HEAD 或读取失败仍可走原派发流程。 */
export function approvalWorkspace(workspaceKey: string): Pick<ManagedRunSnapshot, 'workspace' | 'repository' | 'originalBranch' | 'originalSha'> {
  let workspace = workspaceKey;
  try {
    // The native resolver matches fs/promises realpath in RunIntegration, which also expands
    // Windows short names such as RUNNER~1; the JavaScript one keeps them.
    workspace = realpathSync.native(workspaceKey);
    const output = execFileSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir', 'HEAD', '--symbolic-full-name', 'HEAD'], {
      cwd: workspace, encoding: 'utf8', timeout: 5000, stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true,
    });
    const [commonDir, originalSha, originalBranch] = output.trimEnd().split(/\r?\n/);
    if (isAbsolute(commonDir) && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(originalSha) && originalBranch?.startsWith('refs/heads/')) {
      return { workspace, repository: realpathSync.native(commonDir), originalBranch, originalSha };
    }
  } catch { /* 无法核实基线时不补造审批证据 */ }
  return { workspace };
}

/** 基于 SQLite 的完整持久化仓库 */
export type TimelineCursor = { before?: string; after?: string; end?: string };

export const MODEL_ROUTING_POLICY_KEY = 'model_routing_policy';

export const CLI_MODEL_OVERRIDES_KEY = 'cli_model_overrides';

export const OFFICE3D_DIY_CONFIG_KEY = 'office3d_diy_config';
