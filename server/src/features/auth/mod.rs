// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Single-administrator sessions, password verification, and CSRF enforcement.

/// Operator account provisioning.
mod bootstrap;
pub use bootstrap::set_password;
pub(crate) use bootstrap::{configure_username, validate_username};
/// Early administrator authorization and request-scoped storage coordination.
mod admin;
pub use admin::{Admin, SameOrigin};

use crate::{
    app::{AppState, now, random_id},
    http::error::{Error, Result, bad},
};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqliteTransaction;
use tokio::sync::OwnedSemaphorePermit;
use utoipa::ToSchema;

/// Maximum size accepted before performing password work.
const MAX_PASSWORD_BYTES: usize = 1024;
/// Lifetime of an issued session in both the database and browser.
const SESSION_SECONDS: i64 = 86_400;
/// Shared response for a busy password worker or an active retry delay.
const TRY_AGAIN: Error = Error(StatusCode::TOO_MANY_REQUESTS, "Try again shortly");
/// Shared login failure for unverified or superseded credentials.
const INVALID_CREDENTIALS: Error = Error(StatusCode::UNAUTHORIZED, "Invalid credentials");
/// Response for a cookie without a live session.
const SESSION_EXPIRED: Error = Error(StatusCode::UNAUTHORIZED, "Session expired");
/// Sanitized failure if the password worker terminates unexpectedly.
const PASSWORD_WORKER_ERROR: Error = Error(
    StatusCode::INTERNAL_SERVER_ERROR,
    "Password verification failed",
);

/// Password submitted to establish the single administrator session.
#[derive(Deserialize, ToSchema)]
pub struct Login {
    /// Configured administrator name; omitted legacy requests use root.
    #[serde(default = "default_username")]
    username: String,
    /// Administrator password; never persisted or logged in plaintext.
    password: String,
}
/// Preserve the default account name for older password-only clients.
fn default_username() -> String {
    "root".into()
}

/// Current credentials and the replacement password submitted by the administrator.
#[derive(Deserialize, ToSchema)]
pub struct PasswordChange {
    /// Password used to prove control of the administrator account.
    current_password: String,
    /// Replacement password, stored only as an Argon2id hash.
    new_password: String,
}

/// Session discovery response, including CSRF only for authenticated callers.
#[derive(Serialize, ToSchema)]
pub struct Session {
    /// Whether the supplied administrator session is valid.
    pub authenticated: bool,
    /// Session-bound CSRF value returned only to its authenticated browser.
    #[schema(required = true)]
    pub csrf: Option<String>,
}

/// Validate the password length for a new credential.
fn valid_new_password(password: &str) -> bool {
    (12..=MAX_PASSWORD_BYTES).contains(&password.len())
}

/// Hash a password using the memory-bounded Argon2id configuration.
fn hash_password(password: &str) -> anyhow::Result<String> {
    Ok(Argon2::default()
        .hash_password(
            password.as_bytes(),
            &SaltString::generate(&mut rand::rngs::OsRng),
        )?
        .to_string())
}

/// Verify a password against its stored Argon2id hash.
fn password_matches(password: &str, stored: &str) -> bool {
    PasswordHash::new(stored).is_ok_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

/// Bound Argon2 work and apply the shared password retry policy.
async fn password_slot(s: &AppState) -> Result<OwnedSemaphorePermit> {
    let slot = s
        .password_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| TRY_AGAIN)?;
    if s.login_backoff.lock().await.1 > now() {
        return Err(TRY_AGAIN);
    }
    Ok(slot)
}

/// Record a password attempt for the shared retry limit.
async fn record_attempt(s: &AppState, valid: bool) {
    let mut backoff = s.login_backoff.lock().await;
    if valid {
        *backoff = (0, 0);
    } else {
        backoff.0 = (backoff.0 + 1).min(8);
        backoff.1 = now() + (1i64 << backoff.0);
    }
}

/// Hash an opaque session value before storing or looking it up.
fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}
/// Choose the secure host-only cookie name for the configured origin.
fn cookie_name(s: &AppState) -> &'static str {
    if s.config.public_url.starts_with("https:") {
        "__Host-mori"
    } else {
        "mori_dev"
    }
}
/// Set or expire the host-only session cookie using the configured transport.
fn session_cookie(s: &AppState, value: &str, max_age: i64) -> Result<HeaderMap> {
    let secure = if s.config.public_url.starts_with("https:") {
        "; Secure"
    } else {
        ""
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        format!(
            "{}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}",
            cookie_name(s)
        )
        .parse()
        .map_err(|_| bad("Invalid cookie configuration"))?,
    );
    Ok(headers)
}

