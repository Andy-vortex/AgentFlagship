-- Version 9, part 0 (run only by db_world_upgrade.rs, before the rebuild): rows of the world's
-- child tables that refer to a row that does not exist (only a file edited by hand with foreign
-- keys off has them) are moved here unchanged, so the rebuild can copy the rest back with foreign
-- keys on. The ledger is never touched.
CREATE TABLE IF NOT EXISTS world_quarantine (
  id INTEGER PRIMARY KEY,
  source_table TEXT NOT NULL CHECK (source_table IN ('world_owned_items', 'member_equipment')),
  -- The original row: every column as its SQL literal (quote()), so any value, BLOB included, is kept.
  row_json TEXT NOT NULL,
  reason TEXT NOT NULL,
  quarantined_at INTEGER NOT NULL
);
-- Equipment first: an owned item cannot be deleted while equipment still refers to it.
INSERT INTO world_quarantine (source_table, row_json, reason, quarantined_at)
  SELECT 'member_equipment',
         json_object('agent_id', quote(e.agent_id), 'slot', quote(e.slot), 'owned_id', quote(e.owned_id),
                     'equipped_at', quote(e.equipped_at)),
         CASE WHEN EXISTS (SELECT 1 FROM world_owned_items o WHERE o.id = e.owned_id)
              THEN 'owned item quarantined' ELSE 'owned item missing' END,
         CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)
  FROM member_equipment e
  WHERE NOT EXISTS (SELECT 1 FROM world_owned_items o JOIN world_ledger l ON l.id = o.ledger_id WHERE o.id = e.owned_id)
  ORDER BY e.agent_id, e.slot;
DELETE FROM member_equipment
  WHERE NOT EXISTS (SELECT 1 FROM world_owned_items o JOIN world_ledger l ON l.id = o.ledger_id
                    WHERE o.id = member_equipment.owned_id);
INSERT INTO world_quarantine (source_table, row_json, reason, quarantined_at)
  SELECT 'world_owned_items',
         json_object('id', quote(o.id), 'item_id', quote(o.item_id), 'owner', quote(o.owner),
                     'ledger_id', quote(o.ledger_id), 'acquired_at', quote(o.acquired_at)),
         'ledger entry missing',
         CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)
  FROM world_owned_items o
  WHERE NOT EXISTS (SELECT 1 FROM world_ledger l WHERE l.id = o.ledger_id)
  ORDER BY o.ledger_id, o.id;
DELETE FROM world_owned_items
  WHERE NOT EXISTS (SELECT 1 FROM world_ledger l WHERE l.id = world_owned_items.ledger_id);
