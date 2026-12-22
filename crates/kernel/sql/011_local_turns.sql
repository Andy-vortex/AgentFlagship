-- Version 11: what the kernel remembers about work on local folder projects. Rust kernel only.
-- Every statement is re-entrant (IF NOT EXISTS) and no older table is touched. Both tables start
-- empty; `registry::remove` deletes a project's rows together with the project.

-- The size the user said yes to when they let a large folder in. A refresh or a sync that finds no
-- more files and no more bytes does not ask again. It counts only for the folder it was given for
-- (`root_path`). Written by the route of the user's own click and by nothing else.
CREATE TABLE IF NOT EXISTS local_size_consents (
  project_id TEXT PRIMARY KEY NOT NULL,
  root_path TEXT NOT NULL,
  files INTEGER NOT NULL CHECK (files >= 0),
  bytes INTEGER NOT NULL CHECK (bytes >= 0),
  text_hash TEXT NOT NULL,
  agreed_at INTEGER NOT NULL
);

-- The commits this program made itself on a copy's `main` to follow the user's folder. The next
-- stage of a plan may start on top of these and of no others.
CREATE TABLE IF NOT EXISTS local_sync_commits (
  project_id TEXT NOT NULL,
  sha TEXT NOT NULL CHECK (length(sha) = 40),
  made_at INTEGER NOT NULL,
  PRIMARY KEY (project_id, sha)
);
