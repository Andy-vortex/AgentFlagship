import type { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { z } from 'zod';
import { appendKernelLog } from '../utils/logger.js';

/** 被隔离的工作树：其中可能仍有进程存活，不得清理或复用。 */
export interface QuarantineEntry {
  path: string;
  /** 创建该工作树的原始仓库，用于日后回收时移除 git worktree 登记。 */
  workspacePath: string;
  branchName?: string;
  reason: string;
  pids: number[];
  at: number;
}

export interface QuarantineStore {
  /** 读取原始清单；存储损坏（例如 JSON 无法解析）时抛出异常，由调用方降级处理。 */
  read(): unknown;
  write(entries: QuarantineEntry[]): void;
}

const entrySchema = z.object({
  path: z.string().min(1),
  workspacePath: z.string().min(1),
  branchName: z.string().min(1).optional(),
  reason: z.string(),
  pids: z.array(z.number().int()),
  at: z.number(),
});

/** 隔离清单保存在 history.db 的 app_settings 键值表中，不改变数据库结构。 */
export const QUARANTINE_SETTINGS_KEY = 'worktree_quarantine:v1';

export function appSettingsQuarantineStore(db: DatabaseSync, key = QUARANTINE_SETTINGS_KEY): QuarantineStore {
  return {
    read() {
      const row = db.prepare('SELECT value_json FROM app_settings WHERE key = ?').get(key);
      if (!row) return [];
      return JSON.parse(String(row.value_json));
    },
    write(entries) {
      db.prepare('INSERT OR REPLACE INTO app_settings (key, value_json, updated_at) VALUES (?, ?, ?)')
        .run(key, JSON.stringify(entries), Date.now());
    },
  };
}

export function memoryQuarantineStore(): QuarantineStore {
  let value: unknown = [];
  return { read: () => value, write: (entries) => { value = entries; } };
}

const same = (a: string, b: string) => path.resolve(a) === path.resolve(b);

export class WorktreeQuarantine {
  /** 上一次已记录的读取问题；同一问题连续出现时只记一次日志，读取恢复正常后清空。 */
  private lastReadProblem: string | null = null;

  constructor(private readonly store: QuarantineStore = memoryQuarantineStore()) {}

  /**
   * 读取隔离清单。读取失败、内容损坏或不是数组时按空清单处理，无效条目被丢弃；
   * 这些情况都会写一条内核日志（同一问题不重复记录）。
   */
  list(): QuarantineEntry[] {
    let raw: unknown;
    try {
      raw = this.store.read();
    } catch (error) {
      this.readProblem('读取失败或内容损坏，按空清单处理', error);
      return [];
    }
    if (!Array.isArray(raw)) {
      this.readProblem(`内容不是数组（${raw === null ? 'null' : typeof raw}），按空清单处理`);
      return [];
    }
    let dropped = 0;
    const entries = raw.flatMap((item) => {
      const parsed = entrySchema.safeParse(item);
      if (parsed.success) return [parsed.data];
      dropped++;
      return [];
    });
    if (dropped > 0) this.readProblem(`丢弃 ${dropped} 条无效条目，保留 ${entries.length} 条`);
    else this.lastReadProblem = null;
    return entries;
  }

  private readProblem(problem: string, detail?: unknown): void {
    const key = detail instanceof Error ? `${problem}：${detail.message}` : problem;
    if (key === this.lastReadProblem) return;
    this.lastReadProblem = key;
    appendKernelLog('WARN', 'WORKTREE', `工作树隔离清单${problem}`, detail);
  }

  has(target: string): boolean {
    return this.list().some((entry) => same(entry.path, target));
  }

  add(entry: QuarantineEntry): void {
    const rest = this.list().filter((item) => !same(item.path, entry.path));
    this.store.write([...rest, { ...entry, path: path.resolve(entry.path) }]);
  }

  remove(target: string): void {
    this.store.write(this.list().filter((item) => !same(item.path, target)));
  }
}
