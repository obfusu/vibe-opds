use std::fmt::Write as _;
use std::sync::{Arc, MutexGuard};

use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use base64::Engine as _;
use md5::{Digest, Md5};
use rusqlite::Connection;
use serde::Deserialize;

use crate::db::{self, UserDocument};
use crate::{AppState, now_secs, secure_eq};

const CSS: &str = r#"
:root {
  --bg: #f4f6f9; --panel: #ffffff; --text: #171a21; --muted: #6a7280;
  --line: #e2e6ec; --accent: #2f6fed; --accent-soft: #e9f0ff;
  --danger: #c0392b; --danger-soft: #fdecea; --shadow: 0 1px 2px rgba(16,24,40,.05);
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #0e1116; --panel: #161a21; --text: #e7eaf0; --muted: #98a0ae;
    --line: #252b35; --accent: #7aa2ff; --accent-soft: #1a2740;
    --danger: #ff7b72; --danger-soft: #3a1d1d; --shadow: none;
  }
}
* { box-sizing: border-box; }
html { -webkit-text-size-adjust: 100%; }
body {
  margin: 0; background: var(--bg); color: var(--text);
  font: 15px/1.55 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
}
a { color: var(--accent); text-decoration: none; }
a:hover { text-decoration: underline; }
code { font: .86em ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; color: var(--muted); }
.top {
  display: flex; align-items: center; justify-content: space-between; gap: 16px;
  padding: 14px 24px; border-bottom: 1px solid var(--line); background: var(--panel);
  position: sticky; top: 0; z-index: 5;
}
.brand { font-weight: 700; font-size: 18px; letter-spacing: -.02em; color: var(--text); }
nav { display: flex; gap: 18px; font-size: 14px; }
main { max-width: 1100px; margin: 0 auto; padding: 24px; }
footer { max-width: 1100px; margin: 0 auto; padding: 8px 24px 32px; color: var(--muted); font-size: 12px; }
h1 { font-size: 24px; letter-spacing: -.02em; margin: 8px 0 4px; }
h2 { font-size: 15px; margin: 0; letter-spacing: -.01em; }
.card {
  background: var(--panel); border: 1px solid var(--line); border-radius: 12px;
  padding: 18px; box-shadow: var(--shadow); margin-bottom: 16px;
}
.card-head { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; margin-bottom: 12px; }
.stats { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px; margin-bottom: 16px; }
.stat {
  background: var(--panel); border: 1px solid var(--line); border-radius: 12px;
  padding: 14px 16px; box-shadow: var(--shadow);
}
.stat .label { display: block; color: var(--muted); font-size: 12px; text-transform: uppercase; letter-spacing: .06em; }
.stat strong { font-size: 26px; letter-spacing: -.03em; font-weight: 650; }
.stat strong.small { font-size: 18px; padding-top: 6px; display: block; }
.grid { display: grid; grid-template-columns: minmax(0, 1.8fr) minmax(280px, 1fr); gap: 16px; align-items: start; }
.table-wrap { overflow-x: auto; margin: 0 -4px; }
table { width: 100%; border-collapse: collapse; font-size: 14px; }
th {
  text-align: left; font-weight: 600; color: var(--muted); font-size: 12px;
  text-transform: uppercase; letter-spacing: .05em; padding: 8px;
  border-bottom: 1px solid var(--line); white-space: nowrap;
}
td { padding: 10px 8px; border-bottom: 1px solid var(--line); vertical-align: middle; }
tr:last-child td { border-bottom: 0; }
.num { text-align: right; }
.book-title { font-weight: 550; max-width: 340px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.sub { margin-top: 2px; font-size: 12px; }
.sub code { font-size: 11px; }
.empty { color: var(--muted); text-align: center; padding: 24px; }
.progress { display: flex; align-items: center; gap: 10px; min-width: 130px; }
.bar { flex: 1; height: 6px; background: var(--line); border-radius: 99px; overflow: hidden; min-width: 60px; }
.bar span { display: block; height: 100%; background: var(--accent); border-radius: 99px; }
.pct { font-variant-numeric: tabular-nums; font-size: 12px; color: var(--muted); width: 44px; text-align: right; }
.pos {
  display: inline-block; max-width: 260px; overflow: hidden; text-overflow: ellipsis;
  white-space: nowrap; vertical-align: bottom;
}
.muted { color: var(--muted); font-size: 13px; }
.stack { display: flex; flex-direction: column; gap: 12px; margin-top: 14px; }
label { display: flex; flex-direction: column; gap: 5px; font-size: 13px; font-weight: 550; }
input {
  width: 100%; padding: 9px 11px; border: 1px solid var(--line); border-radius: 8px;
  background: var(--bg); color: var(--text); font: inherit; font-weight: 400;
}
input:focus { outline: 2px solid var(--accent-soft); border-color: var(--accent); }
.btn {
  display: inline-block; border: 1px solid transparent; border-radius: 8px;
  background: var(--accent); color: #fff; padding: 9px 14px; font: inherit;
  font-weight: 600; font-size: 13px; cursor: pointer; text-align: center;
}
.btn:hover { filter: brightness(1.06); text-decoration: none; }
.btn.ghost { background: transparent; border-color: var(--line); color: var(--text); }
.btn.danger { background: var(--danger-soft); color: var(--danger); }
.hint { color: var(--muted); font-size: 12px; margin: 10px 0 0; }
.notice {
  background: var(--accent-soft); border: 1px solid var(--line); color: var(--text);
  padding: 10px 14px; border-radius: 10px; margin-bottom: 16px; font-size: 14px;
}
.badge {
  display: inline-block; padding: 2px 8px; border-radius: 99px;
  background: var(--accent-soft); color: var(--accent); font-size: 12px; font-weight: 600;
}
.badge.off { background: var(--danger-soft); color: var(--danger); }
.back { font-size: 13px; }
hr { border: 0; border-top: 1px solid var(--line); margin: 18px 0; }
.danger-title { color: var(--danger); }
@media (max-width: 800px) {
  .grid { grid-template-columns: 1fr; }
  .stats { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  main { padding: 16px; }
  .top { padding: 12px 16px; }
}
"#;

#[derive(Deserialize, Default)]
pub struct NoticeQuery {
    msg: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateUserForm {
    username: String,
    password: String,
}

#[derive(Deserialize)]
pub struct PasswordForm {
    password: String,
}

fn lock(state: &AppState) -> MutexGuard<'_, Connection> {
    state
        .db
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub async fn dashboard(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<NoticeQuery>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(unauthorized());
    }

    let (summaries, recent, stats) = {
        let conn = lock(&state);
        (
            db::list_user_summaries(&conn).map_err(db_fail)?,
            db::list_recent_syncs(&conn, 50).map_err(db_fail)?,
            db::stats(&conn, now_secs() - 86_400).map_err(db_fail)?,
        )
    };

    let mut user_rows = String::new();
    if summaries.is_empty() {
        user_rows.push_str(
            r#"<tr><td colspan="5" class="empty">No users yet. Create one here, or register from KOReader.</td></tr>"#,
        );
    }
    for user in &summaries {
        writeln!(
            user_rows,
            r#"<tr>
                <td><a href="/admin/users/{id}">{name}</a></td>
                <td class="num">{books}</td>
                <td>{seen}</td>
                <td>{sync}</td>
                <td class="num"><a class="btn ghost" href="/admin/users/{id}">Manage</a></td>
            </tr>"#,
            id = user.id,
            name = h(&user.username),
            books = user.documents,
            seen = optional_time_cell(user.last_seen),
            sync = optional_time_cell(user.last_sync),
        )
        .unwrap();
    }

    let mut recent_rows = String::new();
    if recent.is_empty() {
        recent_rows.push_str(
            r#"<tr><td colspan="5" class="empty">No reading progress yet. Open a book in KOReader and sync.</td></tr>"#,
        );
    }
    for sync in &recent {
        writeln!(
            recent_rows,
            r#"<tr>
                <td>{updated}</td>
                <td><a href="/admin/users/{user_id}">{username}</a></td>
                <td>{book}</td>
                <td title="{position}">{progress}</td>
                <td>{device}</td>
            </tr>"#,
            updated = time_cell(sync.timestamp),
            user_id = sync.user_id,
            username = h(&sync.username),
            book = book_cell(
                sync.title.as_deref(),
                sync.filename.as_deref(),
                &sync.document
            ),
            position = h(&sync.progress),
            progress = progress_cell(sync.percentage),
            device = h(&sync.device),
        )
        .unwrap();
    }

    let registration = if state.registration_enabled {
        r#"<span class="badge">On</span>"#
    } else {
        r#"<span class="badge off">Off</span>"#
    };

    let body = format!(
        r#"{notice}
<section class="stats">
  <div class="stat"><span class="label">Users</span><strong>{users}</strong></div>
  <div class="stat"><span class="label">Synced books</span><strong>{documents}</strong></div>
  <div class="stat"><span class="label">Updated · 24h</span><strong>{active}</strong></div>
  <div class="stat"><span class="label">Registration</span><strong class="small">{registration}</strong></div>
</section>

<div class="grid">
  <section class="card">
    <div class="card-head"><h2>Users</h2><span class="muted">{user_count} total</span></div>
    <div class="table-wrap"><table>
      <thead><tr><th>User</th><th class="num">Books</th><th>Last seen</th><th>Last sync</th><th></th></tr></thead>
      <tbody>{user_rows}</tbody>
    </table></div>
  </section>

  <aside class="card">
    <h2>Add user</h2>
    <form method="post" action="/admin/users" class="stack">
      <label>Username<input name="username" required autocomplete="off" autocapitalize="none" spellcheck="false"></label>
      <label>Password<input name="password" type="password" required autocomplete="new-password"></label>
      <button class="btn" type="submit">Create user</button>
    </form>
    <p class="hint">Use these same credentials in KOReader's cloud sync settings. The device sends the MD5 of the password.</p>
  </aside>
</div>

<section class="card">
  <div class="card-head"><h2>Recent activity</h2><span class="muted">latest position per book</span></div>
  <div class="table-wrap"><table>
    <thead><tr><th>Updated</th><th>User</th><th>Book</th><th>Progress</th><th>Device</th></tr></thead>
    <tbody>{recent_rows}</tbody>
  </table></div>
</section>"#,
        notice = notice(query.msg.as_deref()),
        users = stats.users,
        documents = stats.documents,
        active = stats.active_24h,
        user_count = summaries.len(),
    );

    Ok(Html(page("Dashboard", &body)).into_response())
}

pub async fn user_detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(query): Query<NoticeQuery>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(unauthorized());
    }

    let (user, documents) = {
        let conn = lock(&state);
        let Some(user) = db::get_user_by_id(&conn, id).map_err(db_fail)? else {
            return Ok(not_found());
        };
        let documents = db::list_user_documents(&conn, id).map_err(db_fail)?;
        (user, documents)
    };

    let last_sync = documents.iter().map(|doc| doc.timestamp).max();

    let mut rows = String::new();
    if documents.is_empty() {
        rows.push_str(
            r#"<tr><td colspan="5" class="empty">No books synced for this user yet.</td></tr>"#,
        );
    }
    for doc in &documents {
        writeln!(
            rows,
            r#"<tr>
                <td>{book}</td>
                <td>{progress}</td>
                <td>{position}</td>
                <td>{device}</td>
                <td>{updated}</td>
            </tr>"#,
            book = book_cell(doc.title.as_deref(), doc.filename.as_deref(), &doc.document),
            progress = progress_cell(doc.percentage),
            position = position_cell(&doc.progress),
            device = device_cell(doc),
            updated = time_cell(doc.timestamp),
        )
        .unwrap();
    }

    let body = format!(
        r#"<a class="back" href="/admin">← All users</a>
<h1>{username}</h1>
<p class="muted">Reading progress synced by this account's devices.</p>
{notice}

<section class="stats">
  <div class="stat"><span class="label">Books</span><strong>{books}</strong></div>
  <div class="stat"><span class="label">Created</span><strong class="small">{created}</strong></div>
  <div class="stat"><span class="label">Last seen</span><strong class="small">{seen}</strong></div>
  <div class="stat"><span class="label">Last sync</span><strong class="small">{last_sync}</strong></div>
</section>

<div class="grid">
  <section class="card">
    <div class="card-head"><h2>Books</h2><span class="muted">{books} total</span></div>
    <div class="table-wrap"><table>
      <thead><tr><th>Book</th><th>Progress</th><th>Position</th><th>Device</th><th>Updated</th></tr></thead>
      <tbody>{rows}</tbody>
    </table></div>
  </section>

  <aside class="card">
    <h2>Reset password</h2>
    <form method="post" action="/admin/users/{id}/password" class="stack">
      <label>New password<input name="password" type="password" required autocomplete="new-password"></label>
      <button class="btn" type="submit">Set password</button>
    </form>
    <p class="hint">Reading progress is kept. Update the saved password on every connected device.</p>
    <hr>
    <h2 class="danger-title">Delete user</h2>
    <form method="post" action="/admin/users/{id}/delete" onsubmit="return confirm('Delete this user and all their reading progress?')" class="stack">
      <button class="btn danger" type="submit">Delete user</button>
    </form>
  </aside>
</div>"#,
        username = h(&user.username),
        notice = notice(query.msg.as_deref()),
        books = documents.len(),
        created = time_cell(user.created_at),
        seen = optional_time_cell(user.last_seen),
        last_sync = optional_time_cell(last_sync),
        id = user.id,
    );

    Ok(Html(page(&user.username, &body)).into_response())
}

