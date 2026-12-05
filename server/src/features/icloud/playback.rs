// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Render a bounded MP4 derivative while keeping the original Live Photo MOV intact.

use super::worker::{WorkerError, call, directory, stage_original};
use crate::{
    app::{AppState, random_id},
    features::videos::{self, ICloudRole, Video},
    infra::storage::Storage,
};
use aws_sdk_s3::primitives::ByteStream;
use serde_json::{Value, json};
use std::path::Path;

/// Walk verified motion resources one at a time under the normal sync resource budget.
pub(super) async fn backfill(s: &AppState, account: &str, album: &str) -> Result<(), WorkerError> {
    let mut after = String::new();
    let mut failed = false;
    loop {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT v.id FROM icloud_imports i JOIN videos v ON i.video_id=v.id
             WHERE i.account=? AND i.album_id=? AND v.icloud_role=? AND v.live_preview=0
             AND v.state IN ('ready','published') AND v.id>? ORDER BY v.id LIMIT 64",
        )
        .bind(account)
        .bind(album)
        .bind(ICloudRole::Live as i64)
        .bind(&after)
        .fetch_all(&s.db)
        .await
        .map_err(|_| WorkerError::Unavailable)?;
        if ids.is_empty() {
            return if failed {
                Err(WorkerError::Unavailable)
            } else {
                Ok(())
            };
        }
        for id in ids {
            match render_one(s, &id).await {
                Ok(()) => (),
                Err(error @ WorkerError::Resources) => return Err(error),
                Err(_) => failed = true,
            }
            after = id;
        }
    }
}

/// Reserve one staging directory and release it on either success or failure.
async fn render_one(s: &AppState, id: &str) -> Result<(), WorkerError> {
    let _storage = s.storage.operation().await;
    let video = videos::get(s, id)
        .await
        .map_err(|_| WorkerError::Unavailable)?;
    if !matches!(video.state.as_str(), "ready" | "published") || video.live_preview != 0 {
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
    let result = render(s, &video, &work, &stage).await;
    let _: Result<Value, _> = call(s, json!({"op":"remove","stage":stage}), 10).await;
    result
}

/// Advertise a derivative only after its media object has been stored successfully.
async fn render(s: &AppState, video: &Video, work: &Path, stage: &str) -> Result<(), WorkerError> {
    stage_original(s, video, work).await?;
    let ready: bool = call(s, json!({"op":"live_preview","stage":stage}), 80).await?;
    let storage = s.storage.get().map_err(|_| WorkerError::Unavailable)?;
    let key = Storage::live_preview(&video.token);
    if ready {
        let body = ByteStream::from_path(work.join("live.mp4"))
            .await
            .map_err(|_| WorkerError::Unavailable)?;
        storage
            .s3
            .put_object()
            .bucket(&storage.bucket)
            .key(&key)
            .content_type("video/mp4")
            .body(body)
            .send()
            .await
            .map_err(|_| WorkerError::Unavailable)?;
    }
    let changed = sqlx::query("UPDATE videos SET live_preview=? WHERE id=? AND revision=? AND state IN ('ready','published')")
        .bind(if ready { 1 } else { -1 }).bind(&video.id).bind(video.revision)
        .execute(&s.db).await.map_err(|_| WorkerError::Unavailable)?;
    if ready && changed.rows_affected() == 0 {
        storage
            .delete(key)
            .await
            .map_err(|_| WorkerError::Unavailable)?;
    }
    Ok(())
}
