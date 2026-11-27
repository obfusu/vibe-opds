use std::io::SeekFrom;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::AppState;
use crate::auth;
use crate::library::Book;
use crate::util::{encode_component, escape, format_atom, format_size, now_secs, truncate};

const NAV: &str = "application/atom+xml;profile=opds-catalog;kind=navigation";
const ACQ: &str = "application/atom+xml;profile=opds-catalog;kind=acquisition";
const OPENSEARCH_TYPE: &str = "application/opensearchdescription+xml";

#[derive(Deserialize, Default)]
pub struct CatalogQuery {
    page: Option<usize>,
}

#[derive(Deserialize, Default)]
pub struct SearchQuery {
    q: Option<String>,
    page: Option<usize>,
}

pub async fn healthcheck() -> Json<Value> {
    Json(json!({"state": "OK"}))
}

pub async fn root(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Response {
    if let Err(response) = auth::require_user(&state, &headers).await {
        return response;
    }

    let books = state.library.list();
    let updated = books
        .iter()
        .map(|book| book.modified)
        .max()
        .unwrap_or_else(now_secs);
    let self_path = if uri.path() == "/opds" { "/opds" } else { "/" };
    let body = navigation_feed(&books, updated, self_path);
    xml_response(NAV, body)
}

pub async fn catalog(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<CatalogQuery>,
) -> Response {
    if let Err(response) = auth::require_user(&state, &headers).await {
        return response;
    }

    let books = state.library.list();
    let body = acquisition_feed(
        &books,
        query.page.unwrap_or(1),
        state.page_size,
        "/catalog",
        None,
        "All Books",
        "catalog",
    );
    xml_response(ACQ, body)
}

pub async fn search(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<SearchQuery>,
) -> Response {
    if let Err(response) = auth::require_user(&state, &headers).await {
        return response;
    }

    let term = truncate(query.q.unwrap_or_default().trim(), 200);
    let mut books = state.library.list();
    if !term.is_empty() {
        let needle = term.to_lowercase();
        books.retain(|book| {
            book.title.to_lowercase().contains(&needle)
                || book.filename.to_lowercase().contains(&needle)
                || book
                    .authors
                    .iter()
                    .any(|author| author.to_lowercase().contains(&needle))
        });
    }

    let title = if term.is_empty() {
        "Search".to_string()
    } else {
        format!("Search: {term}")
    };
    let body = acquisition_feed(
        &books,
        query.page.unwrap_or(1),
        state.page_size,
        "/search",
        Some(&term),
        &title,
        "search",
    );
    xml_response(ACQ, body)
}

pub async fn opensearch() -> Response {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
  <ShortName>Simple OPDS</ShortName>
  <Description>Search the EPUB library by title, author or file name</Description>
  <InputEncoding>UTF-8</InputEncoding>
  <OutputEncoding>UTF-8</OutputEncoding>
  <Url type="application/atom+xml;profile=opds-catalog;kind=acquisition" template="/search?q={searchTerms}"/>
</OpenSearchDescription>
"#;
    xml_response(OPENSEARCH_TYPE, body.to_string())
}

pub async fn download(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(filename): Path<String>,
) -> Response {
    if let Err(response) = auth::require_user(&state, &headers).await {
        return response;
    }

    let Some(path) = state.library.path(&filename) else {
        return not_found("Book not found\n");
    };
    let metadata = match tokio::fs::metadata(&path).await {
        Ok(metadata) => metadata,
        Err(_) => return not_found("Book not found\n"),
    };
    let size = metadata.len();

    let mut start = 0u64;
    let mut end = size.saturating_sub(1);
    let mut status = StatusCode::OK;
    let mut content_range = None;

    if let Some(range) = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
    {
        match parse_range(range, size) {
            Some((range_start, range_end)) => {
                start = range_start;
                end = range_end;
                status = StatusCode::PARTIAL_CONTENT;
                content_range = Some(format!("bytes {start}-{end}/{size}"));
            }
            None => return range_not_satisfiable(size),
        }
    }

    let mut file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(_) => return not_found("Book not found\n"),
    };
    if start > 0 && file.seek(SeekFrom::Start(start)).await.is_err() {
        return crate::auth::internal_error();
    }

    let length = if size == 0 { 0 } else { end - start + 1 };
    let stream = ReaderStream::new(file.take(length));
    let disposition = content_disposition(&filename);

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/epub+zip")
        .header(header::CONTENT_LENGTH, length.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CACHE_CONTROL, "private, max-age=0");
    if let Some(range) = content_range {
        builder = builder.header(header::CONTENT_RANGE, range);
    }
    builder
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| crate::auth::internal_error())
}

pub async fn cover(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(filename): Path<String>,
) -> Response {
    if let Err(response) = auth::require_user(&state, &headers).await {
        return response;
    }

    let Some(book) = state.library.find(&filename) else {
        return not_found("Cover not found\n");
    };
    let Some(cover) = book.cover.as_ref() else {
        return not_found("Cover not found\n");
    };
    let Some(bytes) = state.library.read_cover(&book) else {
        return not_found("Cover not found\n");
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, &cover.media_type)
        .header(header::CONTENT_LENGTH, bytes.len().to_string())
        .header(header::CACHE_CONTROL, "private, max-age=3600")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        )
        .body(Body::from(bytes))
        .unwrap_or_else(|_| crate::auth::internal_error())
}

