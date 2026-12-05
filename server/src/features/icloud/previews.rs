// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Build browser-compatible derivatives alongside verified iCloud imports.

use super::worker::{WorkerError, call, directory, stage_original};
use crate::{
    app::{AppState, random_id},
    features::videos::{self, ICloudRole, MediaKind, Video},
    infra::storage::Storage,
};
use aws_sdk_s3::primitives::ByteStream;
use serde_json::{Value, json};
use sqlx::FromRow;
use std::path::Path;

/// Independent previews for photos and videos.
#[derive(Clone, Copy)]
enum Preview {
    /// Browser-friendly MP4 alongside a MOV source.
    Playback,
    /// High-resolution JPEG alongside a HEIF source.
    Photo,
}

impl Preview {
    /// Choose the corresponding storage key and output MIME type.
    fn output(self, video: &Video) -> (String, &'static str, &'static str) {
        match self {
            Self::Playback => (Storage::live_preview(&video.token), "live.mp4", "video/mp4"),
            Self::Photo => (
                Storage::photo_preview(&video.token),
                "photo.jpg",
                "image/jpeg",
            ),
        }
    }
}

/// Cursor for short previews followed by long playback jobs.
#[derive(FromRow)]
struct Pending {
    /// Higher for photographs and short videos.
    priority: i64,
    /// Creation time used to show progress first on recent media.
    created_at: i64,
    /// Unique tie-breaker and source object ID.
    id: String,
    /// Distinguishes playback and still previews.
    kind: MediaKind,
}

/// Build missing previews one at a time, serving recent photos and short clips first.
pub(super) async fn backfill(s: &AppState, account: &str, album: &str) -> Result<(), WorkerError> {
    let mut before = Pending {
        priority: 2,
        created_at: i64::MAX,
        id: String::new(),
        kind: MediaKind::Image,
    };
    let mut failed = false;
    loop {
        let batch: Vec<Pending> = sqlx::query_as(
            "WITH pending AS (
               SELECT DISTINCT CASE WHEN v.kind='video' AND v.duration>120 THEN 0 ELSE 1 END AS priority,
                 v.created_at,v.id,v.kind FROM icloud_imports i JOIN videos v ON i.video_id=v.id
               WHERE i.account=? AND i.album_id=? AND v.state IN ('ready','published')
               AND ((v.kind='image' AND v.photo_preview=0 AND v.extension IN ('heic','heif'))
                    OR (v.kind='video' AND v.playback_status=0 AND (v.icloud_role=1 OR v.extension IN ('mov','m4v'))))
             ) SELECT * FROM pending WHERE (priority,created_at,id)<(?,?,?)
               ORDER BY priority DESC,created_at DESC,id DESC LIMIT 64",
        ).bind(account).bind(album).bind(before.priority).bind(before.created_at).bind(&before.id)
            .fetch_all(&s.db).await.map_err(|_| WorkerError::Unavailable)?;
        if batch.is_empty() {
            return if failed {
                Err(WorkerError::Unavailable)
            } else {
                Ok(())
            };
        }
        for item in batch {
            let preview = match item.kind {
                MediaKind::Video => Preview::Playback,
                MediaKind::Image => Preview::Photo,
            };
            match render_one(s, &item.id, preview).await {
                Ok(()) => (),
                Err(error @ WorkerError::Resources) => return Err(error),
                Err(_) => failed = true,
            }
            before = item;
        }
    }
}

/// Reserve one staging directory and release it on either success or failure.
async fn render_one(s: &AppState, id: &str, preview: Preview) -> Result<(), WorkerError> {
    let _storage = s.storage.operation().await;
    let video = videos::get(s, id)
        .await
        .map_err(|_| WorkerError::Unavailable)?;
    if !matches!(video.state.as_str(), "ready" | "published") {
        return Ok(());
    }
    let stage = format!("{}{}", random_id(), random_id());
    let work = directory(s)
        .map_err(|_| WorkerError::Unavailable)?
        .join("stage")
        .join(&stage);
    let _: Value = call(
        s,
        json!({"op":"poster_stage","stage":stage,"size":video.size}),
        10,
    )
    .await?;
    let result = render(s, &video, &work, &stage, preview).await;
    let _: Result<Value, _> = call(s, json!({"op":"remove","stage":stage}), 10).await;
    result
}

/// Advertise a derivative only after its media object has been stored successfully.
async fn render(
    s: &AppState,
    video: &Video,
    work: &Path,
    stage: &str,
    preview: Preview,
) -> Result<(), WorkerError> {
    stage_original(s, video, work).await?;
    let (operation, timeout) = match preview {
        Preview::Playback if video.icloud_role == ICloudRole::Live as i64 => ("live_preview", 80),
        Preview::Playback => ("playback_preview", 3_700),
        Preview::Photo => ("photo_preview", 60),
    };
    let ready: bool = call(s, json!({"op":operation,"stage":stage}), timeout).await?;
    store_preview(s, video, work, preview, ready).await
}

/// Persist success after upload and clean up derivatives for concurrently removed media.
async fn store_preview(
    s: &AppState,
    video: &Video,
    work: &Path,
    preview: Preview,
    ready: bool,
) -> Result<(), WorkerError> {
    let storage = s.storage.get().map_err(|_| WorkerError::Unavailable)?;
    let (key, name, mime) = preview.output(video);
    let mut size = 0;
    if ready {
        let path = work.join(name);
        size = i64::try_from(
            tokio::fs::metadata(&path)
                .await
                .map_err(|_| WorkerError::Unavailable)?
                .len(),
        )
        .map_err(|_| WorkerError::Unavailable)?;
        let body = ByteStream::from_path(path)
            .await
            .map_err(|_| WorkerError::Unavailable)?;
        storage
            .s3
            .put_object()
            .bucket(&storage.bucket)
            .key(&key)
            .content_type(mime)
            .body(body)
            .send()
            .await
            .map_err(|_| WorkerError::Unavailable)?;
    }
    let changed = match preview {
        Preview::Playback => sqlx::query("UPDATE videos SET playback_status=?,playback_size=? WHERE id=? AND revision=? AND state IN ('ready','published')")
            .bind(if ready { 1 } else { -1 }).bind(size),
        Preview::Photo => sqlx::query("UPDATE videos SET photo_preview=? WHERE id=? AND revision=? AND state IN ('ready','published')")
            .bind(if ready { 1 } else { -1 }),
    }.bind(&video.id).bind(video.revision)
        .execute(&s.db).await.map_err(|_| WorkerError::Unavailable)?;
    if ready && changed.rows_affected() == 0 {
        storage
            .delete(key)
            .await
            .map_err(|_| WorkerError::Unavailable)?;
    }
    Ok(())
}
