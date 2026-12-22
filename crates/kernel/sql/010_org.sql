-- Version 10: the organization (positions, departments, who holds which position). Rust kernel
-- only. Every statement is re-entrant (IF NOT EXISTS). The settings row and the five preset
-- positions are added by org/store.rs `up`, once, when the settings row does not exist yet.
-- Text lengths and the contents of the JSON columns are checked in Rust (org/model.rs); the length
-- CHECKs here are a looser safety net, so a later change of a limit needs no table rebuild.

-- One row. `enforced` = 0: positions are titles only and nothing the kernel does depends on them.
CREATE TABLE IF NOT EXISTS org_settings (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  enforced INTEGER NOT NULL DEFAULT 0 CHECK (enforced IN (0, 1)),
  rule_subtree_dispatch INTEGER NOT NULL DEFAULT 0 CHECK (rule_subtree_dispatch IN (0, 1)),
  rule_reviewer_outranks INTEGER NOT NULL DEFAULT 0 CHECK (rule_reviewer_outranks IN (0, 1)),
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS org_positions (
  id TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 64),
  name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 24),
  rank INTEGER NOT NULL CHECK (rank BETWEEN 1 AND 9),
  badge TEXT NOT NULL CHECK (length(badge) BETWEEN 1 AND 32),
  grants_json TEXT NOT NULL CHECK (json_valid(grants_json) AND json_type(grants_json) = 'object'),
  duties_json TEXT NOT NULL CHECK (json_valid(duties_json) AND json_type(duties_json) = 'object'),
  pay_multiplier_pct INTEGER NOT NULL DEFAULT 100 CHECK (pay_multiplier_pct BETWEEN 50 AND 300),
  sort_order INTEGER NOT NULL,
  is_preset INTEGER NOT NULL DEFAULT 0 CHECK (is_preset IN (0, 1)),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS org_departments (
  id TEXT PRIMARY KEY NOT NULL CHECK (length(id) BETWEEN 1 AND 64),
  name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 32),
  sort_order INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

-- A member without a row has no position. `reports_to` is another member's id, '~user' (the user)
-- or NULL; it may name a member without a row, so it is no foreign key.
CREATE TABLE IF NOT EXISTS org_members (
  agent_id TEXT PRIMARY KEY NOT NULL CHECK (length(agent_id) BETWEEN 1 AND 128),
  position_id TEXT REFERENCES org_positions(id) ON DELETE SET NULL,
  department_id TEXT REFERENCES org_departments(id) ON DELETE SET NULL,
  reports_to TEXT CHECK (reports_to IS NULL OR (length(reports_to) BETWEEN 1 AND 128 AND reports_to <> agent_id)),
  personal_duty TEXT NOT NULL DEFAULT '' CHECK (length(personal_duty) <= 120),
  limits_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(limits_json) AND json_type(limits_json) = 'object'),
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