fn navigation_feed(books: &[Book], updated: i64, self_path: &str) -> String {
    let count = books.len();
    let total_size: u64 = books.iter().map(|book| book.size).sum();
    let mut body = String::new();
    body.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    body.push_str(
        "<feed xmlns=\"http://www.w3.org/2005/Atom\" \
         xmlns:opds=\"http://opds-spec.org/2010/catalog\" \
         xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:opensearch=\"http://a9.com/-/spec/opensearch/1.1/\">\n",
    );
    body.push_str("  <id>urn:simple-opds:root</id>\n");
    body.push_str("  <title>Simple OPDS</title>\n");
    body.push_str(&format!("  <updated>{}</updated>\n", format_atom(updated)));
    body.push_str("  <author><name>Simple OPDS</name></author>\n");
    body.push_str(&format!(
        "  <link rel=\"self\" href=\"{}\" type=\"{NAV}\"/>\n",
        escape(self_path)
    ));
    body.push_str(&format!(
        "  <link rel=\"start\" href=\"{}\" type=\"{NAV}\"/>\n",
        escape(self_path)
    ));
    body.push_str(&format!(
        "  <link rel=\"search\" href=\"/opensearch.xml\" type=\"{OPENSEARCH_TYPE}\"/>\n"
    ));
    body.push_str("  <entry>\n");
    body.push_str("    <title>All Books</title>\n");
    body.push_str("    <id>urn:simple-opds:catalog</id>\n");
    body.push_str(&format!(
        "    <updated>{}</updated>\n",
        format_atom(updated)
    ));
    body.push_str(&format!(
        "    <content type=\"text\">{} EPUB book{} · {}</content>\n",
        count,
        if count == 1 { "" } else { "s" },
        format_size(total_size)
    ));
    body.push_str(&format!(
        "    <link rel=\"subsection\" href=\"/catalog\" type=\"{ACQ}\"/>\n"
    ));
    body.push_str("  </entry>\n");
    body.push_str("</feed>\n");
    body
}

fn acquisition_feed(
    books: &[Book],
    requested_page: usize,
    page_size: usize,
    base: &str,
    query: Option<&str>,
    title: &str,
    feed_prefix: &str,
) -> String {
    let total = books.len();
    let page_size = page_size.max(1);
    let last_page = total.div_ceil(page_size).max(1);
    let page = requested_page.clamp(1, last_page);
    let start = (page - 1) * page_size;
    let end = (start + page_size).min(total);
    let page_books = &books[start..end];

    let updated = books
        .iter()
        .map(|book| book.modified)
        .max()
        .unwrap_or_else(now_secs);
    let self_href = page_href(base, query, page);

    let mut feed_id = format!("urn:simple-opds:{feed_prefix}:{page}");
    if let Some(query) = query
        && !query.is_empty()
    {
        feed_id.push(':');
        feed_id.push_str(&hex(query));
    }

    let mut body = String::new();
    body.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    body.push_str(
        "<feed xmlns=\"http://www.w3.org/2005/Atom\" \
         xmlns:opds=\"http://opds-spec.org/2010/catalog\" \
         xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:opensearch=\"http://a9.com/-/spec/opensearch/1.1/\">\n",
    );
    body.push_str(&format!("  <id>{}</id>\n", escape(&feed_id)));
    body.push_str(&format!("  <title>{}</title>\n", escape(title)));
    body.push_str(&format!("  <updated>{}</updated>\n", format_atom(updated)));
    body.push_str("  <author><name>Simple OPDS</name></author>\n");
    body.push_str(&format!(
        "  <link rel=\"self\" href=\"{}\" type=\"{ACQ}\"/>\n",
        escape(&self_href)
    ));
    body.push_str(&format!(
        "  <link rel=\"start\" href=\"/\" type=\"{NAV}\"/>\n"
    ));
    body.push_str(&format!("  <link rel=\"up\" href=\"/\" type=\"{NAV}\"/>\n"));
    body.push_str(&format!(
        "  <link rel=\"search\" href=\"/opensearch.xml\" type=\"{OPENSEARCH_TYPE}\"/>\n"
    ));
    body.push_str(&format!(
        "  <opensearch:totalResults>{total}</opensearch:totalResults>\n"
    ));
    body.push_str(&format!(
        "  <opensearch:itemsPerPage>{page_size}</opensearch:itemsPerPage>\n"
    ));
    body.push_str(&format!(
        "  <opensearch:startIndex>{}</opensearch:startIndex>\n",
        if total == 0 { 0 } else { start + 1 }
    ));

    if page > 1 {
        body.push_str(&page_link("first", &page_href(base, query, 1)));
        body.push_str(&page_link("previous", &page_href(base, query, page - 1)));
    }
    if page < last_page {
        body.push_str(&page_link("next", &page_href(base, query, page + 1)));
        body.push_str(&page_link("last", &page_href(base, query, last_page)));
    }

    for book in page_books {
        body.push_str(&entry_xml(book));
    }

    body.push_str("</feed>\n");
    body
}

