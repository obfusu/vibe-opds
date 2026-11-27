use std::fmt::Write as _;
use std::sync::{Arc, MutexGuard};

use axum::Form;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use rusqlite::Connection;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::AppState;
use crate::auth;
use crate::db;
use crate::library::Book;
use crate::util::{
    encode_component, escape, format_size, format_utc, human_time, now_secs, secure_eq,
};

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
main { max-width: 1120px; margin: 0 auto; padding: 24px; }
footer { max-width: 1120px; margin: 0 auto; padding: 8px 24px 32px; color: var(--muted); font-size: 12px; }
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
.num { text-align: right; white-space: nowrap; }
.cover {
  width: 36px; height: 48px; object-fit: cover; border-radius: 4px;
  border: 1px solid var(--line); background: var(--bg); display: block;
}
.cover.placeholder {
  display: flex; align-items: center; justify-content: center;
  color: var(--muted); font-size: 9px; font-weight: 700; letter-spacing: .04em;
}
.book-title { font-weight: 550; max-width: 360px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.book-meta { color: var(--muted); font-size: 12px; margin-top: 2px; max-width: 360px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.book-meta code { font-size: 11px; }
.empty { color: var(--muted); text-align: center; padding: 24px; }
.muted { color: var(--muted); font-size: 13px; }
.upload { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; padding: 12px; background: var(--bg); border: 1px solid var(--line); border-radius: 10px; }
.upload input[type=file] { flex: 1; min-width: 220px; padding: 7px; }
.hint { color: var(--muted); font-size: 12px; margin: 10px 0 0; }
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
  font-weight: 600; font-size: 13px; cursor: pointer; text-align: center; white-space: nowrap;
}
.btn:hover { filter: brightness(1.06); text-decoration: none; }
.btn.ghost { background: transparent; border-color: var(--line); color: var(--text); }
.btn.danger { background: var(--danger-soft); color: var(--danger); }
.btn.sm { padding: 5px 9px; font-size: 12px; }
.actions { display: flex; gap: 6px; justify-content: flex-end; align-items: center; }
.row-form { display: flex; gap: 6px; align-items: center; }
.row-form input { width: 150px; padding: 5px 8px; font-size: 12px; }
.notice {
  background: var(--accent-soft); border: 1px solid var(--line); color: var(--text);
  padding: 10px 14px; border-radius: 10px; margin-bottom: 16px; font-size: 14px;
}
.badge {
  display: inline-block; padding: 2px 8px; border-radius: 99px;
  background: var(--accent-soft); color: var(--accent); font-size: 12px; font-weight: 600;
}
.badge.off { background: var(--danger-soft); color: var(--danger); }
@media (max-width: 800px) {
  .grid { grid-template-columns: 1fr; }
  .stats { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  main { padding: 16px; }
  .top { padding: 12px 16px; }
  .actions { justify-content: flex-start; }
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
        return Err(admin_unauthorized());
    }

    let users = {
        let connection = lock(&state);
        db::list_users(&connection).map_err(db_fail)?
    };
    let books = state.library.list();
    let total_size: u64 = books.iter().map(|book| book.size).sum();

    let mut book_rows = String::new();
    if books.is_empty() {
        book_rows.push_str(
            r#"<tr><td colspan="6" class="empty">No EPUBs yet. Upload one above, or copy files into the library folder.</td></tr>"#,
        );
    }
    for book in &books {
        let authors = if book.authors.is_empty() {
            "Unknown".to_string()
        } else {
            book.authors.join(", ")
        };
        let encoded = encode_component(&book.filename);
        writeln!(
            book_rows,
            r#"<tr>
                <td>{cover}</td>
                <td>
                    <div class="book-title">{title}</div>
                    <div class="book-meta">{authors} · <code>{filename}</code></div>
                </td>
                <td>{language}</td>
                <td class="num">{size}</td>
                <td>{updated}</td>
                <td>
                    <div class="actions">
                        <a class="btn ghost sm" href="/download/{encoded}">Download</a>
                        <form method="post" action="/admin/books/{encoded}/delete" onsubmit="return confirm('Delete this EPUB from the library folder?')">
                            <button class="btn danger sm" type="submit">Delete</button>
                        </form>
                    </div>
                </td>
            </tr>"#,
            cover = cover_cell(book),
            title = escape(&book.title),
            authors = escape(&authors),
            filename = escape(&book.filename),
            language = escape(book.language.as_deref().unwrap_or("—")),
            size = format_size(book.size),
            updated = time_cell(book.modified),
            encoded = escape(&encoded),
        )
        .unwrap();
    }

    let mut user_rows = String::new();
    if users.is_empty() {
        user_rows.push_str(
            r#"<tr><td colspan="5" class="empty">No users yet. Create one so OPDS readers can sign in.</td></tr>"#,
        );
    }
    for user in &users {
        writeln!(
            user_rows,
            r#"<tr>
                <td>{username}</td>
                <td>{created}</td>
                <td>{seen}</td>
                <td>
                    <form class="row-form" method="post" action="/admin/users/{id}/password">
                        <input name="password" type="password" placeholder="New password" required autocomplete="new-password">
                        <button class="btn ghost sm" type="submit">Reset</button>
                    </form>
                </td>
                <td>
                    <form method="post" action="/admin/users/{id}/delete" onsubmit="return confirm('Delete this user?')">
                        <button class="btn danger sm" type="submit">Delete</button>
                    </form>
                </td>
            </tr>"#,
            username = escape(&user.username),
            created = time_cell(user.created_at),
            seen = optional_time_cell(user.last_seen),
            id = user.id,
        )
        .unwrap();
    }

    let access = if state.public {
        r#"<span class="badge off">Public</span>"#
    } else {
        r#"<span class="badge">Login required</span>"#
    };

    let body = format!(
        r#"{notice}
<section class="stats">
  <div class="stat"><span class="label">EPUBs</span><strong>{book_count}</strong></div>
  <div class="stat"><span class="label">Library size</span><strong class="small">{total_size}</strong></div>
  <div class="stat"><span class="label">Users</span><strong>{user_count}</strong></div>
  <div class="stat"><span class="label">Catalog access</span><strong class="small">{access}</strong></div>
</section>

<section class="card">
  <div class="card-head">
    <h2>Library</h2>
    <span class="muted">{book_count} EPUBs · {total_size}</span>
  </div>
  <form class="upload" method="post" action="/admin/upload" enctype="multipart/form-data">
    <input type="file" name="file" accept=".epub,application/epub+zip" required>
    <button class="btn" type="submit">Upload EPUB</button>
  </form>
  <p class="hint">Folder: <code>{folder}</code> · only <code>.epub</code> files are listed · uploads up to {max_upload}</p>
  <div class="table-wrap"><table>
    <thead><tr><th></th><th>Book</th><th>Language</th><th class="num">Size</th><th>Updated</th><th></th></tr></thead>
    <tbody>{book_rows}</tbody>
  </table></div>
</section>

<div class="grid">
  <section class="card">
    <div class="card-head"><h2>Users</h2><span class="muted">{user_count} total</span></div>
    <div class="table-wrap"><table>
      <thead><tr><th>User</th><th>Created</th><th>Last seen</th><th>Password</th><th></th></tr></thead>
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
    <p class="hint">Use these credentials in your OPDS reader. Passwords are hashed with Argon2.</p>
  </aside>
</div>"#,
        notice = notice(query.msg.as_deref()),
        book_count = books.len(),
        user_count = users.len(),
        total_size = format_size(total_size),
        access = access,
        book_rows = book_rows,
        user_rows = user_rows,
        folder = escape(&state.library.dir().display().to_string()),
        max_upload = format_size(state.max_upload_bytes),
    );

    Ok(Html(page("Library", &body)).into_response())
}

pub async fn upload(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(admin_unauthorized());
    }

    let mut selected: Option<(std::path::PathBuf, String)> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                return Ok(redirect("/admin", &format!("Upload failed: {error}")));
            }
        };
        if field.name() != Some("file") {
            continue;
        }

        let original = field.file_name().unwrap_or("book.epub").to_string();
        if !original.to_ascii_lowercase().ends_with(".epub") {
            return Ok(redirect("/admin", "Only .epub files are accepted."));
        }

        let temp = state.library.temp_path();
        let mut file = match tokio::fs::File::create(&temp).await {
            Ok(file) => file,
            Err(error) => {
                return Ok(redirect(
                    "/admin",
                    &format!("Could not save the upload: {error}"),
                ));
            }
        };

        let mut field = field;
        let mut written: u64 = 0;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    written += chunk.len() as u64;
                    if written > state.max_upload_bytes {
                        drop(file);
                        cleanup_async(&temp).await;
                        return Ok(redirect(
                            "/admin",
                            &format!(
                                "The upload is larger than the {} limit.",
                                format_size(state.max_upload_bytes)
                            ),
                        ));
                    }
                    if let Err(error) = file.write_all(&chunk).await {
                        drop(file);
                        cleanup_async(&temp).await;
                        return Ok(redirect(
                            "/admin",
                            &format!("Could not save the upload: {error}"),
                        ));
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    drop(file);
                    cleanup_async(&temp).await;
                    return Ok(redirect("/admin", &format!("Upload failed: {error}")));
                }
            }
        }

        if let Err(error) = file.flush().await {
            drop(file);
            cleanup_async(&temp).await;
            return Ok(redirect(
                "/admin",
                &format!("Could not save the upload: {error}"),
            ));
        }
        drop(file);
        selected = Some((temp, original));
        break;
    }

    let Some((temp, original)) = selected else {
        return Ok(redirect("/admin", "Choose an EPUB file to upload."));
    };

    let library = state.library.clone();
    let result = tokio::task::spawn_blocking(move || library.install(&temp, &original)).await;
    match result {
        Ok(Ok(book)) => {
            println!("opds: uploaded {:?} as {:?}", book.title, book.filename);
            Ok(redirect("/admin", &format!("Added '{}'", book.title)))
        }
        Ok(Err(error)) => Ok(redirect("/admin", &error)),
        Err(_) => Ok(redirect("/admin", "Upload failed unexpectedly.")),
    }
}

