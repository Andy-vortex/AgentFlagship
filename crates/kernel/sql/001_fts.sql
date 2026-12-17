-- Same text as SCHEMA_MIGRATIONS in packages/kernel/src/db/database.ts: sqlite_master keeps the statement text, so keep it byte-identical.

          CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts
          USING fts5(message_id UNINDEXED, session_id UNINDEXED, content, tokenize='trigram');

          CREATE TRIGGER IF NOT EXISTS trg_messages_fts_ai
          AFTER INSERT ON messages
          WHEN NEW.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD')
          BEGIN
            INSERT INTO messages_fts(message_id, session_id, content)
            VALUES (NEW.id, NEW.session_id, NEW.content);
          END;

          CREATE TRIGGER IF NOT EXISTS trg_messages_fts_au
          AFTER UPDATE OF content, type ON messages
          BEGIN
            DELETE FROM messages_fts WHERE message_id = OLD.id;
            INSERT INTO messages_fts(message_id, session_id, content)
            SELECT NEW.id, NEW.session_id, NEW.content
            WHERE NEW.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD');
          END;

          CREATE TRIGGER IF NOT EXISTS trg_messages_fts_ad
          AFTER DELETE ON messages
          BEGIN
            DELETE FROM messages_fts WHERE message_id = OLD.id;
          END;

          INSERT INTO messages_fts(message_id, session_id, content)
          SELECT m.id, m.session_id, m.content
          FROM messages m
          WHERE m.type IN ('USER_TEXT', 'EXECUTION_FEEDBACK', 'PLAN_APPROVAL_CARD')
            AND NOT EXISTS (
              SELECT 1 FROM messages_fts f WHERE f.message_id = m.id
            );
        