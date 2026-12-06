// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! iCloud control and additive import through the real HTTP and S3 upload contracts.

use crate::support::{Client, media::Media};
use axum::{Router, http::StatusCode};
use http_body_util::BodyExt;
use mori::{app::valid_token, features::icloud, http};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
};

/// A read-only source distinct from the destination's real S3 protocol fixture.
async fn provider(
    listener: UnixListener,
    root: PathBuf,
    downloads: Arc<AtomicUsize>,
    web_access_missing: Arc<AtomicBool>,
    versions: Option<Arc<AtomicBool>>,
) {
    let bytes = source_bytes("IMG_1234.heic").0;
    loop {
        let (mut socket, _) = listener.accept().await.unwrap();
        let length = usize::try_from(socket.read_u32().await.unwrap()).unwrap();
        let mut buffer = vec![0; length];
        socket.read_exact(&mut buffer).await.unwrap();
        let request: Value = serde_json::from_slice(&buffer).unwrap();
        let response = match request["op"].as_str().unwrap() {
            "start" => {
                assert_eq!(request["password"], "apple-password-only-for-test");
                assert_eq!(request["region"], "china");
                json!({"state":"challenge","id":request["challenge"],"kind":"code","phones":[],"retry":false})
            }
            "answer" => {
                assert_eq!(request["answer"], "123456");
                json!({"state":"connected","account":"owner@example.com","session":{"cookies":"test-cookies","trust_token":"test-token","region":"china"}})
            }
            "albums" if web_access_missing.load(Ordering::SeqCst) => {
                json!({"error":"web_access"})
            }
            "albums" => {
                assert_eq!(request["connection"]["session"]["region"], "china");
                json!({"value":[{"path":"PrimarySync/Trips","name":"Trips"}],"session":null})
            }
            "files" => inventory(versions.as_deref(), downloads.load(Ordering::SeqCst) != 0),
            "prepare" => {
                downloads.fetch_add(1, Ordering::SeqCst);
                if versions.is_none() {
                    assert_eq!(request["optimization"], "quality");
                }
                let (bytes, extension) = source_bytes(request["file"].as_str().unwrap());
                let digest = hex::encode(Sha256::digest(bytes));
                let path = root.join("stage").join(request["stage"].as_str().unwrap());
                tokio::fs::create_dir_all(&path).await.unwrap();
                tokio::fs::write(path.join("source"), bytes).await.unwrap();
                // Simulate the worker that imported HEIC originals before it could decode them.
                json!({"value":{"file":"source","source_digest":digest,"payload_digest":digest,"extension":extension,"size":bytes.len(),"width":0,"height":0,"duration":0,"poster":false},"session":null})
            }
            "identify" => {
                let (bytes, _) = source_bytes(request["file"].as_str().unwrap());
                json!({"value":hex::encode(Sha256::digest(bytes)),"session":null})
            }
            "poster_stage" => {
                let path = root.join("stage").join(request["stage"].as_str().unwrap());
                tokio::fs::create_dir_all(&path).await.unwrap();
                json!({})
            }
            "heif_poster" | "photo_preview" => fixture_photo(&root, &request, bytes).await,
            "live_preview" | "playback_preview" => {
                let path = root.join("stage").join(request["stage"].as_str().unwrap());
                let motion = source_bytes("IMG_1234.MOV").0;
                assert_eq!(tokio::fs::read(path.join("source")).await.unwrap(), motion);
                tokio::fs::write(path.join("live.mp4"), motion)
                    .await
                    .unwrap();
                json!(true)
            }
            "remove" => {
                let path = root.join("stage").join(request["stage"].as_str().unwrap());
                tokio::fs::remove_dir_all(path).await.unwrap();
                json!({})
            }
            "next" => {
                if request["frequency"] == "weekly" {
                    assert_eq!(request["weekday"], "saturday");
                    assert_eq!(request["time"], "03:00");
                    assert_eq!(request["timezone"], "Asia/Shanghai");
                }
                json!(mori::app::now() + 3600)
            }
            "forget" => json!({}),
            _ => panic!("unexpected worker request"),
        };
        let reply = if response.get("error").is_some() {
            serde_json::to_vec(&response).unwrap()
        } else {
            serde_json::to_vec(&json!({"result":response})).unwrap()
        };
        socket
            .write_u32(u32::try_from(reply.len()).unwrap())
            .await
            .unwrap();
        socket.write_all(&reply).await.unwrap();
    }
}

