import { createHash, randomUUID } from 'node:crypto';
import type { DatabaseSync } from 'node:sqlite';
import {
  invisibleCommandCharacters,
  type ExternalSourceId,
  type WorkspaceCommand,
  type WorkspaceCommandRequest,
  type WorkspaceCommandStatus,
} from '@agent-office/shared';
import { isExternalSourceId } from '../scanner/external-sources.js';

export interface WorkspaceCommandSet {
  /** 工作区身份：与运行记录里的 workspaceKey 相同（会话的工作区路径） */
  workspaceKey: string;
  source: string;
  origin: string;
  commands: WorkspaceCommand[];
}

interface ApprovalRow {
  id: string;
  workspace_key: string;
  content_hash: string;
  source: string;
  origin: string;
  commands_json: string;
  status: WorkspaceCommandStatus;
  created_at: number;
  decided_at: number | null;
}

/**
 * 命令原文里有看不见的字符时，界面显示的和实际执行的可能不一样。这样的命令不登记、不请用户确认、
 * 也不执行，并说明原因。
 */
export class UnsafeWorkspaceCommandsError extends Error {
  constructor(readonly set: Pick<WorkspaceCommandSet, 'source' | 'commands'>, readonly command: WorkspaceCommand, readonly characters: string[]) {
    super(`${set.source} 里的命令“${command.name}”含有看不见的字符（${characters.join('、')}），`
      + '显示出来的和实际会执行的可能不一样，所以不会请你确认，也不会执行。请先删掉这些字符。');
    this.name = 'UnsafeWorkspaceCommandsError';
  }
}

/** 第一条含不可见字符的命令（名字或原文）；都没有时返回 null。 */
export function unsafeWorkspaceCommands(set: Pick<WorkspaceCommandSet, 'source' | 'commands'>): UnsafeWorkspaceCommandsError | null {
  for (const command of set.commands) {
    const characters = invisibleCommandCharacters(command.name + command.command);
    if (characters.length) return new UnsafeWorkspaceCommandsError(set, command, characters);
  }
  return null;
}

/** 内容哈希覆盖工作区、来源文件和每条命令的名字与原文；任何一项变化都会得到新的哈希。 */
export function workspaceCommandHash(set: Pick<WorkspaceCommandSet, 'workspaceKey' | 'source' | 'commands'>): string {
  const canonical = JSON.stringify([
    'agentoffice-workspace-commands/v1',
    set.workspaceKey,
    set.source,
    set.commands.map((c) => [c.name, c.command]),
  ]);
  return createHash('sha256').update(canonical).digest('hex');
}

function toRequest(row: ApprovalRow): WorkspaceCommandRequest {
  let commands: WorkspaceCommand[] = [];
  try {
    const parsed: unknown = JSON.parse(row.commands_json);
    if (Array.isArray(parsed)) {
      commands = parsed.filter((c): c is WorkspaceCommand =>
        !!c && typeof c === 'object' && typeof (c as WorkspaceCommand).name === 'string' &&
        typeof (c as WorkspaceCommand).command === 'string');
    }
  } catch {
    commands = [];
  }
  return {
    id: row.id,
    workspaceKey: row.workspace_key,
    source: row.source,
    origin: row.origin,
    commands,
    contentHash: row.content_hash,
    status: row.status,
    createdAt: Number(row.created_at),
    ...(row.decided_at !== null && row.decided_at !== undefined ? { decidedAt: Number(row.decided_at) } : {}),
  };
}

/**
 * 两类用户同意的唯一存储。没有记录即未同意。
 */
export class ConsentStore {
  constructor(private readonly db: DatabaseSync) {}

  // -------- 其他工具的配置来源 --------

  sourceGrants(): Map<ExternalSourceId, number> {
    const rows = this.db.prepare('SELECT source_id, granted_at FROM external_source_consents').all() as Array<{
      source_id: string;
      granted_at: number;
    }>;
    const grants = new Map<ExternalSourceId, number>();
    for (const row of rows) {
      if (isExternalSourceId(row.source_id)) grants.set(row.source_id, Number(row.granted_at));
    }
    return grants;
  }

  isSourceGranted(id: ExternalSourceId): boolean {
    return !!this.db.prepare('SELECT 1 FROM external_source_consents WHERE source_id = ?').get(id);
  }

