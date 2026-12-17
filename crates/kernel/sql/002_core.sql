-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

        CREATE TABLE IF NOT EXISTS repo_files (
          id TEXT PRIMARY KEY,
          workspace_path TEXT NOT NULL,
          rel_path TEXT NOT NULL,
          language TEXT NOT NULL,
          size_bytes INTEGER NOT NULL,
          line_count INTEGER NOT NULL,
          mtime_ms INTEGER NOT NULL,
          content_hash TEXT NOT NULL,
          imports_count INTEGER NOT NULL DEFAULT 0,
          exports_count INTEGER NOT NULL DEFAULT 0,
          summary TEXT NOT NULL DEFAULT '',
          indexed_at INTEGER NOT NULL,
          UNIQUE(workspace_path, rel_path)
        );

        CREATE INDEX IF NOT EXISTS idx_repo_files_workspace
          ON repo_files(workspace_path, rel_path ASC);

        CREATE TABLE IF NOT EXISTS repo_symbols (
          id TEXT PRIMARY KEY,
          workspace_path TEXT NOT NULL,
          rel_path TEXT NOT NULL,
          name TEXT NOT NULL,
          qualified_name TEXT NOT NULL,
          kind TEXT NOT NULL,
          signature TEXT NOT NULL,
          start_line INTEGER NOT NULL,
          end_line INTEGER NOT NULL,
          exported INTEGER NOT NULL DEFAULT 0,
          doc_summary TEXT NOT NULL DEFAULT '',
          FOREIGN KEY (workspace_path, rel_path)
            REFERENCES repo_files(workspace_path, rel_path)
            ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_repo_symbols_workspace_name
          ON repo_symbols(workspace_path, name);

        CREATE INDEX IF NOT EXISTS idx_repo_symbols_workspace_path
          ON repo_symbols(workspace_path, rel_path, start_line ASC);

        CREATE TABLE IF NOT EXISTS repo_edges (
          id TEXT PRIMARY KEY,
          workspace_path TEXT NOT NULL,
          source_rel_path TEXT NOT NULL,
          target_specifier TEXT NOT NULL,
          resolved_rel_path TEXT,
          imported_names_json TEXT NOT NULL DEFAULT '[]',
          kind TEXT NOT NULL DEFAULT 'import',
          FOREIGN KEY (workspace_path, source_rel_path)
            REFERENCES repo_files(workspace_path, rel_path)
            ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_repo_edges_source
          ON repo_edges(workspace_path, source_rel_path);

        CREATE INDEX IF NOT EXISTS idx_repo_edges_target
          ON repo_edges(workspace_path, resolved_rel_path);
      