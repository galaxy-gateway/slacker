-- Local download path for a file (#35). Empty until the bytes are fetched (on demand) and written
-- under SLACKER_FILES_DIR. Additive column, so the loader tolerates re-running this ADD COLUMN.
-- NOTE: the migration loader splits on the semicolon, so comments here must contain none.
ALTER TABLE files ADD COLUMN local_path TEXT NOT NULL DEFAULT '';
