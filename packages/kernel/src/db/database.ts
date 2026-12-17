import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { appendKernelLog } from '../utils/logger.js';
import { ensurePrivateDir, makeFilePrivate, tightenDataDir } from '../utils/private-files.js';
import { FileKeySource, MemoryKeySource, SecretBox, keyFileFor, registerSecretBox, sealLegacyProviderKeys } from './secret-box.js';

export const LATEST_SCHEMA_VERSION = 5;

export interface SchemaMigration {
  version: number;
  name: string;
  up: (db: DatabaseSync) => void;
}

/**
 * 读取当前 SQLite 数据库的 PRAGMA user_version
 */
export function getDatabaseSchemaVersion(db: DatabaseSync): number {
  const row = db.prepare('PRAGMA user_version').get() as { user_version?: number | bigint } | undefined;
  if (!row || row.user_version === undefined || row.user_version === null) {
    return 0;
  }
  return Number(row.user_version) || 0;
}

const SCHEMA_MIGRATIONS: SchemaMigration[] = [
  {
    version: 1,
    name: 'baseline_v1_core_and_fts',
    up: (db) => {
      db.exec(`
        CREATE TABLE IF NOT EXISTS sessions (
          id TEXT PRIMARY KEY,
          title TEXT NOT NULL,
          workspace_path TEXT NOT NULL,
          supervisor_agent_id TEXT NOT NULL,
          require_plan_approval INTEGER NOT NULL DEFAULT 1,
          plan_status TEXT NOT NULL DEFAULT 'IDLE',
          progress INTEGER NOT NULL DEFAULT 0,
          created_at INTEGER NOT NULL,
          updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS messages (
          id TEXT PRIMARY KEY,
          session_id TEXT NOT NULL,
          sender_id TEXT NOT NULL,
          sender_name TEXT,
          type TEXT NOT NULL,
          content TEXT NOT NULL,
          attachments_json TEXT NOT NULL DEFAULT '[]',
          skill_used TEXT,
          plan_payload_json TEXT,
          linked_thread_id TEXT,
          timestamp INTEGER NOT NULL,
          FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_messages_session_time
          ON messages(session_id, timestamp ASC);

        CREATE TABLE IF NOT EXISTS thread_nodes (
          id TEXT PRIMARY KEY,
          session_id TEXT NOT NULL,
          agent_id TEXT NOT NULL,
          agent_name TEXT NOT NULL,
          title TEXT NOT NULL,
          status TEXT NOT NULL DEFAULT 'PENDING',
          progress INTEGER NOT NULL DEFAULT 0,
          execution_spec TEXT NOT NULL DEFAULT '',
          target_files_json TEXT NOT NULL DEFAULT '[]',
          attachments_json TEXT NOT NULL DEFAULT '[]',
          latest_line TEXT NOT NULL DEFAULT '',
          log_snapshot TEXT NOT NULL DEFAULT '',
          receipt_json TEXT,
          attempt INTEGER NOT NULL DEFAULT 1,
          max_attempts INTEGER NOT NULL DEFAULT 3,
          rework_reason TEXT,
          worktree_path TEXT,
          created_at INTEGER NOT NULL,
          updated_at INTEGER NOT NULL,
          FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_threads_session_created
          ON thread_nodes(session_id, created_at ASC);

        CREATE TABLE IF NOT EXISTS attachments (
          id TEXT PRIMARY KEY,
          session_id TEXT NOT NULL,
          filename TEXT NOT NULL,
          original_name TEXT NOT NULL,
          mime_type TEXT NOT NULL,
          size INTEGER NOT NULL,
          kind TEXT NOT NULL,
          local_path TEXT NOT NULL,
          url TEXT NOT NULL,
          preview_text TEXT,
          created_at INTEGER NOT NULL,
          FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_attachments_session
          ON attachments(session_id, created_at DESC);

        CREATE TABLE IF NOT EXISTS project_memories (
          id TEXT PRIMARY KEY,
          workspace_path TEXT NOT NULL,
          rule_summary TEXT NOT NULL,
          updated_at INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_memories_workspace
          ON project_memories(workspace_path, updated_at DESC);

        CREATE TABLE IF NOT EXISTS providers (
          id TEXT PRIMARY KEY,
          name TEXT NOT NULL,
          type TEXT NOT NULL,
          base_url TEXT NOT NULL,
          api_key TEXT NOT NULL,
          models_json TEXT NOT NULL DEFAULT '[]',
          selected_model TEXT,
          is_verified INTEGER NOT NULL DEFAULT 0,
          updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS custom_agents (
          id TEXT PRIMARY KEY,
          name TEXT NOT NULL,
          display_name TEXT NOT NULL,
          provider_id TEXT NOT NULL,
          model_id TEXT NOT NULL,
          system_prompt TEXT,
          role_tag TEXT,
          created_at INTEGER NOT NULL,
          FOREIGN KEY (provider_id) REFERENCES providers(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS app_settings (
          key TEXT PRIMARY KEY,
          value_json TEXT NOT NULL,
          updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS dispatch_transcripts (
          id TEXT PRIMARY KEY,
          session_id TEXT NOT NULL,
          thread_id TEXT NOT NULL,
          timestamp INTEGER NOT NULL,
          supervisor_id TEXT NOT NULL,
          supervisor_name TEXT NOT NULL,
          worker_agent_id TEXT NOT NULL,
          worker_agent_name TEXT NOT NULL,
          model_id TEXT NOT NULL,
          route_stage TEXT,
          task_title TEXT NOT NULL,
          dispatched_prompt TEXT NOT NULL,
          system_prompt TEXT,
          prerequisite_skills_json TEXT NOT NULL DEFAULT '[]',
          is_direct_mention INTEGER NOT NULL DEFAULT 0
        );

        CREATE INDEX IF NOT EXISTS idx_dispatch_transcripts_time
          ON dispatch_transcripts(timestamp DESC);

        CREATE INDEX IF NOT EXISTS idx_dispatch_transcripts_session_time
          ON dispatch_transcripts(session_id, timestamp DESC);
      `);

      ensureColumn(db, 'sessions', 'rolling_summary', "TEXT NOT NULL DEFAULT ''");
      ensureColumn(db, 'sessions', 'summarized_count', 'INTEGER NOT NULL DEFAULT 0');
      ensureColumn(db, 'project_memories', 'category', "TEXT NOT NULL DEFAULT 'experience'");
      ensureColumn(db, 'project_memories', 'pinned', 'INTEGER NOT NULL DEFAULT 0');

      // 初始化 SQLite FTS5 trigram 全文检索虚拟表、自动同步触发器及存量历史回填
      try {
        db.exec(`
          CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts
          USING fts5(message_id UNINDEXED, session_id UNINDEXED, content, tokenize='trigram');

          CREATE TRIGGER IF NOT EXISTS trg_messages_fts_ai
          AFTER INSERT ON messages
          WHEN NEW.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD')
          BEGIN
            INSERT INTO messages_fts(message_id, session_id, content)
            VALUES (NEW.id, NEW.session_id, NEW.content);
          END;

          CREATE TRIGGER IF NOT EXISTS trg_messages_fts_au
          AFTER UPDATE OF content, type ON messages
          BEGIN
            DELETE FROM messages_fts WHERE message_id = OLD.id;
            INSERT INTO messages_fts(message_id, session_id, content)
            SELECT NEW.id, NEW.session_id, NEW.content
            WHERE NEW.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD');
          END;

          CREATE TRIGGER IF NOT EXISTS trg_messages_fts_ad
          AFTER DELETE ON messages
          BEGIN
            DELETE FROM messages_fts WHERE message_id = OLD.id;
          END;

          INSERT INTO messages_fts(message_id, session_id, content)
          SELECT m.id, m.session_id, m.content
          FROM messages m
          WHERE m.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD')
            AND NOT EXISTS (
              SELECT 1 FROM messages_fts f WHERE f.message_id = m.id
            );
        `);
      } catch {
        // 兼容禁用 FTS5 的极少数运行环境，降级走 SQL LIKE 检索
      }
    },
  },
  {
    version: 2,
    name: 'v2_repo_code_index',
    up: (db) => {
      db.exec(`
        CREATE TABLE IF NOT EXISTS repo_files (
          id TEXT PRIMARY KEY,
          workspace_path TEXT NOT NULL,
          rel_path TEXT NOT NULL,
          language TEXT NOT NULL,
          size_bytes INTEGER NOT NULL,
          line_count INTEGER NOT NULL,
          mtime_ms INTEGER NOT NULL,
          content_hash TEXT NOT NULL,
          imports_count INTEGER NOT NULL DEFAULT 0,
          exports_count INTEGER NOT NULL DEFAULT 0,
          summary TEXT NOT NULL DEFAULT '',
          indexed_at INTEGER NOT NULL,
          UNIQUE(workspace_path, rel_path)
        );

        CREATE INDEX IF NOT EXISTS idx_repo_files_workspace
          ON repo_files(workspace_path, rel_path ASC);

        CREATE TABLE IF NOT EXISTS repo_symbols (
          id TEXT PRIMARY KEY,
          workspace_path TEXT NOT NULL,
          rel_path TEXT NOT NULL,
          name TEXT NOT NULL,
          qualified_name TEXT NOT NULL,
          kind TEXT NOT NULL,
          signature TEXT NOT NULL,
          start_line INTEGER NOT NULL,
          end_line INTEGER NOT NULL,
          exported INTEGER NOT NULL DEFAULT 0,
          doc_summary TEXT NOT NULL DEFAULT '',
          FOREIGN KEY (workspace_path, rel_path)
            REFERENCES repo_files(workspace_path, rel_path)
            ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_repo_symbols_workspace_name
          ON repo_symbols(workspace_path, name);

        CREATE INDEX IF NOT EXISTS idx_repo_symbols_workspace_path
          ON repo_symbols(workspace_path, rel_path, start_line ASC);

        CREATE TABLE IF NOT EXISTS repo_edges (
          id TEXT PRIMARY KEY,
          workspace_path TEXT NOT NULL,
          source_rel_path TEXT NOT NULL,
          target_specifier TEXT NOT NULL,
          resolved_rel_path TEXT,
          imported_names_json TEXT NOT NULL DEFAULT '[]',
          kind TEXT NOT NULL DEFAULT 'import',
          FOREIGN KEY (workspace_path, source_rel_path)
            REFERENCES repo_files(workspace_path, rel_path)
            ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_repo_edges_source
          ON repo_edges(workspace_path, source_rel_path);

        CREATE INDEX IF NOT EXISTS idx_repo_edges_target
          ON repo_edges(workspace_path, resolved_rel_path);
      `);

      try {
        db.exec(`
          CREATE VIRTUAL TABLE IF NOT EXISTS repo_symbols_fts
          USING fts5(symbol_id UNINDEXED, workspace_path UNINDEXED, rel_path, qualified_name, signature, tokenize='trigram');

          CREATE TRIGGER IF NOT EXISTS trg_repo_symbols_fts_ai
          AFTER INSERT ON repo_symbols
          BEGIN
            INSERT INTO repo_symbols_fts(symbol_id, workspace_path, rel_path, qualified_name, signature)
            VALUES (NEW.id, NEW.workspace_path, NEW.rel_path, NEW.qualified_name, NEW.signature);
          END;

          CREATE TRIGGER IF NOT EXISTS trg_repo_symbols_fts_ad
          AFTER DELETE ON repo_symbols
          BEGIN
            DELETE FROM repo_symbols_fts WHERE symbol_id = OLD.id;
          END;
        `);
      } catch {
        // 兼容禁用 FTS5 的极少数运行环境，降级走 SQL LIKE 检索
      }
    },
  },
  {
    version: 3,
    name: 'v3_blueprints_and_context_packs',
    up: (db) => {
      db.exec(`
        CREATE TABLE IF NOT EXISTS project_blueprints (
          workspace_path TEXT PRIMARY KEY,
          tech_stack_json TEXT NOT NULL DEFAULT '[]',
          package_manager TEXT NOT NULL DEFAULT '',
          scripts_json TEXT NOT NULL DEFAULT '{}',
          module_map_json TEXT NOT NULL DEFAULT '[]',
          conventions_json TEXT NOT NULL DEFAULT '[]',
          blueprint_markdown TEXT NOT NULL,
          source_fingerprint TEXT NOT NULL DEFAULT '',
          updated_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS context_packs (
          id TEXT PRIMARY KEY,
          session_id TEXT NOT NULL,
          thread_id TEXT,
          workspace_path TEXT NOT NULL,
          task_title TEXT NOT NULL,
          target_files_json TEXT NOT NULL DEFAULT '[]',
          forbidden_files_json TEXT NOT NULL DEFAULT '[]',
          dependency_files_json TEXT NOT NULL DEFAULT '[]',
          pack_text TEXT NOT NULL,
          estimated_tokens INTEGER NOT NULL DEFAULT 0,
          created_at INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_context_packs_session
          ON context_packs(session_id, created_at DESC);

        CREATE INDEX IF NOT EXISTS idx_context_packs_thread
          ON context_packs(thread_id, created_at DESC);
      `);
    },
  },
  {
    version: 4,
    name: 'v4_token_efficiency_telemetry',
    up: (db) => {
      db.exec(`
        CREATE TABLE IF NOT EXISTS task_token_telemetry (
          id TEXT PRIMARY KEY,
          session_id TEXT NOT NULL,
          thread_id TEXT,
          agent_id TEXT NOT NULL,
          agent_name TEXT NOT NULL,
          model_id TEXT NOT NULL,
          phase TEXT NOT NULL,
          attempt INTEGER NOT NULL DEFAULT 1,
          prompt_tokens INTEGER NOT NULL DEFAULT 0,
          completion_tokens INTEGER NOT NULL DEFAULT 0,
          cached_prompt_tokens INTEGER NOT NULL DEFAULT 0,
          static_prefix_tokens INTEGER NOT NULL DEFAULT 0,
          context_pack_tokens INTEGER NOT NULL DEFAULT 0,
          rework_waste_tokens INTEGER NOT NULL DEFAULT 0,
          saved_diag_chars INTEGER NOT NULL DEFAULT 0,
          prefix_hash TEXT NOT NULL DEFAULT '',
          created_at INTEGER NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_token_telemetry_session
          ON task_token_telemetry(session_id, created_at DESC);

        CREATE INDEX IF NOT EXISTS idx_token_telemetry_created
          ON task_token_telemetry(created_at DESC);
      `);
    },
  },
  {
    version: 5,
    name: 'delivery_ledger_and_stage_claims',
    up(db) {
      db.exec(`
        CREATE TABLE delivery_events (
          run_id TEXT NOT NULL, revision INTEGER NOT NULL, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
          phase TEXT NOT NULL, candidate TEXT, reason TEXT NOT NULL, checked_json TEXT NOT NULL, recorded_at INTEGER NOT NULL,
          PRIMARY KEY(run_id, revision)
        );
        CREATE INDEX delivery_check_idx ON delivery_events(session_id, candidate, revision);
        CREATE TABLE stage_offers (
          session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
          previous_plan_id TEXT NOT NULL, next_plan_id TEXT NOT NULL,
          PRIMARY KEY(session_id, previous_plan_id)
        );
      `);
    },
  },
];