fn page_link(rel: &str, href: &str) -> String {
    format!(
        "  <link rel=\"{rel}\" href=\"{}\" type=\"{ACQ}\"/>\n",
        escape(href)
    )
}

fn page_href(base: &str, query: Option<&str>, page: usize) -> String {
    match query {
        Some(term) if !term.is_empty() => {
            format!("{base}?q={}&page={page}", encode_component(term))
        }
        _ => format!("{base}?page={page}"),
    }
}

fn entry_xml(book: &Book) -> String {
    let mut entry = String::new();
    entry.push_str("  <entry>\n");
    entry.push_str(&format!("    <title>{}</title>\n", escape(&book.title)));
    entry.push_str(&format!(
        "    <id>urn:simple-opds:book:{}</id>\n",
        hex(&book.filename)
    ));
    entry.push_str(&format!(
        "    <updated>{}</updated>\n",
        format_atom(book.modified)
    ));
    for author in &book.authors {
        entry.push_str(&format!(
            "    <author><name>{}</name></author>\n",
            escape(author)
        ));
    }
    if let Some(language) = &book.language {
        entry.push_str(&format!(
            "    <dcterms:language>{}</dcterms:language>\n",
            escape(language)
        ));
    }
    if let Some(identifier) = &book.identifier {
        entry.push_str(&format!(
            "    <dcterms:identifier>{}</dcterms:identifier>\n",
            escape(identifier)
        ));
    }
    if let Some(publisher) = &book.publisher {
        entry.push_str(&format!(
            "    <dcterms:publisher>{}</dcterms:publisher>\n",
            escape(publisher)
        ));
    }
    if let Some(published) = &book.published {
        entry.push_str(&format!(
            "    <dcterms:issued>{}</dcterms:issued>\n",
            escape(published)
        ));
    }
    if let Some(description) = &book.description {
        entry.push_str(&format!(
            "    <content type=\"text\">{}</content>\n",
            escape(&truncate(description, 1_000))
        ));
    }

    let encoded_name = encode_component(&book.filename);
    if let Some(cover) = &book.cover {
        entry.push_str(&format!(
            "    <link rel=\"http://opds-spec.org/image\" href=\"/covers/{encoded_name}\" type=\"{}\"/>\n",
            escape(&cover.media_type)
        ));
        entry.push_str(&format!(
            "    <link rel=\"http://opds-spec.org/image/thumbnail\" href=\"/covers/{encoded_name}\" type=\"{}\"/>\n",
            escape(&cover.media_type)
        ));
    }
    entry.push_str(&format!(
        "    <link rel=\"http://opds-spec.org/acquisition\" href=\"/download/{encoded_name}\" \
         type=\"application/epub+zip\" length=\"{}\"/>\n",
        book.size
    ));
    entry.push_str("  </entry>\n");
    entry
}

fn xml_response(content_type: &'static str, body: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(body))
        .unwrap_or_else(|_| crate::auth::internal_error())
}

fn not_found(message: &'static str) -> Response {
    (StatusCode::NOT_FOUND, message).into_response()
}

fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    if size == 0 {
        return None;
    }
    let spec = value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_text, end_text) = spec.split_once('-')?;
    if start_text.is_empty() {
        let suffix: u64 = end_text.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        return Some((size.saturating_sub(suffix), size - 1));
    }

    let start: u64 = start_text.trim().parse().ok()?;
    if start >= size {
        return None;
    }
    let end = if end_text.trim().is_empty() {
        size - 1
    } else {
        end_text.trim().parse::<u64>().ok()?.min(size - 1)
    };
    (end >= start).then_some((start, end))
}

fn range_not_satisfiable(size: u64) -> Response {
    Response::builder()
        .status(StatusCode::RANGE_NOT_SATISFIABLE)
        .header(header::CONTENT_RANGE, format!("bytes */{size}"))
        .header(header::CONTENT_LENGTH, "0")
        .body(Body::empty())
        .unwrap_or_else(|_| crate::auth::internal_error())
}

fn content_disposition(filename: &str) -> String {
    let ascii: String = filename
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || " .-_()[]".contains(character) {
                character
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "inline; filename=\"{}\"; filename*=UTF-8''{}",
        ascii,
        encode_component(filename)
    )
}

fn hex(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn byte_ranges_are_parsed() {
        assert_eq!(parse_range("bytes=0-9", 100), Some((0, 9)));
        assert_eq!(parse_range("bytes=90-", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=-10", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=0-1000", 100), Some((0, 99)));
        assert_eq!(parse_range("bytes=100-", 100), None);
        assert_eq!(parse_range("bytes=0-1,3-4", 100), None);
        assert_eq!(parse_range("bytes=-0", 100), None);
        assert_eq!(parse_range("bytes=0-9", 0), None);
    }
}