pub async fn create_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CreateUserForm>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(unauthorized());
    }

    let username = form.username.trim();
    if username.is_empty() || username.contains(':') || form.password.is_empty() {
        return Ok(redirect(
            "/admin",
            "Username and password are required, and ':' is not allowed.",
        ));
    }

    let auth_key = md5_hex(&form.password);
    let created = {
        let conn = lock(&state);
        db::create_user(&conn, username, &auth_key, now_secs()).map_err(db_fail)?
    };

    let message = if created {
        format!("User '{username}' created")
    } else {
        format!("User '{username}' already exists")
    };
    Ok(redirect("/admin", &message))
}

pub async fn delete_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(unauthorized());
    }

    let deleted = {
        let conn = lock(&state);
        db::delete_user(&conn, id).map_err(db_fail)?
    };
    let message = if deleted {
        "User deleted"
    } else {
        "User not found"
    };
    Ok(redirect("/admin", message))
}

pub async fn reset_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<PasswordForm>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(unauthorized());
    }

    let detail_path = format!("/admin/users/{id}");
    if form.password.is_empty() {
        return Ok(redirect(&detail_path, "Password cannot be empty"));
    }

    let auth_key = md5_hex(&form.password);
    let updated = {
        let conn = lock(&state);
        let exists = db::get_user_by_id(&conn, id).map_err(db_fail)?.is_some();
        if exists {
            db::update_password(&conn, id, &auth_key).map_err(db_fail)?;
        }
        exists
    };

    let message = if updated {
        "Password updated"
    } else {
        "User not found"
    };
    Ok(redirect(&detail_path, message))
}

