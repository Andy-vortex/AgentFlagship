-- Version 12: scheduled tasks. Rust kernel only. Every statement is re-entrant (IF NOT EXISTS) and both
-- tables start empty. Of the older tables only `messages` changes: before this file runs,
-- schedule/store.rs adds two columns to it (`source_json`, null for everything said so far, and
-- `planning_open`, 0). Texts are checked in Rust (schedule/routes.rs); the length CHECKs here are a
-- looser safety net, so a later change of a limit needs no rebuild.

-- A sentence the user wrote, when to post it and to which session. `created_by` can only be 'user':
-- there is no such thing as a task made by a member or a position.
CREATE TABLE IF NOT EXISTS schedules (
  id TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 64),
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
  content TEXT NOT NULL CHECK (length(content) BETWEEN 1 AND 20000),
  spec_json TEXT NOT NULL CHECK (json_valid(spec_json) AND json_type(spec_json) = 'object'),
  enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
  missed_policy TEXT NOT NULL DEFAULT 'skip' CHECK (missed_policy IN ('skip', 'latest_within_grace')),
  grace_minutes INTEGER NOT NULL DEFAULT 0 CHECK (grace_minutes BETWEEN 0 AND 720),
  -- The next slot, without the spread. Only means something while the task is enabled.
  next_run_at INTEGER NOT NULL,
  last_run_at INTEGER,
  created_by TEXT NOT NULL DEFAULT 'user' CHECK (created_by = 'user'),
  -- When the user agreed that every run calls the supervisor, and which supervisor that was about.
  cost_ack_at INTEGER,
  cost_ack_agent TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  CHECK ((cost_ack_at IS NULL) = (cost_ack_agent IS NULL))
);
CREATE INDEX IF NOT EXISTS schedules_session ON schedules(session_id, created_at);

-- What became of each slot. Repeated skips for the same reason fold into one row (`occurrences`,
-- `last_occurrence_at`). `message_id` is no foreign key: the history outlives a deleted message.
CREATE TABLE IF NOT EXISTS schedule_runs (
  id TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 64),
  schedule_id TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
  run_number INTEGER NOT NULL CHECK (run_number >= 1),
  trigger TEXT NOT NULL CHECK (trigger IN ('scheduled', 'manual')),
  scheduled_for INTEGER NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('posted', 'skipped_missed', 'skipped_busy', 'skipped_gate', 'failed')),
  reason_code TEXT,
  reason TEXT,
  message_id TEXT,
  occurrences INTEGER NOT NULL DEFAULT 1 CHECK (occurrences >= 1),
  last_occurrence_at INTEGER,
  started_at INTEGER,
  created_at INTEGER NOT NULL,
  CHECK ((status = 'posted') = (message_id IS NOT NULL)),
  CHECK ((reason_code IS NULL) = (reason IS NULL)),
  CHECK (status = 'posted' OR reason_code IS NOT NULL),
  UNIQUE (schedule_id, run_number)
);
-- A slot is posted at most once, whatever happens to the clock or to `next_run_at`.
CREATE UNIQUE INDEX IF NOT EXISTS schedule_runs_posted_slot ON schedule_runs(schedule_id, scheduled_for)
  WHERE trigger = 'scheduled' AND status = 'posted';
-- The few messages of scheduled tasks whose planning is under way right now.
CREATE INDEX IF NOT EXISTS messages_planning_open ON messages(session_id) WHERE planning_open > 0;
