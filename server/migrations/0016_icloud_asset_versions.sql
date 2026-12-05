ALTER TABLE videos ADD COLUMN icloud_asset TEXT;
ALTER TABLE videos ADD COLUMN icloud_role INTEGER NOT NULL DEFAULT 0;
ALTER TABLE videos ADD COLUMN live_preview INTEGER NOT NULL DEFAULT 0;
ALTER TABLE icloud_seen ADD COLUMN asset_linked INTEGER NOT NULL DEFAULT 0;

CREATE INDEX videos_icloud_versions ON videos(icloud_asset, album_id, icloud_role DESC, created_at DESC, id DESC)
WHERE icloud_asset IS NOT NULL;