fn admin_ok(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return false;
    };
    let Ok(value) = value.to_str() else {
        return false;
    };
    let Some(token) = value.strip_prefix("Basic ") else {
        return false;
    };
    let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(token.trim()) else {
        return false;
    };
    let Ok(decoded) = String::from_utf8(decoded) else {
        return false;
    };
    let Some((username, password)) = decoded.split_once(':') else {
        return false;
    };
    secure_eq(username, &state.admin_user) && secure_eq(password, &state.admin_password)
}

fn unauthorized() -> Response {
    let body = r#"<section class="card"><h1>Authentication required</h1><p class="muted">Sign in with the admin credentials printed at startup.</p></section>"#;
    let mut response = (StatusCode::UNAUTHORIZED, Html(page("Unauthorized", body))).into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"kosync admin\", charset=\"UTF-8\""),
    );
    response
}

fn not_found() -> Response {
    let body = r#"<section class="card"><h1>User not found</h1><p class="muted"><a href="/admin">Back to dashboard</a></p></section>"#;
    (StatusCode::NOT_FOUND, Html(page("Not found", body))).into_response()
}

fn db_fail(error: rusqlite::Error) -> Response {
    eprintln!("kosync: database error: {error}");
    let body = r#"<section class="card"><h1>Database error</h1><p class="muted">Check the server log for details.</p></section>"#;
    (StatusCode::INTERNAL_SERVER_ERROR, Html(page("Error", body))).into_response()
}

