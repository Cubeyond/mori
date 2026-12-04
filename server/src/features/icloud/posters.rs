// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Repair missing HEIF previews with one bounded read of an existing private original.

use super::worker::{WorkerError, call, directory};
use crate::{
    app::{AppState, random_id},
    features::{uploads, videos},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Result of decoding a staged HEIF primary image.
#[derive(Deserialize)]
struct HeifPreview {
    /// Visible width of the image.
    width: i64,
    /// Visible height of the image.
    height: i64,
    /// Whether a JPEG was generated.
    poster: bool,
}

/// Backfill older private imports once, within the same single-file sync budget.
pub(super) async fn backfill(s: &AppState, account: &str, album: &str) -> Result<(), WorkerError> {
    let mut after = String::new();
    let mut failed = false;
    loop {
        let batch: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT v.id FROM icloud_imports i JOIN videos v ON i.video_id=v.id
             WHERE i.account=? AND i.album_id=? AND i.poster_unreadable=0 AND v.id>?
             AND v.state='ready' AND v.visibility='private' AND v.poster=0
             AND v.kind='image' AND v.extension IN ('heic','heif')
             ORDER BY v.id LIMIT 64",
        )
        .bind(account)
        .bind(album)
        .bind(&after)
        .fetch_all(&s.db)
        .await
        .map_err(|_| WorkerError::Unavailable)?;
        if batch.is_empty() {
            return if failed {
                Err(WorkerError::Unavailable)
            } else {
                Ok(())
            };
        }
        for id in batch {
            match repair_one(s, &id).await {
                Ok(()) => {}
                Err(error @ WorkerError::Resources) => return Err(error),
                Err(_) => failed = true,
            }
            after = id;
        }
    }
}

/// Reserve and clean one shared staging directory even when decoding fails.
async fn repair_one(s: &AppState, id: &str) -> Result<(), WorkerError> {
    let _storage = s.storage.operation().await;
    let video = videos::get(s, id)
        .await
        .map_err(|_| WorkerError::Unavailable)?;
    if video.state != "ready" || video.visibility != "private" || video.poster != 0 {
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
    let result = repair(s, &video, &work, &stage).await;
    let _: Result<Value, _> = call(s, json!({"op":"remove","stage":stage}), 10).await;
    if !result? {
        sqlx::query("UPDATE icloud_imports SET poster_unreadable=1 WHERE video_id=?")
            .bind(id)
            .execute(&s.db)
            .await
            .map_err(|_| WorkerError::Unavailable)?;
    }
    Ok(())
}

/// Stage the original without crossing its known length, then store only the derivative.
async fn repair(
    s: &AppState,
    video: &videos::Video,
    work: &Path,
    stage: &str,
) -> Result<bool, WorkerError> {
    let storage = s.storage.get().map_err(|_| WorkerError::Unavailable)?;
    let size = u64::try_from(video.size).map_err(|_| WorkerError::Unavailable)?;
    tokio::time::timeout(Duration::from_secs(90), async {
        let object = storage
            .s3
            .get_object()
            .bucket(&storage.bucket)
            .key(video.private_source())
            .send()
            .await
            .map_err(|_| WorkerError::Unavailable)?;
        let mut source = object.body.into_async_read().take(size + 1);
        let mut file = tokio::fs::File::create(work.join("source"))
            .await
            .map_err(|_| WorkerError::Unavailable)?;
        let bytes = tokio::io::copy(&mut source, &mut file)
            .await
            .map_err(|_| WorkerError::Unavailable)?;
        if bytes != size {
            return Err(WorkerError::Unavailable);
        }
        file.flush().await.map_err(|_| WorkerError::Unavailable)
    })
    .await
    .map_err(|_| WorkerError::Unavailable)??;
    let poster: HeifPreview = call(s, json!({"op":"heif_poster","stage":stage}), 35).await?;
    if !poster.poster {
        return Ok(false);
    }
    let body = tokio::fs::read(work.join("poster.jpg"))
        .await
        .map_err(|_| WorkerError::Unavailable)?;
    uploads::store_imported_poster(s, &video.id, body.into(), poster.width, poster.height)
        .await
        .map_err(|_| WorkerError::Unavailable)?;
    Ok(true)
}