  setSourceGranted(id: ExternalSourceId, granted: boolean): void {
    if (granted) {
      this.db
        .prepare('INSERT INTO external_source_consents (source_id, granted_at) VALUES (?, ?) ON CONFLICT(source_id) DO NOTHING')
        .run(id, Date.now());
    } else {
      this.db.prepare('DELETE FROM external_source_consents WHERE source_id = ?').run(id);
    }
  }

  // -------- 工作区命令 --------

  /**
   * 查询一组命令的状态；第一次遇到时登记为待确认。只有 approved 才允许执行。
   * 含不可见字符的命令不登记，抛出 UnsafeWorkspaceCommandsError。
   */
  checkCommands(set: WorkspaceCommandSet): WorkspaceCommandRequest {
    const unsafe = unsafeWorkspaceCommands(set);
    if (unsafe) throw unsafe;
    const contentHash = workspaceCommandHash(set);
    const existing = this.db
      .prepare('SELECT * FROM workspace_command_approvals WHERE workspace_key = ? AND content_hash = ?')
      .get(set.workspaceKey, contentHash) as ApprovalRow | undefined;
    if (existing) return toRequest(existing);
    const row: ApprovalRow = {
      id: randomUUID(),
      workspace_key: set.workspaceKey,
      content_hash: contentHash,
      source: set.source,
      origin: set.origin,
      commands_json: JSON.stringify(set.commands.map(({ name, command }) => ({ name, command }))),
      status: 'pending',
      created_at: Date.now(),
      decided_at: null,
    };
    this.db
      .prepare(
        `INSERT INTO workspace_command_approvals
          (id, workspace_key, content_hash, source, origin, commands_json, status, created_at, decided_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL)
         ON CONFLICT(workspace_key, content_hash) DO NOTHING`,
      )
      .run(row.id, row.workspace_key, row.content_hash, row.source, row.origin, row.commands_json, row.status, row.created_at);
    const stored = this.db
      .prepare('SELECT * FROM workspace_command_approvals WHERE workspace_key = ? AND content_hash = ?')
      .get(set.workspaceKey, contentHash) as unknown as ApprovalRow;
    return toRequest(stored);
  }

  /** 只读判断，不登记。 */
  isCommandSetApproved(set: Pick<WorkspaceCommandSet, 'workspaceKey' | 'source' | 'commands'>): boolean {
    if (unsafeWorkspaceCommands(set)) return false;
    const row = this.db
      .prepare("SELECT 1 FROM workspace_command_approvals WHERE workspace_key = ? AND content_hash = ? AND status = 'approved'")
      .get(set.workspaceKey, workspaceCommandHash(set));
    return !!row;
  }

  listCommandRequests(workspaceKey?: string): WorkspaceCommandRequest[] {
    const rows = (workspaceKey
      ? this.db.prepare('SELECT * FROM workspace_command_approvals WHERE workspace_key = ? ORDER BY created_at DESC').all(workspaceKey)
      : this.db.prepare('SELECT * FROM workspace_command_approvals ORDER BY created_at DESC').all()) as unknown as ApprovalRow[];
    return rows.map(toRequest);
  }

  getCommandRequest(id: string): WorkspaceCommandRequest | null {
    const row = this.db.prepare('SELECT * FROM workspace_command_approvals WHERE id = ?').get(id) as ApprovalRow | undefined;
    return row ? toRequest(row) : null;
  }

  /** 确认或拒绝；哈希必须与记录一致，否则不改动并返回 null。 */
  decideCommands(id: string, decision: 'approve' | 'refuse', contentHash: string): WorkspaceCommandRequest | null {
    const status: WorkspaceCommandStatus = decision === 'approve' ? 'approved' : 'refused';
    const result = this.db
      .prepare('UPDATE workspace_command_approvals SET status = ?, decided_at = ? WHERE id = ? AND content_hash = ?')
      .run(status, Date.now(), id, contentHash);
    return Number(result.changes) > 0 ? this.getCommandRequest(id) : null;
  }

  /** 撤销：删除记录。下次遇到同样的命令会重新征求同意。 */
  revokeCommands(id: string): boolean {
    const result = this.db.prepare('DELETE FROM workspace_command_approvals WHERE id = ?').run(id);
    return Number(result.changes) > 0;
  }
}