fn redirect(path: &str, message: &str) -> Response {
    let url = format!("{path}?msg={}", urlencode(message));
    Redirect::to(&url).into_response()
}

fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>{title} · kosync</title>
<style>{CSS}</style>
</head>
<body>
<header class="top">
  <a class="brand" href="/admin">kosync</a>
  <nav><a href="/admin">Dashboard</a><a href="/healthcheck">Health</a></nav>
</header>
<main>
{body}
</main>
<footer>kosync · single binary · SQLite</footer>
</body>
</html>"#,
        title = h(title),
    )
}

fn notice(message: Option<&str>) -> String {
    match message {
        Some(message) if !message.is_empty() => {
            format!(r#"<div class="notice">{}</div>"#, h(message))
        }
        _ => String::new(),
    }
}

fn time_cell(timestamp: i64) -> String {
    format!(
        r#"<span title="{} UTC">{}</span>"#,
        h(&format_utc(timestamp)),
        h(&human_time(timestamp))
    )
}

fn optional_time_cell(timestamp: Option<i64>) -> String {
    match timestamp {
        Some(timestamp) => time_cell(timestamp),
        None => r#"<span class="muted">never</span>"#.to_string(),
    }
}

fn book_cell(title: Option<&str>, filename: Option<&str>, document: &str) -> String {
    let label = title.or(filename).unwrap_or(document);
    let detail = match (title, filename) {
        (Some(_), Some(filename)) => filename,
        _ => document,
    };
    format!(
        r#"<div class="book"><div class="book-title">{}</div><div class="sub"><code>{}</code></div></div>"#,
        h(label),
        h(detail)
    )
}

fn progress_cell(percentage: f64) -> String {
    let percent = (percentage * 100.0).clamp(0.0, 100.0);
    format!(
        r#"<div class="progress"><div class="bar"><span style="width:{percent:.1}%"></span></div><span class="pct">{percent:.1}%</span></div>"#
    )
}

fn position_cell(progress: &str) -> String {
    format!(
        r#"<code class="pos" title="{}">{}</code>"#,
        h(progress),
        h(&truncate(progress, 48))
    )
}

fn device_cell(document: &UserDocument) -> String {
    match &document.device_id {
        Some(device_id) if !device_id.is_empty() => format!(
            r#"{}<div class="sub"><code>{}</code></div>"#,
            h(&document.device),
            h(device_id)
        ),
        _ => h(&document.device),
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut shortened: String = text.chars().take(limit).collect();
    shortened.push('…');
    shortened
}

fn human_time(timestamp: i64) -> String {
    let delta = now_secs() - timestamp;
    if delta < 0 {
        return "just now".to_string();
    }
    if delta < 60 {
        format!("{delta}s ago")
    } else if delta < 3_600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3_600)
    } else if delta < 2_592_000 {
        format!("{}d ago", delta / 86_400)
    } else {
        format_utc(timestamp)
    }
}

fn format_utc(timestamp: i64) -> String {
    let days = timestamp.div_euclid(86_400);
    let seconds = timestamp.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        seconds / 3_600,
        (seconds % 3_600) / 60
    )
}

/// Howard Hinnant's days-to-civil-date algorithm, valid for the proleptic
/// Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

fn md5_hex(text: &str) -> String {
    Md5::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn urlencode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            b' ' => encoded.push('+'),
            _ => {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

fn h(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}