pub async fn delete_book(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(filename): Path<String>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(admin_unauthorized());
    }

    let removed = state.library.delete(&filename);
    let message = if removed {
        format!("Deleted {filename}")
    } else {
        "Book not found".to_string()
    };
    Ok(redirect("/admin", &message))
}

pub async fn create_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CreateUserForm>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(admin_unauthorized());
    }

    let username = form.username.trim().to_string();
    if !valid_username(&username) || form.password.is_empty() {
        return Ok(redirect(
            "/admin",
            "A username (no ':') and a password are required.",
        ));
    }

    let password = form.password;
    let hash = match tokio::task::spawn_blocking(move || db::hash_password(&password)).await {
        Ok(Ok(hash)) => hash,
        Ok(Err(error)) => return Ok(redirect("/admin", &error)),
        Err(_) => return Ok(redirect("/admin", "Could not hash the password.")),
    };

    let created = {
        let connection = lock(&state);
        db::create_user(&connection, &username, &hash, now_secs()).map_err(db_fail)?
    };
    let message = if created {
        format!("User '{username}' created")
    } else {
        format!("User '{username}' already exists")
    };
    Ok(redirect("/admin", &message))
}

pub async fn reset_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(form): Form<PasswordForm>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(admin_unauthorized());
    }
    if form.password.is_empty() {
        return Ok(redirect("/admin", "Password cannot be empty."));
    }

    let password = form.password;
    let hash = match tokio::task::spawn_blocking(move || db::hash_password(&password)).await {
        Ok(Ok(hash)) => hash,
        Ok(Err(error)) => return Ok(redirect("/admin", &error)),
        Err(_) => return Ok(redirect("/admin", "Could not hash the password.")),
    };

    let updated = {
        let connection = lock(&state);
        db::update_password(&connection, id, &hash).map_err(db_fail)?
    };
    if let Some(ref username) = updated {
        auth::forget_cached(&state, username);
    }
    let message = if updated.is_some() {
        "Password updated"
    } else {
        "User not found"
    };
    Ok(redirect("/admin", message))
}

