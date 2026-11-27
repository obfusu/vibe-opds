use std::sync::Arc;

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;

use crate::db::{self, User};
use crate::util::secure_eq;
use crate::{AppState, now_secs};

const CACHE_SECONDS: i64 = 300;
const CACHE_LIMIT: usize = 256;

pub fn forget_cached(state: &AppState, username: &str) {
    state
        .auth_cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(username);
}

pub fn basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, encoded) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let encoded = encoded.trim();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .or_else(|_| {
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(encoded.trim_end_matches('='))
        })
        .ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (username, password) = decoded.split_once(':')?;
    if username.is_empty() {
        return None;
    }
    Some((username.to_string(), password.to_string()))
}

pub fn user_unauthorized() -> Response {
    let mut response = (StatusCode::UNAUTHORIZED, "Authentication required\n").into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Simple OPDS\", charset=\"UTF-8\""),
    );
    response
}

pub fn internal_error() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal server error\n").into_response()
}

/// Validate HTTP Basic credentials against the users table. Returns `None`
/// when the catalog is public.
pub async fn require_user(
    state: &Arc<AppState>,
    headers: &HeaderMap,
) -> Result<Option<User>, Response> {
    if state.public {
        return Ok(None);
    }

    let Some((username, password)) = basic_credentials(headers) else {
        return Err(user_unauthorized());
    };

    // The administrator may also browse the catalog, which keeps the download
    // and cover links on the admin dashboard working in the browser.
    if secure_eq(&username, &state.admin_user) && secure_eq(&password, &state.admin_password) {
        return Ok(None);
    }

    let found = {
        let connection = state
            .db
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        db::find_user(&connection, &username).map_err(|error| {
            eprintln!("opds: database error: {error}");
            internal_error()
        })?
    };

    let Some((user, password_hash)) = found else {
        return Err(user_unauthorized());
    };

    let now = now_secs();
    let cached = {
        let mut cache = state
            .auth_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.retain(|_, (_, expires)| *expires > now);
        cache
            .get(&username)
            .filter(|(cached_password, _)| secure_eq(cached_password, &password))
            .is_some()
    };

    if !cached {
        let attempt = password.clone();
        let verified =
            tokio::task::spawn_blocking(move || db::verify_password(&password_hash, &attempt))
                .await
                .unwrap_or(false);
        if !verified {
            return Err(user_unauthorized());
        }

        let mut cache = state
            .auth_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(username.clone(), (password.clone(), now + CACHE_SECONDS));
    }

    {
        let connection = state
            .db
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = db::touch_user(&connection, user.id, now_secs()) {
            eprintln!("opds: could not update last seen: {error}");
        }
    }

    Ok(Some(user))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(value: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static(value));
        headers
    }

    #[test]
    fn basic_credentials_are_parsed() {
        assert_eq!(
            basic_credentials(&header("Basic cmVhZGVyOmh1bnRlcjI=")),
            Some(("reader".to_string(), "hunter2".to_string()))
        );
        assert_eq!(
            basic_credentials(&header("basic cmVhZGVyOmh1bnRlcjI")),
            Some(("reader".to_string(), "hunter2".to_string()))
        );
    }

    #[test]
    fn malformed_credentials_are_rejected() {
        assert!(basic_credentials(&header("Bearer token")).is_none());
        assert!(basic_credentials(&header("Basic !!!")).is_none());
        assert!(basic_credentials(&header("Basic bm9jb2xvbg==")).is_none());
        assert!(basic_credentials(&header("Basic OnBhc3N3b3Jk")).is_none());
    }
}
