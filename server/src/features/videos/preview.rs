// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Shared bounded streaming keeps original URLs stable for public and private media.

use super::{MediaKind, Video, get};
use crate::{
    app::{AppState, valid_token},
    features::auth::Admin,
    http::error::{Error, Result, bad, missing},
    infra::storage::Storage,
};
use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::Response,
};
use futures_util::StreamExt;
use std::time::Duration;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::io::ReaderStream;

/// Normalize one satisfiable HTTP byte range against an object length.
#[must_use]
pub fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let value = value.strip_prefix("bytes=")?;
    if value.contains(',') || size == 0 {
        return None;
    }
    let (a, b) = value.split_once('-')?;
    if a.is_empty() {
        let suffix: u64 = b.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        return Some((size.saturating_sub(suffix), size - 1));
    }
    let start: u64 = a.parse().ok()?;
    let end = if b.is_empty() {
        size - 1
    } else {
        b.parse::<u64>().ok()?.min(size - 1)
    };
    (start < size && end >= start).then_some((start, end))
}
/// Serve authenticated private video bytes with HEAD and Range support.
///
/// # Errors
/// Returns authentication, inaccessible-video, concurrency-limit, S3, or response-building errors.
#[utoipa::path(
    get,
    path = "/v1/admin/videos/{id}/content",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "Authenticated video stream"),
        (status = 206, description = "Partial video"),
        (status = 416, description = "Unsatisfiable range"),
    ),
    security(("session" = [])),
)]
pub async fn content(
    State(s): State<AppState>,
    _admin: Admin,
    h: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> Result<Response> {
    stream(s, h, method, id, false).await
}
/// Serve or store a bounded authenticated JPEG poster.
///
/// # Errors
/// Returns authentication, inaccessible-poster, concurrency-limit, S3, or response-building errors.
#[utoipa::path(
    get,
    path = "/v1/admin/videos/{id}/poster",
    params(("id" = String, Path)),
    responses((status = 200, description = "Authenticated poster")),
    security(("session" = [])),
)]
pub async fn poster(
    State(s): State<AppState>,
    _admin: Admin,
    h: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> Result<Response> {
    stream(s, h, method, id, true).await
}

/// Serve an authenticated browser-compatible movie at the existing playback address.
///
/// # Errors
/// Returns authentication, inaccessible-media, range or storage failures.
#[utoipa::path(get, path = "/v1/admin/videos/{id}/live", params(("id" = String, Path)),
    responses((status = 200, description = "Browser-compatible MP4")), security(("session" = [])))]
pub async fn live(
    State(s): State<AppState>,
    _admin: Admin,
    h: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> Result<Response> {
    let v = get(&s, &id).await?;
    if !matches!(
        v.state.as_str(),
        "ready" | "publishing" | "published" | "revoking"
    ) {
        return Err(missing());
    }
    live_resource(&s, &h, method, &v).await
}

/// Serve browser-compatible playback only while its corresponding video is published.
///
/// # Errors
/// Returns 404 for unpublished movies or invalid tokens, or range and storage failures.
#[utoipa::path(get, path = "/v1/public/live/{token}", params(("token" = String, Path)),
    responses((status = 200, description = "Published browser-compatible MP4")))]
pub async fn public_live(
    State(s): State<AppState>,
    h: HeaderMap,
    method: Method,
    Path(token): Path<String>,
) -> Result<Response> {
    if !valid_token(&token) {
        return Err(missing());
    }
    let v: Video = sqlx::query_as("SELECT * FROM videos WHERE token=? AND visibility='public' AND state='published' AND playback_status=1")
        .bind(token).fetch_optional(&s.db).await?.ok_or_else(missing)?;
    live_resource(&s, &h, method, &v).await
}

/// Authorize access to the H.264 derivative before reusing normal media range handling.
async fn live_resource(s: &AppState, h: &HeaderMap, method: Method, v: &Video) -> Result<Response> {
    if v.playback_status != 1 {
        return Err(missing());
    }
    stream_object(s, h, method, v, Resource::Playback).await
}

