-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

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
      