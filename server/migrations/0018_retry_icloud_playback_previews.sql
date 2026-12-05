UPDATE videos SET playback_status=0
WHERE kind='video' AND playback_status=-1
AND id IN (SELECT video_id FROM icloud_imports);
