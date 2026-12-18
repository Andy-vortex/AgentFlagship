import type { DatabaseSync } from 'node:sqlite';
import path from 'node:path';
import { z } from 'zod';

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
      try { return JSON.parse(String(row.value_json)); } catch { return []; }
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
  constructor(private readonly store: QuarantineStore = memoryQuarantineStore()) {}

  list(): QuarantineEntry[] {
    let raw: unknown;
    try { raw = this.store.read(); } catch { return []; }
    if (!Array.isArray(raw)) return [];
    return raw.flatMap((item) => {
      const parsed = entrySchema.safeParse(item);
      return parsed.success ? [parsed.data] : [];
    });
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
