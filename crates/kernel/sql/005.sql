-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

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
      