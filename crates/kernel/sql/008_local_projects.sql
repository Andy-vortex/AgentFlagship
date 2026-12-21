-- Version 8: folders that are not Git repositories, opened as projects through an internal copy
-- (local folder projects). Rust kernel only. Every statement is re-entrant (IF NOT EXISTS), so
-- running the step twice changes nothing. `status` is checked in Rust (local/registry.rs), not
-- here, so later states need no table rebuild.

CREATE TABLE IF NOT EXISTS local_projects (
  id TEXT PRIMARY KEY CHECK (length(id) = 12 AND id NOT GLOB '*[^0-9a-f]*'),
  root_path TEXT NOT NULL UNIQUE CHECK (length(root_path) > 0),
  root_identity TEXT,
  mirror_path TEXT NOT NULL CHECK (length(mirror_path) > 0),
  consent_at INTEGER NOT NULL,
  consent_text_hash TEXT NOT NULL CHECK (length(consent_text_hash) > 0),
  ignore_user TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(ignore_user) AND json_type(ignore_user) = 'array'),
  limits TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(limits) AND json_type(limits) = 'object'),
  last_sync_sha TEXT,
  last_sync_at INTEGER,
  status TEXT NOT NULL,
  status_detail TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
