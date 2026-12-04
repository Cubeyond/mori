-- Retry HEIF previews that the previous decoder could not read.
UPDATE icloud_imports SET poster_unreadable=0 WHERE poster_unreadable=1;