pub async fn delete_user(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, Response> {
    if !admin_ok(&state, &headers) {
        return Err(admin_unauthorized());
    }

    let deleted = {
        let connection = lock(&state);
        db::delete_user(&connection, id).map_err(db_fail)?
    };
    if let Some(username) = deleted.as_deref() {
        auth::forget_cached(&state, username);
    }
    let message = if deleted.is_some() {
        "User deleted"
    } else {
        "User not found"
    };
    Ok(redirect("/admin", message))
}

fn admin_ok(state: &AppState, headers: &HeaderMap) -> bool {
    let Some((username, password)) = auth::basic_credentials(headers) else {
        return false;
    };
    secure_eq(&username, &state.admin_user) && secure_eq(&password, &state.admin_password)
}

fn valid_username(username: &str) -> bool {
    !username.is_empty()
        && username.chars().count() <= 64
        && !username.contains(':')
        && !username.chars().any(char::is_control)
}

fn admin_unauthorized() -> Response {
    let body = r#"<section class="card"><h1>Authentication required</h1><p class="muted">Sign in with the admin credentials printed at startup.</p></section>"#;
    let mut response = (StatusCode::UNAUTHORIZED, Html(page("Unauthorized", body))).into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Simple OPDS\", charset=\"UTF-8\""),
    );
    response
}

