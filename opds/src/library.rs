use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use quick_xml::events::{BytesEnd, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use zip::ZipArchive;

use crate::util::{collapse_whitespace, percent_decode, random_hex, system_time_secs, truncate};

const MAX_XML_BYTES: u64 = 4 * 1024 * 1024;
const MAX_COVER_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Cover {
    pub entry: String,
    pub media_type: String,
}

#[derive(Clone, Debug)]
pub struct Book {
    pub filename: String,
    pub title: String,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub identifier: Option<String>,
    pub publisher: Option<String>,
    pub published: Option<String>,
    pub description: Option<String>,
    pub modified: i64,
    pub size: u64,
    pub cover: Option<Cover>,
}

struct Cached {
    modified: SystemTime,
    size: u64,
    book: Book,
}

pub struct Library {
    dir: PathBuf,
    cache: Mutex<HashMap<String, Cached>>,
    writes: Mutex<()>,
}

impl Library {
    pub fn new(dir: PathBuf) -> std::io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let dir = fs::canonicalize(dir)?;
        remove_stale_uploads(&dir);
        Ok(Self {
            dir,
            cache: Mutex::new(HashMap::new()),
            writes: Mutex::new(()),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Scan the folder, reusing cached metadata for unchanged files.
    pub fn list(&self) -> Vec<Book> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };

        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut seen = HashSet::new();
        let mut books = Vec::new();

        for entry in entries.flatten() {
            let path = entry.path();
            let Some(filename) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if filename.starts_with('.') || !is_epub_name(filename) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }

            let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
            let size = metadata.len();
            let book = match cache.get(filename) {
                Some(cached) if cached.modified == modified && cached.size == size => {
                    cached.book.clone()
                }
                _ => {
                    let book = load_book(&path, filename, modified, size);
                    cache.insert(
                        filename.to_string(),
                        Cached {
                            modified,
                            size,
                            book: book.clone(),
                        },
                    );
                    book
                }
            };

            seen.insert(filename.to_string());
            books.push(book);
        }

        cache.retain(|filename, _| seen.contains(filename));
        drop(cache);

        books.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.filename.cmp(&b.filename))
        });
        books
    }

    pub fn find(&self, filename: &str) -> Option<Book> {
        self.list()
            .into_iter()
            .find(|book| book.filename == filename)
    }

    pub fn path(&self, filename: &str) -> Option<PathBuf> {
        if !is_safe_filename(filename) {
            return None;
        }
        let path = self.dir.join(filename);
        path.is_file().then_some(path)
    }

    pub fn delete(&self, filename: &str) -> bool {
        let Some(path) = self.path(filename) else {
            return false;
        };
        let removed = fs::remove_file(path).is_ok();
        if removed {
            self.cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(filename);
        }
        removed
    }

    pub fn temp_path(&self) -> PathBuf {
        self.dir.join(format!(".upload-{}.part", random_hex(8)))
    }

    /// Move a fully written temporary upload into the library after validating
    /// that it is an EPUB.
    pub fn install(&self, temp: &Path, original_name: &str) -> Result<Book, String> {
        let metadata = match fs::metadata(temp) {
            Ok(metadata) => metadata,
            Err(error) => {
                remove_quiet(temp);
                return Err(format!("Could not read the upload: {error}"));
            }
        };
        if metadata.len() == 0 {
            remove_quiet(temp);
            return Err("The uploaded file is empty.".to_string());
        }

        let desired = match sanitize_upload_name(original_name) {
            Ok(name) => name,
            Err(error) => {
                remove_quiet(temp);
                return Err(error);
            }
        };

        let parsed = match parse_epub(temp) {
            Ok(parsed) => parsed,
            Err(error) => {
                remove_quiet(temp);
                return Err(format!("Not a valid EPUB: {error}"));
            }
        };

        let _guard = self
            .writes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let filename = self.unique_name(&desired);
        let destination = self.dir.join(&filename);
        if let Err(error) = fs::rename(temp, &destination) {
            remove_quiet(temp);
            return Err(format!("Could not save the upload: {error}"));
        }

        let metadata = match fs::metadata(&destination) {
            Ok(metadata) => metadata,
            Err(error) => {
                remove_quiet(&destination);
                return Err(format!("Could not read the saved book: {error}"));
            }
        };
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        let book = parsed.into_book(filename.clone(), metadata.len(), system_time_secs(modified));
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                filename.clone(),
                Cached {
                    modified,
                    size: metadata.len(),
                    book: book.clone(),
                },
            );
        Ok(book)
    }

    pub fn read_cover(&self, book: &Book) -> Option<Vec<u8>> {
        let cover = book.cover.as_ref()?;
        let file = File::open(self.dir.join(&book.filename)).ok()?;
        let mut archive = ZipArchive::new(file).ok()?;
        read_entry(&mut archive, &cover.entry, MAX_COVER_BYTES).ok()
    }

    fn unique_name(&self, desired: &str) -> String {
        if !self.dir.join(desired).exists() {
            return desired.to_string();
        }
        let stem = desired.strip_suffix(".epub").unwrap_or(desired);
        for number in 2..10_000 {
            let candidate = format!("{stem} ({number}).epub");
            if !self.dir.join(&candidate).exists() {
                return candidate;
            }
        }
        format!("{stem}-{}.epub", random_hex(4))
    }
}

