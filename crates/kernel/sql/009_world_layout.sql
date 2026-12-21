-- Version 9, part 2: the layout of the office and the milestones. Re-entrant (IF NOT EXISTS).

-- Furniture placement: at most one place per owned item; an item without a row is in storage.
-- (The API calls the cell col/row; ROW is an SQLite keyword, so the columns are cell_col/cell_row.)
CREATE TABLE IF NOT EXISTS world_placements (
  owned_id TEXT PRIMARY KEY REFERENCES world_owned_items(id),
  cell_col INTEGER NOT NULL CHECK (cell_col BETWEEN 0 AND 29),
  cell_row INTEGER NOT NULL CHECK (cell_row BETWEEN 0 AND 27),
  rotation INTEGER NOT NULL CHECK (rotation IN (0, 90, 180, 270)),
  placed_at INTEGER NOT NULL
);
-- The decor in use: one owned item per place.
CREATE TABLE IF NOT EXISTS world_decor_choice (
  slot TEXT PRIMARY KEY CHECK (slot IN ('floor', 'wall', 'light', 'window')),
  owned_id TEXT NOT NULL UNIQUE REFERENCES world_owned_items(id),
  chosen_at INTEGER NOT NULL
);
-- Milestones reached: agent_id is '' for the company's own, else the member's id.
CREATE TABLE IF NOT EXISTS world_milestones (
  milestone_id TEXT NOT NULL CHECK (length(milestone_id) BETWEEN 1 AND 64),
  agent_id TEXT NOT NULL DEFAULT '' CHECK (length(agent_id) <= 128),
  achieved_at INTEGER NOT NULL,
  backfilled INTEGER NOT NULL DEFAULT 0 CHECK (backfilled IN (0, 1)),
  PRIMARY KEY (milestone_id, agent_id)
);
-- The layout's revision for concurrent tabs. No row means revision 0; the layout routes add it.
CREATE TABLE IF NOT EXISTS world_layout_meta (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  revision INTEGER NOT NULL CHECK (revision >= 0)
);
