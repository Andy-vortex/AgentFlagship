-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

        CREATE TABLE external_source_consents (
          source_id TEXT PRIMARY KEY,
          granted_at INTEGER NOT NULL
        );
        CREATE TABLE workspace_command_approvals (
          id TEXT PRIMARY KEY,
          workspace_key TEXT NOT NULL,
          content_hash TEXT NOT NULL,
          source TEXT NOT NULL,
          origin TEXT NOT NULL,
          commands_json TEXT NOT NULL,
          status TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'refused')),
          created_at INTEGER NOT NULL,
          decided_at INTEGER,
          UNIQUE(workspace_key, content_hash)
        );
      