// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Metadata access keeps visitor filtering and collection ordering in one place.

use super::{ICloudRole, MediaVariant, Video, VideoPage};
use crate::{
    app::AppState,
    http::{
        error::{Result, bad, missing},
        pagination::Page,
    },
};
use sqlx::{FromRow, QueryBuilder, Sqlite, SqliteConnection};
use std::collections::HashMap;

/// Load a video record that has not completed deletion.
///
/// # Errors
/// Returns 404 for absent or deleted videos, or a database error.
pub async fn get(s: &AppState, id: &str) -> Result<Video> {
    sqlx::query_as("SELECT * FROM videos WHERE id=? AND state!='deleted'")
        .bind(id)
        .fetch_optional(&s.db)
        .await?
        .ok_or_else(missing)
}
/// Closed query scopes prevent constructing an anonymous global listing.
#[derive(Clone, Copy)]
pub enum Collection<'a> {
    /// Every non-deleted video, after administrator authentication.
    Library,
    /// All non-deleted members of an administrator-visible album.
    Album(&'a str),
    /// Only published public members of an already authorized public album.
    PublicAlbum(&'a str),
}

/// Fetch one stable page and attach links appropriate to its authorized scope.
///
/// # Errors
/// Returns database or pagination conversion errors.
pub async fn collection(state: &AppState, scope: Collection<'_>, page: &Page) -> Result<VideoPage> {
    let filter = page.q.as_deref().unwrap_or_default().trim();
    if filter.chars().count() > 200 {
        return Err(bad("Search must be at most 200 characters"));
    }
    let pattern = format!(
        "%{}%",
        filter
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let mut query = QueryBuilder::<Sqlite>::new("SELECT v.* FROM videos v WHERE ");
    constrain(&mut query, scope, &pattern);
    let mut count = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM videos v WHERE ");
    constrain(&mut count, scope, &pattern);
    let mut tx = state.db.begin().await?;
    let total: i64 = count.build_query_scalar().fetch_one(&mut *tx).await?;
    let chronological = chronological_album(&mut tx, scope).await?;
    let limit =
        i64::try_from(page.limit()).map_err(|_| bad("Page size exceeds the supported range"))?;
    query
        .push(if chronological {
            " ORDER BY COALESCE(v.captured_at,v.created_at * 1000),v.id LIMIT "
        } else {
            " ORDER BY v.created_at DESC,v.id DESC LIMIT "
        })
        .push_bind(limit + 1)
        .push(" OFFSET ")
        .push_bind(page.offset());
    let mut rows: Vec<Video> = query.build_query_as().fetch_all(&mut *tx).await?;
    let has_more = rows.len() > page.limit();
    rows.truncate(page.limit());
    let admin = !matches!(scope, Collection::PublicAlbum(_));
    let mut variants = variants(state, &mut tx, &rows, admin).await?;
    tx.commit().await?;
    Ok(VideoPage {
        total,
        videos: rows
            .into_iter()
            .map(|mut video| {
                video.variants = variants.remove(&video.id).unwrap_or_default();
                video.links(state, admin)
            })
            .collect(),
        has_more,
    })
}

/// Keep capture order for an iCloud album even after its source is disconnected.
async fn chronological_album(db: &mut SqliteConnection, scope: Collection<'_>) -> Result<bool> {
    let id = match scope {
        Collection::Album(id) | Collection::PublicAlbum(id) => id,
        Collection::Library => return Ok(false),
    };
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM icloud_albums WHERE album_id=?
         UNION ALL SELECT 1 FROM icloud_imports WHERE album_id=?)",
    )
    .bind(id)
    .bind(id)
    .fetch_one(db)
    .await?)
}

/// Apply identical visibility and literal-name predicates to counts and result pages.
fn constrain(query: &mut QueryBuilder<Sqlite>, scope: Collection<'_>, pattern: &str) {
    let admin = !matches!(scope, Collection::PublicAlbum(_));
    query.push(if admin {
        "v.state NOT IN ('deleted','failed','uploading','verifying')"
    } else {
        "v.visibility='public' AND v.state='published'"
    });
    if let Collection::Album(id) | Collection::PublicAlbum(id) = scope {
        query.push(" AND v.album_id=").push_bind(id);
    }
    representative(query, admin);
    query
        .push(" AND name LIKE ")
        .push_bind(pattern)
        .push(" ESCAPE '\\'");
}

/// Keep the best authorized version in the same Mori album, including unfiled media.
pub fn representative(query: &mut QueryBuilder<Sqlite>, admin: bool) {
    query.push(
        " AND (v.icloud_asset IS NULL OR NOT EXISTS (
        SELECT 1 FROM videos other WHERE other.icloud_asset=v.icloud_asset
        AND other.album_id IS v.album_id
        AND (other.icloud_role,other.created_at,other.id)>(v.icloud_role,v.created_at,v.id)",
    );
    query.push(if admin {
        " AND other.state NOT IN ('deleted','failed','uploading','verifying')"
    } else {
        " AND other.visibility='public' AND other.state='published'"
    });
    query.push("))");
}

/// A page member and one of its alternate files.
#[derive(FromRow)]
struct VariantRow {
    /// Representative of the parent gallery item.
    parent_id: String,
    /// Source media role for the viewer's controls.
    icloud_role: ICloudRole,
    /// The alternate file at the same access level as the parent query.
    #[sqlx(flatten)]
    video: Video,
}

/// Load at most one available file per role for the items on this page.
async fn variants(
    state: &AppState,
    db: &mut SqliteConnection,
    rows: &[Video],
    admin: bool,
) -> Result<HashMap<String, Vec<MediaVariant>>> {
    if rows.is_empty() {
        return Ok(HashMap::new());
    }
    let mut query = QueryBuilder::new("SELECT * FROM (
        SELECT selected.id AS parent_id,v.*,
          row_number() OVER (PARTITION BY selected.id,v.icloud_role ORDER BY v.created_at DESC,v.id DESC) AS priority
        FROM videos selected JOIN videos v ON v.icloud_asset=selected.icloud_asset
          AND v.album_id IS selected.album_id AND v.icloud_role<>selected.icloud_role
        WHERE selected.id IN (");
    let mut ids = query.separated(", ");
    for video in rows {
        ids.push_bind(&video.id);
    }
    query.push(")").push(if admin {
        " AND v.state IN ('ready','published','publishing','revoking')"
    } else {
        " AND v.visibility='public' AND v.state='published'"
    });
    query.push(") WHERE priority=1 ORDER BY parent_id,icloud_role DESC");
    let alternates = query.build_query_as::<VariantRow>().fetch_all(db).await?;
    let mut grouped: HashMap<String, Vec<MediaVariant>> = HashMap::new();
    for row in alternates {
        grouped
            .entry(row.parent_id)
            .or_default()
            .push(MediaVariant {
                role: row.icloud_role,
                media: row.video.links(state, admin),
            });
    }
    Ok(grouped)
}
