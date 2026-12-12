use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::extract::FromRequestParts;
use axum::http::{header, request::Parts};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::Utc;
use rand::RngCore;
use sha2::{Digest, Sha256};
use time::Duration;

use crate::{error::AppError, models::UserPublic, AppState};

pub const SESSION_COOKIE_NAME: &str = "session_id";
pub const SESSION_TTL_DAYS: i64 = 7;

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user: UserPublic,
    pub token_hash: String,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let bearer_token = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| {
                let trimmed = raw.trim();
                trimmed
                    .strip_prefix("Bearer ")
                    .or_else(|| trimmed.strip_prefix("bearer "))
            })
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);

        let raw_token = if let Some(tok) = bearer_token {
            tok
        } else {
            let jar = CookieJar::from_headers(&parts.headers);
            jar.get(SESSION_COOKIE_NAME)
                .map(|c| c.value().trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or(AppError::Unauthorized)?
        };

        let token_hash = hash_session_token(&raw_token);
        let user = state
            .db
            .get_user_by_session_hash(&token_hash, Utc::now())
            .await?
            .ok_or(AppError::Unauthorized)?;

        Ok(AuthUser { user, token_hash })
    }
}

pub async fn hash_password(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|e| AppError::Internal(format!("password hashing failed: {e}")))
    })
    .await
    .map_err(|e| AppError::Internal(format!("blocking task failed: {e}")))?
}

pub async fn verify_password(password: String, expected_hash: String) -> Result<bool, AppError> {
    tokio::task::spawn_blocking(move || {
        let parsed = PasswordHash::new(&expected_hash)
            .map_err(|e| AppError::Internal(format!("invalid stored password hash: {e}")))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await
    .map_err(|e| AppError::Internal(format!("blocking task failed: {e}")))?
}

/// Returns `(raw_token_for_cookie, sha256_hex_for_db)`.
pub fn generate_session_token() -> (String, String) {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let raw = hex::encode(bytes);
    let hash = hash_session_token(&raw);
    (raw, hash)
}

pub fn hash_session_token(raw_token: &str) -> String {
    let digest = Sha256::digest(raw_token.as_bytes());
    hex::encode(digest)
}

pub fn build_session_cookie(raw_token: String, secure: bool) -> Cookie<'static> {
    let same_site = if secure { SameSite::None } else { SameSite::Lax };
    Cookie::build((SESSION_COOKIE_NAME, raw_token))
        .http_only(true)
        .same_site(same_site)
        .secure(secure)
        .path("/")
        .max_age(Duration::days(SESSION_TTL_DAYS))
        .build()
}

pub fn build_clear_cookie(secure: bool) -> Cookie<'static> {
    let same_site = if secure { SameSite::None } else { SameSite::Lax };
    Cookie::build((SESSION_COOKIE_NAME, ""))
        .http_only(true)
        .same_site(same_site)
        .secure(secure)
        .path("/")
        .max_age(Duration::ZERO)
        .build()
}
