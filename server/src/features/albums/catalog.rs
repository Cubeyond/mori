// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Bounded administrator album covers, read without contacting object storage.

use super::{Album, AlbumPreview, AlbumSummary};
use crate::{
    app::AppState,
    features::videos::{MediaKind, representative},
    http::error::Result,
};
use sqlx::{FromRow, QueryBuilder, Sqlite};
use std::collections::HashMap;

/// Minimal cover metadata keeps the album response independent of full media records.
#[derive(FromRow)]
struct PreviewRow {
    /// Owning collection used only to assemble the administrator response.
    album_id: String,
    /// Stable media identifier for authenticated poster requests.
    id: String,
    /// Images omit the video play affordance.
    kind: MediaKind,
}

/// Read one consistent listing with at most three completed covers per album.
///
/// # Errors
/// Returns database failures; callers must authenticate before invoking this query.
pub(super) async fn summaries(state: &AppState) -> Result<Vec<AlbumSummary>> {
    let mut tx = state.db.begin().await?;
    let albums: Vec<Album> = sqlx::query_as(
        "SELECT id,name,slug,visibility,description,created_at FROM albums ORDER BY created_at DESC,id DESC",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut covers = QueryBuilder::<Sqlite>::new(
        "SELECT outer_v.album_id,outer_v.id,outer_v.kind FROM albums a JOIN videos outer_v ON outer_v.id IN (
            SELECT v.id FROM videos v WHERE v.album_id=a.id AND v.poster!=0 AND v.state IN ('ready','published')",
    );
    representative(&mut covers, true);
    covers.push(" ORDER BY v.created_at DESC,v.id DESC LIMIT 3) ORDER BY outer_v.created_at DESC,outer_v.id DESC");
    let rows: Vec<PreviewRow> = covers.build_query_as().fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut previews: HashMap<String, Vec<AlbumPreview>> = HashMap::new();
    for row in rows {
        let poster_url = format!("/v1/admin/videos/{}/poster", row.id);
        previews
            .entry(row.album_id)
            .or_default()
            .push(AlbumPreview {
                id: row.id,
                kind: row.kind,
                poster_url,
            });
    }
    Ok(albums
        .into_iter()
        .map(|album| AlbumSummary {
            previews: previews.remove(&album.id).unwrap_or_default(),
            album,
        })
        .collect())
}
