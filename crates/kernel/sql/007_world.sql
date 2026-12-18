-- Version 7: the small world (stage 2 and 3). Rust kernel only; the TypeScript kernel stops at 6.
-- Every statement is re-entrant (IF NOT EXISTS), so running the step twice changes nothing.
-- Amounts are whole coins. Text lengths are checked in Rust by Unicode characters; the CHECKs
-- here are a looser safety net (SQLite's length() also counts characters).

CREATE TABLE IF NOT EXISTS world_profile (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  display_name TEXT NOT NULL DEFAULT '我的办公室' CHECK (length(display_name) BETWEEN 1 AND 64),
  economy_started_at INTEGER NOT NULL,
  revision INTEGER NOT NULL DEFAULT 1,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS member_profiles (
  agent_id TEXT PRIMARY KEY CHECK (length(agent_id) BETWEEN 1 AND 128),
  display_name TEXT CHECK (display_name IS NULL OR length(display_name) BETWEEN 1 AND 48),
  character_key TEXT CHECK (character_key IS NULL OR length(character_key) BETWEEN 1 AND 96),
  tone_preset TEXT NOT NULL DEFAULT 'default' CHECK (length(tone_preset) BETWEEN 1 AND 32),
  tone_text TEXT NOT NULL DEFAULT '' CHECK (length(tone_text) <= 240),
  catchphrase TEXT NOT NULL DEFAULT '' CHECK (length(catchphrase) <= 80),
  revision INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS world_ledger (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  entry_key TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL CHECK (kind IN ('salary', 'purchase')),
  agent_id TEXT,
  gross INTEGER NOT NULL CHECK (gross > 0),
  member_delta INTEGER NOT NULL,
  treasury_delta INTEGER NOT NULL,
  run_id TEXT,
  task_id TEXT,
  session_id TEXT,
  task_title TEXT,
  base_tier INTEGER CHECK (base_tier IS NULL OR base_tier BETWEEN 1 AND 3),
  rework_count INTEGER CHECK (rework_count IS NULL OR rework_count >= 0),
  final_tier INTEGER CHECK (final_tier IS NULL OR final_tier BETWEEN 1 AND 3),
  item_id TEXT,
  request_json TEXT,
  created_at INTEGER NOT NULL,
  CHECK (
    (kind = 'salary' AND agent_id IS NOT NULL AND run_id IS NOT NULL AND task_id IS NOT NULL
      AND base_tier IS NOT NULL AND rework_count IS NOT NULL AND final_tier IS NOT NULL
      AND member_delta >= 0 AND treasury_delta >= 0 AND member_delta + treasury_delta = gross)
    OR
    (kind = 'purchase' AND item_id IS NOT NULL AND request_json IS NOT NULL AND (
      (agent_id IS NOT NULL AND member_delta = -gross AND treasury_delta = 0) OR
      (agent_id IS NULL AND treasury_delta = -gross AND member_delta = 0)))
  )
);
CREATE INDEX IF NOT EXISTS world_ledger_agent ON world_ledger(agent_id, id);
CREATE INDEX IF NOT EXISTS world_ledger_run ON world_ledger(run_id);

CREATE TRIGGER IF NOT EXISTS world_ledger_no_update BEFORE UPDATE ON world_ledger
BEGIN SELECT RAISE(ABORT, 'world_ledger is append-only'); END;
CREATE TRIGGER IF NOT EXISTS world_ledger_no_delete BEFORE DELETE ON world_ledger
BEGIN SELECT RAISE(ABORT, 'world_ledger is append-only'); END;
-- INSERT OR REPLACE would delete the old row without firing the DELETE trigger (recursive
-- triggers are off), so an insert that collides with an existing id or entry_key is skipped.
-- INSERT OR IGNORE of an entry that already exists therefore stays a silent no-op.
CREATE TRIGGER IF NOT EXISTS world_ledger_no_overwrite BEFORE INSERT ON world_ledger
WHEN EXISTS (SELECT 1 FROM world_ledger WHERE id = NEW.id OR entry_key = NEW.entry_key)
BEGIN SELECT RAISE(IGNORE); END;

-- Written only by the trigger below (and by the start-up rebuild from the ledger).
CREATE TABLE IF NOT EXISTS world_balances (
  account TEXT PRIMARY KEY,
  balance INTEGER NOT NULL CHECK (balance >= 0)
);
-- The overdraft test is a RAISE(ABORT), which no ON CONFLICT clause of the outer INSERT can turn
-- into a skipped row; the CHECK above is the second line. Accounts are opened with a guarded
-- INSERT and changed with UPDATE: an UPSERT would test the CHECK on the candidate row (the bare
-- delta) and refuse every first debit, and an outer OR REPLACE could reset an existing row.
CREATE TRIGGER IF NOT EXISTS world_ledger_post AFTER INSERT ON world_ledger
BEGIN
  SELECT RAISE(ABORT, 'world balance cannot go negative')
  WHERE coalesce((SELECT balance FROM world_balances WHERE account = 'treasury'), 0) + NEW.treasury_delta < 0
     OR coalesce((SELECT balance FROM world_balances WHERE account = 'member:' || NEW.agent_id), 0) + NEW.member_delta < 0;
  INSERT INTO world_balances(account, balance)
    SELECT 'treasury', 0 WHERE NOT EXISTS (SELECT 1 FROM world_balances WHERE account = 'treasury');
  UPDATE world_balances SET balance = balance + NEW.treasury_delta WHERE account = 'treasury';
  INSERT INTO world_balances(account, balance)
    SELECT 'member:' || NEW.agent_id, 0
    WHERE NEW.agent_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM world_balances WHERE account = 'member:' || NEW.agent_id);
  UPDATE world_balances SET balance = balance + NEW.member_delta WHERE account = 'member:' || NEW.agent_id;
END;

CREATE TABLE IF NOT EXISTS world_owned_items (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL,
  owner TEXT NOT NULL,
  ledger_id INTEGER NOT NULL UNIQUE REFERENCES world_ledger(id),
  acquired_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS world_owned_owner ON world_owned_items(owner, item_id);

CREATE TABLE IF NOT EXISTS member_equipment (
  agent_id TEXT NOT NULL,
  slot TEXT NOT NULL CHECK (slot IN ('top', 'bottom', 'head', 'face', 'desk')),
  owned_id TEXT NOT NULL UNIQUE REFERENCES world_owned_items(id),
  equipped_at INTEGER NOT NULL,
  PRIMARY KEY (agent_id, slot)
);
