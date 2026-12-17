-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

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
      