fn load_book(path: &Path, filename: &str, modified: SystemTime, size: u64) -> Book {
    let changed = system_time_secs(modified);
    match parse_epub(path) {
        Ok(parsed) => parsed.into_book(filename.to_string(), size, changed),
        Err(error) => {
            eprintln!("opds: could not read metadata from {filename}: {error}");
            fallback_book(filename, size, changed)
        }
    }
}

fn fallback_book(filename: &str, size: u64, modified: i64) -> Book {
    Book {
        filename: filename.to_string(),
        title: title_from_filename(filename),
        authors: Vec::new(),
        language: None,
        identifier: None,
        publisher: None,
        published: None,
        description: None,
        modified,
        size,
        cover: None,
    }
}

fn title_from_filename(filename: &str) -> String {
    filename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(filename)
        .trim()
        .to_string()
}

fn is_epub_name(filename: &str) -> bool {
    Path::new(filename)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("epub"))
        .unwrap_or(false)
}

fn is_safe_filename(filename: &str) -> bool {
    if filename.is_empty()
        || filename.starts_with('.')
        || filename.contains('/')
        || filename.contains('\\')
        || filename.chars().any(char::is_control)
        || !is_epub_name(filename)
    {
        return false;
    }
    let mut components = Path::new(filename).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

struct Parsed {
    title: Option<String>,
    authors: Vec<String>,
    language: Option<String>,
    identifier: Option<String>,
    publisher: Option<String>,
    published: Option<String>,
    description: Option<String>,
    cover: Option<Cover>,
}

impl Parsed {
    fn new() -> Self {
        Self {
            title: None,
            authors: Vec::new(),
            language: None,
            identifier: None,
            publisher: None,
            published: None,
            description: None,
            cover: None,
        }
    }

    fn into_book(self, filename: String, size: u64, modified: i64) -> Book {
        let title = self
            .title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| title_from_filename(&filename));
        Book {
            filename,
            title,
            authors: self.authors,
            language: self.language,
            identifier: self.identifier,
            publisher: self.publisher,
            published: self.published,
            description: self.description,
            modified,
            size,
            cover: self.cover,
        }
    }
}

fn parse_epub(path: &Path) -> Result<Parsed, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("could not open the ZIP: {error}"))?;

    let container = read_entry(&mut archive, "META-INF/container.xml", MAX_XML_BYTES)
        .map_err(|_| "missing META-INF/container.xml".to_string())?;
    let opf_path = container_rootfile(&container)?;
    let decoded_opf = percent_decode(&opf_path);
    let opf = read_entry(&mut archive, &opf_path, MAX_XML_BYTES)
        .or_else(|_| read_entry(&mut archive, &decoded_opf, MAX_XML_BYTES))
        .map_err(|_| format!("missing package document {opf_path}"))?;

    let mut parsed = parse_opf(&opf, &opf_path)?;

    if let Some(cover) = parsed.cover.as_ref()
        && archive.by_name(&cover.entry).is_err()
    {
        parsed.cover = None;
    }

    Ok(parsed)
}

