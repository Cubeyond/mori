// SPDX-FileCopyrightText: 2026 Cubeyond
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Administrator name configuration and operator password setup.

use super::{hash_password, valid_new_password};
use sqlx::SqlitePool;

/// Validate the configured administrator name.
///
/// # Errors
/// Returns an error for an empty, oversized, or control-character name.
pub fn validate_username(username: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !username.is_empty() && username.len() <= 64 && !username.chars().any(char::is_control),
        "MORI_ADMIN_USERNAME must contain 1-64 bytes without control characters"
    );
    Ok(())
}

/// Apply the configured administrator name and revoke sessions only when it changes.
///
/// # Errors
/// Returns database errors.
pub async fn configure_username(pool: &SqlitePool, username: &str) -> anyhow::Result<()> {
    let mut transaction = pool.begin().await?;
    let updated = sqlx::query("UPDATE admin SET username=? WHERE id=1 AND username<>?")
        .bind(username)
        .bind(username)
        .execute(&mut *transaction)
        .await?;
    if updated.rows_affected() != 0 {
        sqlx::query("DELETE FROM sessions")
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(())
}

/// Initialize or reset the password through the trusted operator command.
///
/// # Errors
/// Returns credential validation, password-worker, hashing, or database errors.
pub async fn set_password(
    pool: &SqlitePool,
    username: &str,
    password: String,
) -> anyhow::Result<()> {
    validate_username(username)?;
    anyhow::ensure!(
        valid_new_password(&password),
        "password must be 12..=1024 bytes"
    );
    let hash = tokio::task::spawn_blocking(move || hash_password(&password)).await??;
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "INSERT INTO admin(id,username,password_hash) VALUES(1,?,?) \
         ON CONFLICT(id) DO UPDATE SET password_hash=excluded.password_hash",
    )
    .bind(username)
    .bind(hash)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM sessions")
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}
