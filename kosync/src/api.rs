use std::sync::{Arc, MutexGuard};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::db::{self, ProgressInput, User};
use crate::{AppState, now_secs, secure_eq};

pub type ApiResult<T> = Result<T, ApiError>;

pub struct ApiError {
    status: StatusCode,
    code: u16,
    message: &'static str,
}

impl ApiError {
    fn new(status: StatusCode, code: u16, message: &'static str) -> Self {
        Self {
            status,
            code,
            message,
        }
    }

    fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, 2001, "Unauthorized")
    }

    fn invalid() -> Self {
        Self::new(StatusCode::FORBIDDEN, 2003, "Invalid request")
    }

    fn document_missing() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            2004,
            "Field 'document' not provided.",
        )
    }

    fn bad_json() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            103,
            "Could not parse JSON in body.",
        )
    }

    fn not_a_hash() -> Self {
        Self::new(StatusCode::BAD_REQUEST, 104, "Body should be a JSON hash.")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"code": self.code, "message": self.message})),
        )
            .into_response()
    }
}

fn db_error(error: rusqlite::Error) -> ApiError {
    eprintln!("kosync: database error: {error}");
    ApiError::new(StatusCode::BAD_GATEWAY, 2000, "Unknown server error.")
}

fn lock(state: &AppState) -> MutexGuard<'_, Connection> {
    state
        .db
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn credentials(headers: &HeaderMap) -> Option<(&str, &str)> {
    let username = headers.get("x-auth-user")?.to_str().ok()?;
    let key = headers.get("x-auth-key")?.to_str().ok()?;
    if username.is_empty() || key.is_empty() {
        return None;
    }
    Some((username, key))
}

fn authenticate(conn: &Connection, headers: &HeaderMap) -> ApiResult<User> {
    let (username, key) = credentials(headers).ok_or_else(ApiError::unauthorized)?;
    let user = db::get_user_by_name(conn, username).map_err(db_error)?;
    match user {
        Some(user) if secure_eq(&user.auth_key, key) => {
            let _ = db::touch_user(conn, user.id, now_secs());
            Ok(user)
        }
        _ => Err(ApiError::unauthorized()),
    }
}

fn parse_object(body: &Bytes) -> ApiResult<Map<String, Value>> {
    if body.is_empty() {
        return Err(ApiError::bad_json());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(_) => Err(ApiError::not_a_hash()),
        Err(_) => Err(ApiError::bad_json()),
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

pub async fn healthcheck() -> Json<Value> {
    Json(json!({"state": "OK"}))
}

pub async fn create_user(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if !state.registration_enabled {
        return Err(ApiError::new(
            StatusCode::PAYMENT_REQUIRED,
            2005,
            "User registration is disabled.",
        ));
    }

    let object = parse_object(&body)?;
    let username = object.get("username").and_then(Value::as_str).unwrap_or("");
    let password = object.get("password").and_then(Value::as_str).unwrap_or("");

    if username.is_empty() || username.contains(':') || password.is_empty() {
        return Err(ApiError::invalid());
    }

    let created = {
        let conn = lock(&state);
        db::create_user(&conn, username, password, now_secs()).map_err(db_error)?
    };

    if !created {
        return Err(ApiError::new(
            StatusCode::PAYMENT_REQUIRED,
            2002,
            "Username is already registered.",
        ));
    }

    println!("kosync: registered user {username:?}");
    Ok((StatusCode::CREATED, Json(json!({"username": username}))))
}

pub async fn users_auth(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let conn = lock(&state);
    authenticate(&conn, &headers)?;
    Ok(Json(json!({"authorized": "OK"})))
}

pub async fn put_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let object = parse_object(&body)?;

    let document = object
        .get("document")
        .and_then(Value::as_str)
        .filter(|doc| !doc.is_empty() && !doc.contains(':') && !doc.contains('/'))
        .ok_or_else(ApiError::document_missing)?;

    let percentage = object
        .get("percentage")
        .and_then(number)
        .ok_or_else(ApiError::invalid)?;

    let progress = match object.get("progress") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return Err(ApiError::invalid()),
    };

    let device = object
        .get("device")
        .and_then(Value::as_str)
        .ok_or_else(ApiError::invalid)?;
    let device_id = object.get("device_id").and_then(Value::as_str);

    let metadata = object.get("metadata").and_then(Value::as_object);
    let title = metadata
        .and_then(|m| m.get("title"))
        .and_then(Value::as_str);
    let authors = metadata
        .and_then(|m| m.get("authors"))
        .and_then(Value::as_str);
    let filename = metadata
        .and_then(|m| m.get("filename"))
        .and_then(Value::as_str);

    let timestamp = now_secs();
    let conn = lock(&state);
    let user = authenticate(&conn, &headers)?;

    db::upsert_progress(
        &conn,
        user.id,
        &ProgressInput {
            document,
            progress: &progress,
            percentage,
            device,
            device_id,
            title,
            authors,
            filename,
        },
        timestamp,
    )
    .map_err(db_error)?;

    Ok(Json(json!({
        "document": document,
        "timestamp": timestamp,
    })))
}

pub async fn get_progress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(document): Path<String>,
) -> ApiResult<Json<Value>> {
    let conn = lock(&state);
    let user = authenticate(&conn, &headers)?;
    let record = db::get_progress(&conn, user.id, &document).map_err(db_error)?;

    let Some(record) = record else {
        // The client detects "no progress" by the absence of `percentage`, so
        // this must be 200 with an empty object, not a 404.
        return Ok(Json(json!({})));
    };

    let mut object = Map::new();
    object.insert("document".to_string(), json!(record.document));
    object.insert("percentage".to_string(), json!(record.percentage));
    object.insert("progress".to_string(), json!(record.progress));
    object.insert("device".to_string(), json!(record.device));
    if let Some(device_id) = record.device_id {
        object.insert("device_id".to_string(), json!(device_id));
    }
    object.insert("timestamp".to_string(), json!(record.timestamp));

    Ok(Json(Value::Object(object)))
}

pub async fn delete_me(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    let (username, key) = credentials(&headers).ok_or_else(ApiError::unauthorized)?;
    let conn = lock(&state);

    let Some(user) = db::get_user_by_name(&conn, username).map_err(db_error)? else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            2006,
            "Account not found.",
        ));
    };

    if !secure_eq(&user.auth_key, key) {
        return Err(ApiError::unauthorized());
    }

    db::delete_user(&conn, user.id).map_err(db_error)?;
    println!("kosync: deleted user {username:?}");
    Ok(Json(json!({"deleted": true})))
}

pub async fn change_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let object = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .ok_or_else(ApiError::invalid)?;

    let new_key = object
        .get("password")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
        .ok_or_else(ApiError::invalid)?;

    let conn = lock(&state);
    let user = authenticate(&conn, &headers)?;
    db::update_password(&conn, user.id, new_key).map_err(db_error)?;

    Ok(Json(json!({"updated": true})))
}