fn db_fail(error: rusqlite::Error) -> Response {
    eprintln!("opds: database error: {error}");
    let body = r#"<section class="card"><h1>Database error</h1><p class="muted">Check the server log for details.</p></section>"#;
    (StatusCode::INTERNAL_SERVER_ERROR, Html(page("Error", body))).into_response()
}

fn redirect(path: &str, message: &str) -> Response {
    let url = format!("{path}?msg={}", encode_component(message));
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
<title>{title} · Simple OPDS</title>
<style>{CSS}</style>
</head>
<body>
<header class="top">
  <a class="brand" href="/admin">Simple OPDS</a>
  <nav><a href="/admin">Library</a><a href="/catalog">OPDS feed</a><a href="/healthcheck">Health</a></nav>
</header>
<main>
{body}
</main>
<footer>Simple OPDS · single binary · EPUB library</footer>
</body>
</html>"#,
        title = escape(title),
    )
}

fn notice(message: Option<&str>) -> String {
    match message {
        Some(message) if !message.is_empty() => {
            format!(r#"<div class="notice">{}</div>"#, escape(message))
        }
        _ => String::new(),
    }
}

fn cover_cell(book: &Book) -> String {
    if book.cover.is_some() {
        format!(
            r#"<img class="cover" src="/covers/{}" alt="" loading="lazy">"#,
            encode_component(&book.filename)
        )
    } else {
        r#"<div class="cover placeholder">EPUB</div>"#.to_string()
    }
}

fn time_cell(timestamp: i64) -> String {
    format!(
        r#"<span title="{} UTC">{}</span>"#,
        escape(&format_utc(timestamp)),
        escape(&human_time(timestamp))
    )
}

fn optional_time_cell(timestamp: Option<i64>) -> String {
    match timestamp {
        Some(timestamp) => time_cell(timestamp),
        None => r#"<span class="muted">never</span>"#.to_string(),
    }
}

async fn cleanup_async(path: &std::path::Path) {
    let _ = tokio::fs::remove_file(path).await;
}