function runSchemaMigrations(db: DatabaseSync): void {
  db.exec(`
    CREATE TABLE IF NOT EXISTS schema_migrations (
      version INTEGER PRIMARY KEY,
      name TEXT NOT NULL,
      applied_at INTEGER NOT NULL
    );
  `);

  const currentVersion = getDatabaseSchemaVersion(db);
  const insertMigration = db.prepare(`
    INSERT OR REPLACE INTO schema_migrations (version, name, applied_at)
    VALUES (?, ?, ?)
  `);

  for (const migration of SCHEMA_MIGRATIONS) {
    if (migration.version <= currentVersion) {
      continue;
    }
    db.exec('BEGIN IMMEDIATE;');
    try {
      migration.up(db);
      insertMigration.run(migration.version, migration.name, Date.now());
      db.exec(`PRAGMA user_version = ${migration.version};`);
      db.exec('COMMIT;');
    } catch (err) {
      try {
        db.exec('ROLLBACK;');
      } catch {
        // ignore rollback error
      }
      throw err;
    }
  }
}

/**
 * 获取 AgentOffice 本地数据根目录 (~/.agenthub)
 */
export function getAgentHubRootDir(): string {
  return path.join(os.homedir(), '.agenthub');
}

/**
 * 获取 SQLite 数据库文件固定路径 (~/.agenthub/history.db)
 */
