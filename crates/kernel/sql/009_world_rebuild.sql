-- Version 9, part 1 (run only by db_world_upgrade.rs, inside the migration's transaction, after
-- its checks and the quarantine): rebuilds world_ledger (kinds bonus and reward; columns
-- pay_multiplier_pct, treasury_pct and milestone_id), world_owned_items (same DDL; rebuilt only because it refers to world_ledger) and
-- member_equipment (slots hand, chair, monitor, deskset). Foreign keys stay on throughout: every
-- table is dropped after the tables that refer to it and created before them, and nothing is
-- renamed. world_balances is not touched; the rows are copied back before the ledger's triggers
-- exist, so no balance moves.

DROP TABLE IF EXISTS temp.wk_ledger;
DROP TABLE IF EXISTS temp.wk_owned;
DROP TABLE IF EXISTS temp.wk_equipment;
CREATE TEMP TABLE wk_ledger AS SELECT * FROM main.world_ledger;
CREATE TEMP TABLE wk_owned AS SELECT * FROM main.world_owned_items;
CREATE TEMP TABLE wk_equipment AS SELECT * FROM main.member_equipment;

DROP TABLE main.member_equipment;
DROP TABLE main.world_owned_items;
-- Also drops world_ledger_agent, world_ledger_run and the four triggers below.
DROP TABLE main.world_ledger;

CREATE TABLE world_ledger (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  entry_key TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL CHECK (kind IN ('salary', 'purchase', 'bonus', 'reward')),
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
  -- The member's pay multiplier at the moment of a salary, in percent; 100 on every other entry
  -- and on every entry written before version 9.
  pay_multiplier_pct INTEGER NOT NULL DEFAULT 100 CHECK (pay_multiplier_pct BETWEEN 50 AND 300),
  -- The treasury's share of a salary in percent, as the constant stood when the entry was written;
  -- 10 on every salary written before version 9; required on a salary, NULL on every other kind.
  treasury_pct INTEGER CHECK (treasury_pct IS NULL OR treasury_pct BETWEEN 0 AND 100),
  -- The milestone a bonus or reward entry pays out; NULL on salaries and purchases.
  milestone_id TEXT CHECK (milestone_id IS NULL OR length(milestone_id) BETWEEN 1 AND 64),
  CHECK (
    (kind = 'salary' AND agent_id IS NOT NULL AND run_id IS NOT NULL AND task_id IS NOT NULL
      AND base_tier IS NOT NULL AND rework_count IS NOT NULL AND final_tier IS NOT NULL
      AND member_delta >= 0 AND treasury_delta >= 0 AND member_delta + treasury_delta = gross
      AND treasury_pct IS NOT NULL AND milestone_id IS NULL)
    OR
    (kind = 'purchase' AND item_id IS NOT NULL AND request_json IS NOT NULL
      AND milestone_id IS NULL AND pay_multiplier_pct = 100 AND treasury_pct IS NULL AND (
      (agent_id IS NOT NULL AND member_delta = -gross AND treasury_delta = 0) OR
      (agent_id IS NULL AND treasury_delta = -gross AND member_delta = 0)))
    OR
    -- A milestone's treasury bonus: money into the treasury only.
    (kind = 'bonus' AND agent_id IS NULL AND milestone_id IS NOT NULL AND item_id IS NULL
      AND treasury_delta = gross AND member_delta = 0 AND pay_multiplier_pct = 100 AND treasury_pct IS NULL)
    OR
    -- A milestone's reward item: no money moves; gross is the item's catalog price; the owned item
    -- belongs to the member when agent_id is set, else to the treasury.
    (kind = 'reward' AND milestone_id IS NOT NULL AND item_id IS NOT NULL
      AND member_delta = 0 AND treasury_delta = 0 AND pay_multiplier_pct = 100 AND treasury_pct IS NULL)
  )
);
INSERT INTO world_ledger (id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id,
                          session_id, task_title, base_tier, rework_count, final_tier, item_id, request_json,
                          created_at, pay_multiplier_pct, treasury_pct, milestone_id)
  SELECT id, entry_key, kind, agent_id, gross, member_delta, treasury_delta, run_id, task_id,
         session_id, task_title, base_tier, rework_count, final_tier, item_id, request_json,
         created_at, 100, CASE WHEN kind = 'salary' THEN 10 END, NULL
  FROM temp.wk_ledger ORDER BY id;
CREATE INDEX world_ledger_agent ON world_ledger(agent_id, id);
CREATE INDEX world_ledger_run ON world_ledger(run_id);

CREATE TRIGGER world_ledger_no_update BEFORE UPDATE ON world_ledger
BEGIN SELECT RAISE(ABORT, 'world_ledger is append-only'); END;
CREATE TRIGGER world_ledger_no_delete BEFORE DELETE ON world_ledger
BEGIN SELECT RAISE(ABORT, 'world_ledger is append-only'); END;
-- INSERT OR REPLACE would delete the old row without firing the DELETE trigger (recursive
-- triggers are off), so an insert that collides with an existing id or entry_key is skipped.
-- INSERT OR IGNORE of an entry that already exists therefore stays a silent no-op.
CREATE TRIGGER world_ledger_no_overwrite BEFORE INSERT ON world_ledger
WHEN EXISTS (SELECT 1 FROM world_ledger WHERE id = NEW.id OR entry_key = NEW.entry_key)
BEGIN SELECT RAISE(IGNORE); END;

-- The overdraft test is a RAISE(ABORT), which no ON CONFLICT clause of the outer INSERT can turn
-- into a skipped row; the CHECK above is the second line. Accounts are opened with a guarded
-- INSERT and changed with UPDATE: an UPSERT would test the CHECK on the candidate row (the bare
-- delta) and refuse every first debit, and an outer OR REPLACE could reset an existing row.
CREATE TRIGGER world_ledger_post AFTER INSERT ON world_ledger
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

CREATE TABLE world_owned_items (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL,
  owner TEXT NOT NULL,
  ledger_id INTEGER NOT NULL UNIQUE REFERENCES world_ledger(id),
  acquired_at INTEGER NOT NULL
);
INSERT INTO world_owned_items (id, item_id, owner, ledger_id, acquired_at)
  SELECT id, item_id, owner, ledger_id, acquired_at FROM temp.wk_owned ORDER BY ledger_id, id;
CREATE INDEX world_owned_owner ON world_owned_items(owner, item_id);

CREATE TABLE member_equipment (
  agent_id TEXT NOT NULL,
  slot TEXT NOT NULL CHECK (slot IN ('top', 'bottom', 'head', 'face', 'desk', 'hand', 'chair', 'monitor', 'deskset')),
  owned_id TEXT NOT NULL UNIQUE REFERENCES world_owned_items(id),
  equipped_at INTEGER NOT NULL,
  PRIMARY KEY (agent_id, slot)
);
INSERT INTO member_equipment (agent_id, slot, owned_id, equipped_at)
  SELECT agent_id, slot, owned_id, equipped_at FROM temp.wk_equipment ORDER BY agent_id, slot;

DROP TABLE temp.wk_ledger;
DROP TABLE temp.wk_owned;
DROP TABLE temp.wk_equipment;