/// Establish a session only while the verified credentials are still current.
async fn issue_session(
    s: &AppState,
    tx: &mut SqliteTransaction<'_>,
    username: &str,
    password_hash: &str,
) -> Result<(HeaderMap, Json<Session>)> {
    let value = format!("{}{}", random_id(), random_id());
    let headers = session_cookie(s, &value, SESSION_SECONDS)?;
    let csrf = random_id();
    let inserted = sqlx::query(
        "INSERT INTO sessions(token_hash,csrf,expires_at) SELECT ?,?,? \
         FROM admin WHERE id=1 AND username=? AND password_hash=?",
    )
    .bind(digest(&value))
    .bind(&csrf)
    .bind(now() + SESSION_SECONDS)
    .bind(username)
    .bind(password_hash)
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(INVALID_CREDENTIALS);
    }
    Ok((
        headers,
        Json(Session {
            authenticated: true,
            csrf: Some(csrf),
        }),
    ))
}

/// Extract a syntactically valid session value from the request cookies.
fn token(s: &AppState, h: &HeaderMap) -> Option<String> {
    h.get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            (name == cookie_name(s)
                && value.len() == 64
                && value.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| value.to_owned())
        })
}
/// Reject mutations whose browser origin differs from the configured origin.
///
/// # Errors
/// Returns 403 when the Origin header is absent or differs from the configured origin.
pub fn check_origin(s: &AppState, h: &HeaderMap) -> Result<()> {
    if h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) != Some(s.config.public_url.as_str()) {
        return Err(Error(StatusCode::FORBIDDEN, "Invalid request origin"));
    }
    Ok(())
}
/// Validate the administrator session and, for mutations, Origin and CSRF.
///
/// # Errors
/// Returns 401 for invalid sessions, 403 for Origin or CSRF failures, or a database error.
pub async fn require(s: &AppState, h: &HeaderMap, mutation: bool) -> Result<String> {
    Ok(authenticated_session(s, h, mutation).await?.csrf)
}

/// Session identity validated before processing a password change.
pub(crate) struct AuthenticatedSession {
    /// Digest of the opaque cookie value used for database updates.
    token_hash: String,
    /// Mutation credential bound to the cookie.
    csrf: String,
}

impl FromRequestParts<AppState> for AuthenticatedSession {
    /// Reject missing, expired, or cross-origin sessions before reading password fields.
    type Rejection = Error;

    /// Verify the session and its mutation credentials.
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        authenticated_session(state, &parts.headers, true).await
    }
}

/// Resolve the session's cookie digest and confirm its CSRF token for mutations.
async fn authenticated_session(
    s: &AppState,
    h: &HeaderMap,
    mutation: bool,
) -> Result<AuthenticatedSession> {
    let value = token(s, h).ok_or(Error(StatusCode::UNAUTHORIZED, "Log in required"))?;
    let token_hash = digest(&value);
    let csrf: Option<String> =
        sqlx::query_scalar("SELECT csrf FROM sessions WHERE token_hash=? AND expires_at>?")
            .bind(&token_hash)
            .bind(now())
            .fetch_optional(&s.db)
            .await?;
    let csrf = csrf.ok_or(SESSION_EXPIRED)?;
    if mutation {
        check_origin(s, h)?;
        if h.get("x-csrf-token").and_then(|v| v.to_str().ok()) != Some(csrf.as_str()) {
            return Err(Error(StatusCode::FORBIDDEN, "Invalid CSRF token"));
        }
    }
    Ok(AuthenticatedSession { token_hash, csrf })
}

/// Verify the administrator password and establish a revocable session.
///
/// # Errors
/// Returns authentication, rate-limit, bootstrap, header, password-worker, or database errors.
#[utoipa::path(
    post,
    path = "/v1/auth/login",
    request_body = Login,
    responses(
        (status = 200, body = Session),
        (status = 401, description = "Invalid password"),
        (status = 429, description = "Try later"),
    ),
)]
pub async fn login(
    State(s): State<AppState>,
    _origin: SameOrigin,
    Json(input): Json<Login>,
) -> Result<(HeaderMap, Json<Session>)> {
    if input.password.len() > MAX_PASSWORD_BYTES {
        return Err(bad("Password too long"));
    }
    let slot = password_slot(&s).await?;
    let stored: Option<(String, String)> =
        sqlx::query_as("SELECT username,password_hash FROM admin WHERE id=1")
            .fetch_optional(&s.db)
            .await?;
    let stored = stored.ok_or(Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "Administrator has not been initialized",
    ))?;
    let (stored, valid) = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let valid = password_matches(&input.password, &stored.1) && input.username == stored.0;
        (stored, valid)
    })
    .await
    .map_err(|_| PASSWORD_WORKER_ERROR)?;
    record_attempt(&s, valid).await;
    if !valid {
        return Err(INVALID_CREDENTIALS);
    }
    let mut tx = s.db.begin().await?;
    sqlx::query("DELETE FROM sessions WHERE expires_at<=?")
        .bind(now())
        .execute(&mut *tx)
        .await?;
    let response = issue_session(&s, &mut tx, &stored.0, &stored.1).await?;
    tx.commit().await?;
    Ok(response)
}