/// Serve a high-resolution JPEG to an authenticated viewer.
/// # Errors
/// Returns authentication, inaccessible-media, range, or storage failures.
#[utoipa::path(get, path = "/v1/admin/videos/{id}/photo-preview", params(("id" = String, Path)),
    responses((status = 200, description = "High-resolution JPEG")), security(("session" = [])))]
pub async fn photo_preview(
    State(s): State<AppState>,
    _admin: Admin,
    h: HeaderMap,
    method: Method,
    Path(id): Path<String>,
) -> Result<Response> {
    let v = get(&s, &id).await?;
    if v.photo_preview != 1
        || !matches!(
            v.state.as_str(),
            "ready" | "published" | "publishing" | "revoking"
        )
    {
        return Err(missing());
    }
    stream_object(&s, &h, method, &v, Resource::Photo).await
}

/// Serve an image preview only while the source is publicly published.
/// # Errors
/// Returns 404 for inaccessible or unavailable previews, or range and storage failures.
#[utoipa::path(get, path = "/v1/public/photo-preview/{token}", params(("token" = String, Path)),
    responses((status = 200, description = "Published high-resolution JPEG")))]
pub async fn public_photo_preview(
    State(s): State<AppState>,
    h: HeaderMap,
    method: Method,
    Path(token): Path<String>,
) -> Result<Response> {
    if !valid_token(&token) {
        return Err(missing());
    }
    let v: Video = sqlx::query_as("SELECT * FROM videos WHERE token=? AND visibility='public' AND state='published' AND photo_preview=1")
        .bind(token).fetch_optional(&s.db).await?.ok_or_else(missing)?;
    stream_object(&s, &h, method, &v, Resource::Photo).await
}

/// Deliveries with distinct storage keys and response types.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resource {
    /// The uploaded file.
    Original,
    /// A JPEG thumbnail.
    Poster,
    /// A high-resolution JPEG for the viewer.
    Photo,
    /// An H.264 browser-compatible MP4.
    Playback,
}
/// Acquire an independent poster budget without rejecting a gallery's parallel cover requests.
///
/// # Errors
/// Returns 429 for exhausted video capacity or 503 for a timed-out/closed poster budget.
async fn stream_permit(s: &AppState, poster: bool) -> Result<OwnedSemaphorePermit> {
    if !poster {
        return s
            .preview_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error(StatusCode::TOO_MANY_REQUESTS, "Too many preview streams"));
    }
    tokio::time::timeout(
        Duration::from_secs(10),
        s.poster_slots.clone().acquire_owned(),
    )
    .await
    .map_err(|_| {
        Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Poster service busy; retry shortly",
        )
    })?
    .map_err(|_| {
        Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Poster service unavailable",
        )
    })
}

/// Serve an authorized media request and retain the stream concurrency permit.
///
/// # Errors
/// Returns authentication, inaccessible-media, concurrency-limit, S3, or response-building errors.
async fn stream(
    s: AppState,
    h: HeaderMap,
    method: Method,
    id: String,
    poster: bool,
) -> Result<Response> {
    let v = get(&s, &id).await?;
    if matches!(
        v.state.as_str(),
        "uploading" | "verifying" | "failed" | "deleting"
    ) || (poster && v.poster == 0)
    {
        return Err(crate::http::error::missing());
    }
    resource(&s, &h, method, &v, poster).await
}

/// Stream an already-authorized original or preview without exposing an upstream URL.
///
/// # Errors
/// Returns bounded-capacity, S3 metadata/body, range, or response-building failures.
pub(super) async fn resource(
    s: &AppState,
    h: &HeaderMap,
    method: Method,
    v: &Video,
    poster: bool,
) -> Result<Response> {
    let kind = if poster {
        Resource::Poster
    } else {
        Resource::Original
    };
    stream_object(s, h, method, v, kind).await
}

