// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Auth HTTP contracts with isolated state.

use crate::support::{call, login, setup};
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use mori::{app::AppState, http};
use serde_json::{Value, json};
use tower::ServiceExt;

/// Authenticated password mutation path.
const PASSWORD_PATH: &str = "/v1/auth/password";
/// Original credential installed by the shared fixture.
const OLD_PASSWORD: &str = "a-long-test-password";
/// Replacement credential with a valid length.
const NEW_PASSWORD: &str = "a-new-long-password";

#[tokio::test]
/// Restarting with the same administrator name preserves the stored hash and sessions.
async fn startup_preserves_existing_credentials() {
    let (state, router, _directory) = setup().await;
    let (cookie, _) = login(&router).await;
    let original_hash = stored_hash(&state).await;
    let upgraded = AppState::new((*state.config).clone()).await.unwrap();
    assert_eq!(stored_hash(&upgraded).await, original_hash);
    let router = http::router(upgraded);
    assert!(authenticated(&router, &cookie).await);
    login(&router).await;

    let mut config = (*state.config).clone();
    config.admin_username = "owner".into();
    let renamed = AppState::new(config).await.unwrap();
    assert_eq!(stored_hash(&renamed).await, original_hash);
    let router = http::router(renamed);
    assert!(!authenticated(&router, &cookie).await);
    assert_eq!(
        call(
            &router,
            "POST",
            "/v1/auth/login",
            None,
            None,
            json!({"username":"owner","password":OLD_PASSWORD}),
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
/// Reject password changes without administrator, CSRF, Origin, and current-password proof.
async fn password_change_checks_authentication_and_validation() {
    let (state, router, _directory) = setup().await;
    let (cookie, csrf) = login(&router).await;
    let original_hash = stored_hash(&state).await;
    let payload = json!({"current_password":OLD_PASSWORD,"new_password":NEW_PASSWORD});
    assert_eq!(
        call(&router, "PUT", PASSWORD_PATH, None, None, payload.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &router,
            "PUT",
            PASSWORD_PATH,
            Some(&cookie),
            None,
            payload.clone()
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let foreign = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(PASSWORD_PATH)
                .header("origin", "https://example.com")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf)
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    for invalid in ["short".into(), "é".repeat(513)] {
        assert_eq!(
            call(
                &router,
                "PUT",
                PASSWORD_PATH,
                Some(&cookie),
                Some(&csrf),
                json!({"current_password":OLD_PASSWORD,"new_password":invalid}),
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    let (status, _, body) = call(
        &router,
        "PUT",
        PASSWORD_PATH,
        Some(&cookie),
        Some(&csrf),
        json!({"current_password":"wrong-password","new_password":NEW_PASSWORD}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "Current password is incorrect");
    assert_eq!(
        call(
            &router,
            "PUT",
            PASSWORD_PATH,
            Some(&cookie),
            Some(&csrf),
            payload,
        )
        .await
        .0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(stored_hash(&state).await, original_hash);
    assert!(authenticated(&router, &cookie).await);
}

#[tokio::test]
/// Persist the new password and replace all existing cookies with one fresh session.
async fn password_change_rotates_sessions_and_survives_restart() {
    let (state, router, _directory) = setup().await;
    let (cookie, csrf) = login(&router).await;
    let (other_cookie, _) = login(&router).await;
    let previous_hash = stored_hash(&state).await;
    let (status, headers, body) = call(
        &router,
        "PUT",
        PASSWORD_PATH,
        Some(&cookie),
        Some(&csrf),
        json!({"current_password":OLD_PASSWORD,"new_password":NEW_PASSWORD}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], true);
    assert_ne!(body["csrf"], csrf);
    let set_cookie = headers["set-cookie"].to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly"));
    let new_cookie = set_cookie.split(';').next().unwrap();
    assert_ne!(new_cookie, cookie);
    assert_ne!(new_cookie, other_cookie);
    assert!(!authenticated(&router, &cookie).await);
    assert!(!authenticated(&router, &other_cookie).await);
    assert!(authenticated(&router, new_cookie).await);
    let replacement = stored_hash(&state).await;
    assert!(replacement.starts_with("$argon2id$"));
    assert_ne!(replacement, previous_hash);

    let restarted = AppState::new((*state.config).clone()).await.unwrap();
    assert_eq!(stored_hash(&restarted).await, replacement);
    let router = http::router(restarted);
    assert!(authenticated(&router, new_cookie).await);
    assert_eq!(
        call(
            &router,
            "POST",
            "/v1/auth/login",
            None,
            None,
            json!({"password":NEW_PASSWORD}),
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &router,
            "POST",
            "/v1/auth/login",
            None,
            None,
            json!({"password":OLD_PASSWORD}),
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
}

/// Read the stored password record without exposing it outside the disposable test.
async fn stored_hash(state: &AppState) -> String {
    sqlx::query_scalar("SELECT password_hash FROM admin WHERE id=1")
        .fetch_one(&state.db)
        .await
        .unwrap()
}

/// Ask the session endpoint whether the given browser cookie still grants access.
async fn authenticated(router: &axum::Router, cookie: &str) -> bool {
    let (status, _, body) = call(
        router,
        "GET",
        "/v1/auth/session",
        Some(cookie),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    body["authenticated"].as_bool().unwrap()
}