/// Replace the administrator password and rotate the requesting browser's session.
///
/// # Errors
/// Returns authentication, Origin, CSRF, password validation, retry-limit, or database errors.
#[utoipa::path(
    put,
    path = "/v1/auth/password",
    request_body = PasswordChange,
    responses(
        (status = 200, body = Session),
        (status = 400, description = "Invalid password length"),
        (status = 401, description = "Log in required or session expired"),
        (status = 403, description = "Invalid Origin, CSRF token, or current password"),
        (status = 429, description = "Try later"),
    ),
    security(("session" = [])),
)]
pub(crate) async fn change_password(
    State(s): State<AppState>,
    session: AuthenticatedSession,
    Json(input): Json<PasswordChange>,
) -> Result<(HeaderMap, Json<Session>)> {
    if input.current_password.len() > MAX_PASSWORD_BYTES {
        return Err(bad("Current password too long"));
    }
    if !valid_new_password(&input.new_password) {
        return Err(bad("New password must be 12–1024 bytes"));
    }
    let slot = password_slot(&s).await?;
    let (username, previous_hash): (String, String) =
        sqlx::query_as("SELECT username,password_hash FROM admin WHERE id=1")
            .fetch_optional(&s.db)
            .await?
            .ok_or(SESSION_EXPIRED)?;
    let verified_hash = previous_hash.clone();
    let replacement = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        password_matches(&input.current_password, &verified_hash)
            .then(|| hash_password(&input.new_password))
            .transpose()
    })
    .await
    .map_err(|_| PASSWORD_WORKER_ERROR)?
    .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "Password update failed"))?;
    record_attempt(&s, replacement.is_some()).await;
    let replacement = replacement.ok_or(Error(
        StatusCode::FORBIDDEN,
        "Current password is incorrect",
    ))?;

    let mut tx = s.db.begin().await?;
    let updated = sqlx::query(
        "UPDATE admin SET password_hash=? WHERE id=1 AND username=? AND password_hash=? \
         AND EXISTS(SELECT 1 FROM sessions WHERE token_hash=? AND expires_at>?)",
    )
    .bind(&replacement)
    .bind(&username)
    .bind(&previous_hash)
    .bind(session.token_hash)
    .bind(now())
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(SESSION_EXPIRED);
    }
    sqlx::query("DELETE FROM sessions")
        .execute(&mut *tx)
        .await?;
    let response = issue_session(&s, &mut tx, &username, &replacement).await?;
    tx.commit().await?;
    Ok(response)
}
/// Report session validity and its associated CSRF token.
///
/// # Errors
/// Returns a database error; absent or expired sessions produce an unauthenticated response.
#[utoipa::path(
    get,
    path = "/v1/auth/session",
    responses((status = 200, body = Session)),
)]
pub async fn session(State(s): State<AppState>, h: HeaderMap) -> Result<Json<Session>> {
    match require(&s, &h, false).await {
        Ok(csrf) => Ok(Json(Session {
            authenticated: true,
            csrf: Some(csrf),
        })),
        Err(Error(StatusCode::UNAUTHORIZED, _)) => Ok(Json(Session {
            authenticated: false,
            csrf: None,
        })),
        Err(e) => Err(e),
    }
}
/// Revoke the current session and expire its browser cookie.
///
/// # Errors
/// Returns authentication, Origin, CSRF, cookie-header, or database errors.
#[utoipa::path(
    post,
    path = "/v1/auth/logout",
    responses((status = 204, description = "Session revoked")),
    security(("session" = [])),
)]
pub async fn logout(State(s): State<AppState>, h: HeaderMap) -> Result<(StatusCode, HeaderMap)> {
    let session = authenticated_session(&s, &h, true).await?;
    sqlx::query("DELETE FROM sessions WHERE token_hash=?")
        .bind(session.token_hash)
        .execute(&s.db)
        .await?;
    Ok((StatusCode::NO_CONTENT, session_cookie(&s, "", 0)?))
}
