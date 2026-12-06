ALTER TABLE videos ADD COLUMN captured_at INTEGER;

CREATE INDEX videos_album_capture_order
ON videos (album_id, COALESCE(captured_at, created_at * 1000), id);

CREATE INDEX icloud_imports_by_album ON icloud_imports (album_id);
