-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

          CREATE VIRTUAL TABLE IF NOT EXISTS repo_symbols_fts
          USING fts5(symbol_id UNINDEXED, workspace_path UNINDEXED, rel_path, qualified_name, signature, tokenize='trigram');

          CREATE TRIGGER IF NOT EXISTS trg_repo_symbols_fts_ai
          AFTER INSERT ON repo_symbols
          BEGIN
            INSERT INTO repo_symbols_fts(symbol_id, workspace_path, rel_path, qualified_name, signature)
            VALUES (NEW.id, NEW.workspace_path, NEW.rel_path, NEW.qualified_name, NEW.signature);
          END;

          CREATE TRIGGER IF NOT EXISTS trg_repo_symbols_fts_ad
          AFTER DELETE ON repo_symbols
          BEGIN
            DELETE FROM repo_symbols_fts WHERE symbol_id = OLD.id;
          END;
        