-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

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
      