export function getHistoryDbPath(): string {
  return path.join(getAgentHubRootDir(), 'history.db');
}

/**
 * 初始化并打开本地 SQLite 数据库连接，执行版本化增量迁移及轻量维护
 */
export function initDatabase(dbPath: string = getHistoryDbPath()): DatabaseSync {
  const inMemory = dbPath === ':memory:';
  const warn = (message: string, detail?: unknown) => appendKernelLog('WARN', 'DB', message, detail);
  if (!inMemory) {
    const dir = path.dirname(dbPath);
    ensurePrivateDir(dir, warn);
    tightenDataDir(dir, ['logs', 'uploads', 'mcp'], warn);
    // Create the file owner-only before SQLite opens it; -wal and -shm inherit its mode.
    if (!fs.existsSync(dbPath)) fs.writeFileSync(dbPath, '', { mode: 0o600, flag: 'wx' });
  }

  const db = new DatabaseSync(dbPath, {
    enableForeignKeyConstraints: true,
    timeout: 5000,
  });

  // 开启 WAL 模式提高并发读写性能，并限制 WAL 膨胀与临时表内存占用
  db.exec('PRAGMA journal_mode = WAL;');
  db.exec('PRAGMA foreign_keys = ON;');
  db.exec('PRAGMA wal_autocheckpoint = 200;');
  db.exec('PRAGMA journal_size_limit = 2097152;');
  db.exec('PRAGMA temp_store = MEMORY;');

  // 按 PRAGMA user_version 顺序执行增量迁移
  runSchemaMigrations(db);

  if (!inMemory) {
    for (const file of [dbPath, dbPath + '-wal', dbPath + '-shm']) makeFilePrivate(file, warn);
  }
  // Not a schema version: a data pass that runs on every start, so plaintext written by an
  // older build after a downgrade is encrypted again. See docs/SECRETS.md.
  const secrets = registerSecretBox(db, new SecretBox(inMemory ? new MemoryKeySource() : new FileKeySource(keyFileFor(dbPath))));
  try {
    sealLegacyProviderKeys(db, secrets);
  } catch (error) {
    appendKernelLog('ERROR', 'SECRETS', '加密旧版明文 API Key 失败，本次启动保持原样', error);
  }

  // 启动轻量存量瘦身：裁剪超长历史终端日志快照，避免数据库无界膨胀
  try {
    db.exec(`
      UPDATE thread_nodes
      SET log_snapshot = substr(log_snapshot, -16000)
      WHERE length(log_snapshot) > 16000;
    `);
    db.exec('PRAGMA optimize;');
  } catch {
    // 忽略维护语句异常，不阻塞服务启动
  }

  return db;
}

/** 幂等增量加列迁移：仅当目标表缺少指定列时执行 ALTER TABLE */
function ensureColumn(db: DatabaseSync, table: string, column: string, ddl: string): void {
  const rows = db.prepare(`PRAGMA table_info(${table})`).all() as Array<{ name?: unknown }>;
  const exists = rows.some((r) => r.name === column);
  if (!exists) {
    db.exec(`ALTER TABLE ${table} ADD COLUMN ${column} ${ddl};`);
  }
}