/// Stream a selected storage object with an independent budget for thumbnails.
async fn stream_object(
    s: &AppState,
    h: &HeaderMap,
    method: Method,
    v: &Video,
    kind: Resource,
) -> Result<Response> {
    let storage = s.storage.get()?;
    let poster = kind == Resource::Poster;
    let key = match kind {
        Resource::Playback => Storage::live_preview(&v.token),
        Resource::Photo => Storage::photo_preview(&v.token),
        _ => v.content_key(poster),
    };
    let known_size = match kind {
        Resource::Original => v.size,
        Resource::Playback => v.playback_size,
        _ => 0,
    };
    let needs_head = method == Method::HEAD
        || (h.contains_key(header::RANGE) && (known_size <= 0 || h.contains_key(header::IF_RANGE)));
    let head = if needs_head {
        Some(
            storage
                .s3
                .head_object()
                .bucket(&storage.bucket)
                .key(&key)
                .send()
                .await
                .map_err(anyhow::Error::from)?,
        )
    } else {
        None
    };
    let size = u64::try_from(
        head.as_ref()
            .and_then(aws_sdk_s3::operation::head_object::HeadObjectOutput::content_length)
            .unwrap_or(known_size),
    )
    .map_err(|_| bad("Invalid stored object length"))?;
    let mut builder = response_headers(v, kind);
    let head_etag = head
        .as_ref()
        .and_then(aws_sdk_s3::operation::head_object::HeadObjectOutput::e_tag);
    let range = if method == Method::GET
        && h.get(header::IF_RANGE)
            .is_none_or(|value| Some(value.as_bytes()) == head_etag.map(str::as_bytes))
    {
        h.get(header::RANGE)
            .map(|v| v.to_str().ok().and_then(|r| byte_range(r, size)))
    } else {
        None
    };
    let mut request = storage.s3.get_object().bucket(&storage.bucket).key(key);
    match range {
        Some(Some((start, end))) => {
            builder = builder
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
            request = request.range(format!("bytes={start}-{end}"));
        }
        Some(None) => {
            return builder
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .body(Body::empty())
                .map_err(|_| bad("Invalid range response"));
        }
        None => (),
    }
    if method == Method::HEAD {
        if let Some(etag) = head_etag {
            builder = builder.header(header::ETAG, etag);
        }
        return builder
            .header(header::CONTENT_LENGTH, size)
            .body(Body::empty())
            .map_err(|_| bad("Invalid HEAD response"));
    }
    let permit = stream_permit(s, poster).await?;
    let object = request.send().await.map_err(anyhow::Error::from)?;
    if let Some(length) = object.content_length() {
        builder = builder.header(header::CONTENT_LENGTH, length);
    }
    if let Some(etag) = object.e_tag() {
        builder = builder.header(header::ETAG, etag);
    }
    stream_body(builder, object.body, permit)
}

/// Retain the stream's independent capacity permit until the caller finishes the body.
fn stream_body(
    builder: axum::http::response::Builder,
    body: aws_sdk_s3::primitives::ByteStream,
    permit: OwnedSemaphorePermit,
) -> Result<Response> {
    let stream = ReaderStream::with_capacity(body.into_async_read(), 64 * 1024).map(move |chunk| {
        let _keep_permit = &permit;
        chunk
    });
    builder
        .body(Body::from_stream(stream))
        .map_err(|_| bad("Invalid media response"))
}

/// Preserve media types and isolate active image documents from the application origin.
fn response_headers(v: &Video, kind: Resource) -> axum::http::response::Builder {
    let mut builder = Response::builder()
        .header(
            header::CONTENT_TYPE,
            match kind {
                Resource::Poster | Resource::Photo => "image/jpeg",
                Resource::Original => super::content_type(&v.extension),
                Resource::Playback => "video/mp4",
            },
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CACHE_CONTROL,
            if v.visibility == "public" && v.state == "published" {
                "no-store"
            } else {
                "private, no-store"
            },
        )
        .header("x-content-type-options", "nosniff");
    if kind == Resource::Original && v.kind == MediaKind::Image {
        builder = builder.header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'",
        );
    }
    if kind == Resource::Original
        && (v.extension == "svg" || super::content_type(&v.extension) == "application/octet-stream")
    {
        builder = builder.header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}.{}\"", v.token, v.extension),
        );
    }
    builder
}
