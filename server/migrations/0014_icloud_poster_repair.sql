ALTER TABLE icloud_imports ADD COLUMN poster_unreadable INTEGER NOT NULL DEFAULT 0
    CHECK(poster_unreadable IN (0,1));