/// Confirm both preview operations read the stored source and use separate output paths.
async fn fixture_photo(root: &Path, request: &Value, bytes: &[u8]) -> Value {
    let path = root.join("stage").join(request["stage"].as_str().unwrap());
    let poster = request["op"] == "heif_poster";
    assert_eq!(tokio::fs::read(path.join("source")).await.unwrap(), bytes);
    tokio::fs::write(
        path.join(if poster { "poster.jpg" } else { "photo.jpg" }),
        include_bytes!("../fixtures/image.jpg"),
    )
    .await
    .unwrap();
    if poster {
        json!({"width":800,"height":600,"poster":true})
    } else {
        json!(true)
    }
}

/// Stable source files shared by the connector fixture's list and download operations.
fn source_bytes(path: &str) -> (&'static [u8], &'static str) {
    match path {
        "IMG_1234.heic" => (include_bytes!("../fixtures/icloud-heic.heic"), "heic"),
        "IMG_1234-edited.jpg" => (include_bytes!("../fixtures/image.jpg"), "jpg"),
        "IMG_1234.MOV" => (include_bytes!("../fixtures/short.mp4"), "mov"),
        _ => panic!("unexpected fixture asset"),
    }
}

/// Switch the same files from the legacy worker schema to version-aware metadata.
fn inventory(versions: Option<&AtomicBool>, previously_imported: bool) -> Value {
    let mut assets = vec![];
    for (path, resource) in [
        ("IMG_1234.heic", "resOriginalRes"),
        ("IMG_1234-edited.jpg", "resJPEGFullRes"),
        ("IMG_1234.MOV", "resOriginalVidComplRes"),
    ] {
        let mut asset = json!({"path":path,"size":source_bytes(path).0.len(),"modified":"2026-10-31T00:00:00Z"});
        if versions.map_or(previously_imported, |flag| flag.load(Ordering::SeqCst)) {
            asset["apple_id"] = json!("apple-master");
            asset["resource"] = json!(resource);
            asset["captured_at"] = json!(1_709_251_200_123_i64);
            asset["has_versions"] = json!(versions.is_some());
        }
        assets.push(asset);
        if versions.is_none() {
            break;
        }
    }
    json!({"value":{"assets":assets,"more":false},"session":null})
}