fn read_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let trimmed = name.trim_start_matches("./");
    let decoded = percent_decode(name);
    let candidates = [name, trimmed, decoded.as_str()];

    for candidate in candidates {
        let Ok(mut entry) = archive.by_name(candidate) else {
            continue;
        };
        if entry.size() > limit {
            return Err(format!("ZIP entry {candidate} is too large"));
        }
        let mut buffer = Vec::with_capacity(entry.size() as usize);
        entry
            .by_ref()
            .take(limit + 1)
            .read_to_end(&mut buffer)
            .map_err(|error| format!("could not read {candidate}: {error}"))?;
        if buffer.len() as u64 > limit {
            return Err(format!("ZIP entry {candidate} is too large"));
        }
        return Ok(buffer);
    }

    Err(format!("missing ZIP entry {name}"))
}

fn container_rootfile(xml: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(xml).map_err(|_| "container.xml is not UTF-8")?;
    let mut reader = Reader::from_str(text);

    loop {
        match reader.read_event() {
            Ok(Event::Start(element)) | Ok(Event::Empty(element)) => {
                if element.local_name().as_ref() == "rootfile"
                    && let Some(path) = attribute(&element, "full-path")
                    && !path.is_empty()
                {
                    return Ok(path);
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("invalid container.xml: {error}")),
            _ => {}
        }
    }

    Err("container.xml has no rootfile".to_string())
}

#[derive(Default)]
struct ManifestItem {
    id: String,
    href: String,
    media_type: String,
    properties: String,
}

struct OpfData {
    parsed: Parsed,
    items: Vec<ManifestItem>,
    cover_id: Option<String>,
}

fn parse_opf(xml: &[u8], opf_path: &str) -> Result<Parsed, String> {
    let text = std::str::from_utf8(xml).map_err(|_| "package document is not UTF-8")?;
    let mut reader = Reader::from_str(text);
    let mut data = OpfData {
        parsed: Parsed::new(),
        items: Vec::new(),
        cover_id: None,
    };
    let mut in_metadata = false;
    let mut text_field: Option<String> = None;
    let mut text = String::new();

    loop {
        let event = reader
            .read_event()
            .map_err(|error| format!("invalid package document: {error}"))?;
        match event {
            Event::Start(element) => {
                let name = local_name(&element);
                match name.as_str() {
                    "metadata" => in_metadata = true,
                    "meta" => read_cover_meta(&element, &mut data),
                    "item" => push_manifest_item(&element, &mut data),
                    _ if in_metadata && is_metadata_field(&name) => {
                        text_field = Some(name);
                        text.clear();
                    }
                    _ => {}
                }
            }
            Event::Empty(element) => {
                let name = local_name(&element);
                match name.as_str() {
                    "meta" => read_cover_meta(&element, &mut data),
                    "item" => push_manifest_item(&element, &mut data),
                    _ => {}
                }
            }
            Event::Text(value) => {
                if text_field.is_some() {
                    text.push_str(&value.xml10_content());
                }
            }
            Event::CData(value) => {
                if text_field.is_some() {
                    text.push_str(value.as_ref());
                }
            }
            Event::GeneralRef(reference) => {
                if text_field.is_some()
                    && let Some(decoded) = decode_entity(&reference)
                {
                    text.push_str(&decoded);
                }
            }
            Event::End(element) => {
                let name = local_name_end(&element);
                if name == "metadata" {
                    in_metadata = false;
                }
                if text_field.as_deref() == Some(name.as_str()) {
                    assign_metadata(&mut data.parsed, &name, &text);
                    text_field = None;
                    text.clear();
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let cover_item = data
        .items
        .iter()
        .find(|item| {
            item.properties
                .split_whitespace()
                .any(|property| property.eq_ignore_ascii_case("cover-image"))
        })
        .or_else(|| {
            data.cover_id
                .as_deref()
                .and_then(|id| data.items.iter().find(|item| item.id == id))
        })
        .or_else(|| {
            data.items.iter().find(|item| {
                item.media_type.starts_with("image/")
                    && item.href.to_ascii_lowercase().contains("cover")
            })
        });

    if let Some(item) = cover_item
        && let Some(media_type) = image_media_type(&item.media_type, &item.href)
        && let Some(entry) = resolve_zip_path(opf_path, &item.href)
    {
        data.parsed.cover = Some(Cover { entry, media_type });
    }

    if let Some(description) = data.parsed.description.take() {
        let cleaned = clean_description(&description);
        data.parsed.description = (!cleaned.is_empty()).then_some(truncate(&cleaned, 2_000));
    }

    Ok(data.parsed)
}

fn is_metadata_field(name: &str) -> bool {
    matches!(
        name,
        "title" | "creator" | "language" | "identifier" | "publisher" | "date" | "description"
    )
}

fn assign_metadata(parsed: &mut Parsed, field: &str, value: &str) {
    let value = collapse_whitespace(value);
    if value.is_empty() {
        return;
    }
    match field {
        "title" if parsed.title.is_none() => parsed.title = Some(value),
        "creator" => {
            if !parsed.authors.iter().any(|author| author == &value) {
                parsed.authors.push(value);
            }
        }
        "language" if parsed.language.is_none() => parsed.language = Some(value),
        "identifier" if parsed.identifier.is_none() => parsed.identifier = Some(value),
        "publisher" if parsed.publisher.is_none() => parsed.publisher = Some(value),
        "date" if parsed.published.is_none() => parsed.published = Some(value),
        "description" if parsed.description.is_none() => parsed.description = Some(value),
        _ => {}
    }
}

fn local_name(element: &BytesStart<'_>) -> String {
    element.local_name().as_ref().to_ascii_lowercase()
}

fn local_name_end(element: &BytesEnd<'_>) -> String {
    element.local_name().as_ref().to_ascii_lowercase()
}

fn attribute(element: &BytesStart<'_>, name: &str) -> Option<String> {
    for attribute in element.attributes().with_checks(false).flatten() {
        if attribute.key.local_name().as_ref() == name {
            return attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|value| value.into_owned());
        }
    }
    None
}

fn read_cover_meta(element: &BytesStart<'_>, data: &mut OpfData) {
    if let (Some(name), Some(content)) = (attribute(element, "name"), attribute(element, "content"))
        && name.eq_ignore_ascii_case("cover")
    {
        data.cover_id = Some(content);
    }
}

fn push_manifest_item(element: &BytesStart<'_>, data: &mut OpfData) {
    let Some(id) = attribute(element, "id") else {
        return;
    };
    let Some(href) = attribute(element, "href") else {
        return;
    };
    data.items.push(ManifestItem {
        id,
        href,
        media_type: attribute(element, "media-type").unwrap_or_default(),
        properties: attribute(element, "properties").unwrap_or_default(),
    });
}

fn decode_entity(reference: &str) -> Option<String> {
    let decoded = match reference {
        "amp" => "&".to_string(),
        "lt" => "<".to_string(),
        "gt" => ">".to_string(),
        "quot" => "\"".to_string(),
        "apos" => "'".to_string(),
        _ => {
            let code = if let Some(hex) = reference
                .strip_prefix("#x")
                .or_else(|| reference.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16).ok()?
            } else if let Some(decimal) = reference.strip_prefix('#') {
                decimal.parse().ok()?
            } else {
                return Some(format!("&{reference};"));
            };
            char::from_u32(code)?.to_string()
        }
    };
    Some(decoded)
}

fn image_media_type(media_type: &str, href: &str) -> Option<String> {
    let declared = media_type.trim().to_ascii_lowercase();
    let normalized = match declared.as_str() {
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/png" => Some("image/png"),
        "image/gif" => Some("image/gif"),
        "image/webp" => Some("image/webp"),
        "image/svg+xml" => Some("image/svg+xml"),
        _ => {
            let extension = href.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            match extension.as_str() {
                "jpg" | "jpeg" => Some("image/jpeg"),
                "png" => Some("image/png"),
                "gif" => Some("image/gif"),
                "webp" => Some("image/webp"),
                "svg" => Some("image/svg+xml"),
                _ => None,
            }
        }
    };
    normalized.map(str::to_string)
}

fn resolve_zip_path(opf_path: &str, href: &str) -> Option<String> {
    let href = href.split(['#', '?']).next()?.trim();
    if href.is_empty() || href.contains("://") || href.to_ascii_lowercase().starts_with("data:") {
        return None;
    }
    let href = percent_decode(href);
    let joined = if let Some(rooted) = href.strip_prefix('/') {
        rooted.to_string()
    } else {
        let base = opf_path
            .rsplit_once('/')
            .map(|(base, _)| base)
            .unwrap_or("");
        if base.is_empty() {
            href
        } else {
            format!("{base}/{href}")
        }
    };

    let mut parts = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn clean_description(text: &str) -> String {
    let mut without_tags = String::with_capacity(text.len());
    let mut in_tag = false;
    for character in text.chars() {
        match character {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                without_tags.push(' ');
            }
            _ if !in_tag => without_tags.push(character),
            _ => {}
        }
    }
    collapse_whitespace(&without_tags)
}

fn sanitize_upload_name(original: &str) -> Result<String, String> {
    let base = original
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(original)
        .trim();
    if base.is_empty() {
        return Err("No file was uploaded.".to_string());
    }
    if !base.to_ascii_lowercase().ends_with(".epub") {
        return Err("Only .epub files are accepted.".to_string());
    }

    let stem = &base[..base.len() - ".epub".len()];
    let mut cleaned = String::new();
    for (characters, character) in stem.chars().enumerate() {
        if characters >= 120 {
            break;
        }
        if character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
        {
            cleaned.push('_');
        } else {
            cleaned.push(character);
        }
    }
    let cleaned = cleaned.trim().trim_matches('.').trim();
    let stem = if cleaned.is_empty() { "book" } else { cleaned };
    Ok(format!("{stem}.epub"))
}

fn remove_quiet(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Delete temporary files left behind by an interrupted upload. One hour is
/// old enough that no upload in progress could still own the file.
fn remove_stale_uploads(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(".upload-") || !name.ends_with(".part") {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .map(|age| age.as_secs() > 3_600)
            .unwrap_or(false);
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_names_are_sanitized() {
        assert_eq!(
            sanitize_upload_name("dir/My: Book.EPUB").unwrap(),
            "My_ Book.epub"
        );
        assert_eq!(sanitize_upload_name("....epub").unwrap(), "book.epub");
        assert!(sanitize_upload_name("book.pdf").is_err());
        assert!(sanitize_upload_name("").is_err());
    }

    #[test]
    fn unsafe_filenames_are_rejected() {
        assert!(is_safe_filename("normal book.epub"));
        assert!(is_safe_filename("BOOK.EPUB"));
        assert!(!is_safe_filename("../book.epub"));
        assert!(!is_safe_filename("sub/book.epub"));
        assert!(!is_safe_filename(".hidden.epub"));
        assert!(!is_safe_filename("book.pdf"));
        assert!(!is_safe_filename("book.epub\n"));
    }

    #[test]
    fn cover_paths_are_resolved_inside_the_zip() {
        assert_eq!(
            resolve_zip_path("OEBPS/content.opf", "images/../images/cover.png").unwrap(),
            "OEBPS/images/cover.png"
        );
        assert_eq!(
            resolve_zip_path("content.opf", "/images/cover.png").unwrap(),
            "images/cover.png"
        );
        assert!(resolve_zip_path("content.opf", "https://example.com/c.png").is_none());
        assert!(resolve_zip_path("content.opf", "data:image/png;base64,xx").is_none());
    }

    #[test]
    fn titles_fall_back_to_the_filename() {
        assert_eq!(title_from_filename("My Book.epub"), "My Book");
        assert_eq!(title_from_filename("no-extension"), "no-extension");
    }
}
