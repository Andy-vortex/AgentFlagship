-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

    CREATE TABLE IF NOT EXISTS schema_migrations (
      version INTEGER PRIMARY KEY,
      name TEXT NOT NULL,
      applied_at INTEGER NOT NULL
    );
  