/// Wait for the same persisted status seen by the settings page.
async fn completed(admin: &Client<'_>, top: &str) -> Value {
    for _ in 0..120 {
        let state = admin.request("GET", top, Value::Null).await.body;
        if state["activity"] == "idle" && state["last_sync"].is_number() {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("iCloud sync did not settle");
}

/// Import into an existing album, verify S3 naming, then rerun with an empty spool.
#[tokio::test]
async fn icloud_import_uses_existing_album_and_durable_deduplication() {
    let media = Media::new(false).await;
    let folder = tempfile::tempdir().unwrap();
    let mut state = media.state.clone();
    Arc::make_mut(&mut state.config).icloud_dir = Some(folder.path().to_path_buf());
    let listener = UnixListener::bind(folder.path().join("worker.sock")).unwrap();
    let downloads = Arc::new(AtomicUsize::new(0));
    let web_access_missing = Arc::new(AtomicBool::new(false));
    let provider = tokio::spawn(provider(
        listener,
        folder.path().to_path_buf(),
        downloads.clone(),
        web_access_missing.clone(),
        None,
    ));
    let worker = tokio::spawn(icloud::run(state.clone()));
    let router = http::router(state.clone());
    let top = "/v1/admin/icloud";
    let connect = "/v1/admin/icloud/connect";
    let albums = "/v1/admin/icloud/albums";
    let sync = "/v1/admin/icloud/sync";
    let admin = bind_account(&state, &router, top, connect, albums).await;
    let album = admin
        .request(
            "POST",
            "/v1/admin/albums",
            json!({
                "name":"Destination in Mori","slug":"destination","visibility":"private"
            }),
        )
        .await;
    assert_eq!(album.status, StatusCode::CREATED);
    let id = album.body["id"].as_str().unwrap();
    assert_eq!(
        admin
            .request(
                "PUT",
                albums,
                json!({"albums":[{"source":"PrimarySync/Trips","album_id":id}]})
            )
            .await
            .status,
        StatusCode::NO_CONTENT
    );

    let first = completed(&admin, top).await;
    assert_eq!(first["imported"], 1, "{first}");
    let (video, name, key, album_id, poster): (String, String, String, String, i64) =
        sqlx::query_as("SELECT id,name,source_key,album_id,poster FROM videos WHERE state='ready'")
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(album_id, id);
    assert_eq!(poster, 1);
    let repaired = mori::features::videos::get(&state, &video).await.unwrap();
    assert_eq!((repaired.width, repaired.height), (800, 600));
    let photo = media
        .content(&format!("/v1/admin/videos/{video}/photo-preview"), None)
        .await;
    assert_eq!(photo.status(), StatusCode::OK);
    assert_eq!(photo.headers()["content-type"], "image/jpeg");
    assert_eq!(
        &photo.into_body().collect().await.unwrap().to_bytes()[..],
        include_bytes!("../fixtures/image.jpg")
    );
    assert!(valid_token(&name));
    assert!(key.starts_with(&format!("private/imports/icloud/{id}/")));
    assert!(!key.contains("IMG_1234"));
    assert_eq!(
        std::fs::read_dir(Path::new(folder.path()).join("stage"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(
        admin.request("POST", sync, Value::Null).await.status,
        StatusCode::ACCEPTED
    );
    assert_eq!(completed(&admin, top).await["skipped"], 1);
    verify_capture_date(&state, &video).await;
    worker.abort();
    let _ = worker.await;
    verify_schedule(&admin, &state, top).await;
    assert_eq!(downloads.load(Ordering::SeqCst), 1);
    web_access_missing.store(true, Ordering::SeqCst);
    verify_web_access_error(&admin, top, albums).await;

    assert_eq!(
        admin.request("DELETE", connect, Value::Null).await.status,
        StatusCode::NO_CONTENT
    );
    assert!(admin.request("GET", top, Value::Null).await.body["account"].is_null());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM videos WHERE state='ready'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(count, 1);
    provider.abort();
}

/// A previous standalone import gains the exact Apple time on the next pass.
async fn verify_capture_date(state: &mori::app::AppState, video: &str) {
    let date: i64 = sqlx::query_scalar("SELECT captured_at FROM videos WHERE id=?")
        .bind(video)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(date, 1_709_251_200_123);
}

/// Link legacy files by their digests and keep public Live Photo access tied to publication.
#[tokio::test]
async fn icloud_backfill_groups_existing_files_and_serves_authorized_motion() {
    let media = Media::new(false).await;
    let folder = tempfile::tempdir().unwrap();
    let mut state = media.state.clone();
    Arc::make_mut(&mut state.config).icloud_dir = Some(folder.path().to_path_buf());
    let listener = UnixListener::bind(folder.path().join("worker.sock")).unwrap();
    let downloads = Arc::new(AtomicUsize::new(0));
    let versions = Arc::new(AtomicBool::new(false));
    let provider = tokio::spawn(provider(
        listener,
        folder.path().to_path_buf(),
        downloads.clone(),
        Arc::new(AtomicBool::new(false)),
        Some(versions.clone()),
    ));
    let worker = tokio::spawn(icloud::run(state.clone()));
    let router = http::router(state.clone());
    let top = "/v1/admin/icloud";
    let albums = "/v1/admin/icloud/albums";
    let admin = bind_account(&state, &router, top, "/v1/admin/icloud/connect", albums).await;
    let album = admin
        .request(
            "POST",
            "/v1/admin/albums",
            json!({"name":"Versions","slug":"versions","visibility":"public"}),
        )
        .await;
    assert_eq!(album.status, StatusCode::CREATED);
    let id = album.body["id"].as_str().unwrap();
    let detail = format!("/v1/admin/albums/{id}");
    assert_eq!(
        admin
            .request(
                "PUT",
                albums,
                json!({"albums":[{"source":"PrimarySync/Trips","album_id":id}]})
            )
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(completed(&admin, top).await["imported"], 3);
    let ungrouped = admin.request("GET", &detail, Value::Null).await.body;
    assert_eq!(ungrouped["total"], 3);
    let movie = ungrouped["videos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["extension"] == "mov")
        .unwrap();
    assert!(movie["playback_url"].is_string());

    versions.store(true, Ordering::SeqCst);
    assert_eq!(
        admin
            .request("POST", "/v1/admin/icloud/sync", Value::Null)
            .await
            .status,
        StatusCode::ACCEPTED
    );
    assert_eq!(completed(&admin, top).await["skipped"], 3);
    let page = admin
        .request("GET", &format!("{detail}?limit=1"), Value::Null)
        .await
        .body;
    assert_eq!(page["total"], 1);
    assert_eq!(page["has_more"], false);
    let primary = &page["videos"][0];
    assert_eq!(primary["extension"], "jpg");
    assert_eq!(primary["variants"][0]["role"], "original");
    assert_eq!(primary["variants"][1]["role"], "live");
    let live = &primary["variants"][1]["media"];
    assert_eq!(live["extension"], "mov");
    assert_eq!(downloads.load(Ordering::SeqCst), 3);

    verify_motion_access(&media, &router, primary, live).await;
    worker.abort();
    provider.abort();
}

/// Confirm range delivery and that publishing a still does not publish its companions.
async fn verify_motion_access(media: &Media, router: &Router, primary: &Value, live: &Value) {
    let playback_url = live["playback_url"].as_str().unwrap();
    let response = media.content(playback_url, Some("bytes=0-15")).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()["content-type"], "video/mp4");
    assert_eq!(
        &response.into_body().collect().await.unwrap().to_bytes()[..],
        &source_bytes("IMG_1234.MOV").0[..16]
    );
    let visitor = Client::visitor(router);
    let live_token = live["token"].as_str().unwrap();
    let public_live = format!("/v1/public/live/{live_token}");
    assert_eq!(
        visitor
            .request("GET", &public_live, Value::Null)
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let edited = mori::features::videos::get(&media.state, primary["id"].as_str().unwrap())
        .await
        .unwrap();
    media.visibility(&edited, "public").await;
    let public = visitor
        .request("GET", "/v1/albums/versions", Value::Null)
        .await
        .body;
    assert_eq!(public["total"], 1);
    assert!(public["videos"][0]["variants"].is_null());
    let motion = mori::features::videos::get(&media.state, live["id"].as_str().unwrap())
        .await
        .unwrap();
    media.visibility(&motion, "public").await;
    let public = visitor
        .request("GET", "/v1/albums/versions", Value::Null)
        .await
        .body;
    assert_eq!(public["total"], 1);
    assert_eq!(
        public["videos"][0]["variants"][0]["media"]["playback_url"],
        public_live
    );
    assert_eq!(
        visitor
            .request("HEAD", &public_live, Value::Null)
            .await
            .status,
        StatusCode::OK
    );
}

/// The first rejected album read exposes reconnect guidance and pauses background sync.
async fn verify_web_access_error(admin: &Client<'_>, top: &str, albums: &str) {
    let problem = admin.request("GET", albums, Value::Null).await;
    assert_eq!(problem.status, StatusCode::CONFLICT);
    assert!(
        problem.body["error"]
            .as_str()
            .unwrap()
            .contains("iCloud.com")
    );
    let state = admin.request("GET", top, Value::Null).await.body;
    assert_eq!(state["needs_auth"], true);
    assert_eq!(state["last_error"], problem.body["error"]);
}

/// A due persisted schedule is consumed by the worker without a manual sync request.
async fn verify_schedule(admin: &Client<'_>, state: &mori::app::AppState, top: &str) {
    let settings = format!("{top}/schedule");
    let mut rule = json!({"automatic":true,"frequency":"weekly","local_time":"03:00","timezone":"Asia/Shanghai","optimization":null});
    assert_eq!(
        admin.request("PUT", &settings, rule.clone()).await.status,
        StatusCode::BAD_REQUEST
    );
    rule["weekday"] = json!("saturday");
    assert_eq!(
        admin.request("PUT", &settings, rule.clone()).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        admin.request("GET", top, Value::Null).await.body["schedule"],
        rule
    );
    let idle_at = mori::app::now();
    sqlx::query("UPDATE icloud_schedule SET next_sync=?,queued_at=?,last_sync=NULL WHERE id=1")
        .bind(idle_at)
        .bind(idle_at + 300)
        .execute(&state.db)
        .await
        .unwrap();
    let scheduler = tokio::spawn(icloud::run(state.clone()));
    let result = completed(admin, top).await;
    scheduler.abort();
    assert_eq!(result["skipped"], 1);
    assert!(result["next_sync"].as_i64().unwrap() > idle_at);
}

/// Exercise authorization and exchange a fake Apple challenge through the public routes.
async fn bind_account<'a>(
    state: &mori::app::AppState,
    router: &'a axum::Router,
    top: &str,
    connect: &str,
    albums: &str,
) -> Client<'a> {
    assert_eq!(
        Client::visitor(router)
            .request("GET", top, Value::Null)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let admin = Client::admin(router).await;
    let initial = admin.request("GET", top, Value::Null).await.body;
    assert_eq!(initial["schedule"]["automatic"], false);
    assert_eq!(initial["schedule"]["frequency"], "weekly");
    assert_eq!(initial["schedule"]["weekday"], "sunday");
    let challenge = admin.request("POST", connect, json!({
        "action":"start","account":"owner@example.com","password":"apple-password-only-for-test","region":"china","upload_optimization":"quality"
    })).await;
    assert_eq!(challenge.status, StatusCode::OK);
    assert_eq!(challenge.body["state"], "challenge");
    assert!(challenge.body.get("session").is_none());
    let connected = admin
        .request(
            "POST",
            connect,
            json!({
                "action":"answer","challenge":challenge.body["id"],"answer":"123456"
            }),
        )
        .await;
    assert_eq!(connected.body, json!({"state":"connected"}));
    let credentials: Vec<u8> = sqlx::query_scalar("SELECT credentials FROM icloud_connection")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&credentials).contains("test-token"));
    assert_eq!(
        admin.request("GET", albums, Value::Null).await.body,
        json!([{"path":"PrimarySync/Trips","name":"Trips"}])
    );

    admin
}
