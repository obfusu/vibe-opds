mod auth;
mod db;
mod library;
mod opds;
mod ui;
mod util;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use rusqlite::Connection;

use library::Library;

pub use util::now_secs;

pub struct AppState {
    pub db: Mutex<Connection>,
    pub library: Arc<Library>,
    pub admin_user: String,
    pub admin_password: String,
    pub public: bool,
    pub page_size: usize,
    pub max_upload_bytes: u64,
    /// Short-lived cache of verified OPDS credentials, keyed by username and
    /// holding `(password, expires_at)`. Avoids running Argon2 on every cover
    /// and download request.
    pub auth_cache: Mutex<HashMap<String, (String, i64)>>,
}

struct Config {
    bind: SocketAddr,
    books: PathBuf,
    db: PathBuf,
    admin_user: String,
    admin_password: String,
    public: bool,
    page_size: usize,
    max_upload_bytes: u64,
}

fn main() {
    let config = match parse_args() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("opds: {message}");
            eprintln!();
            usage();
            std::process::exit(2);
        }
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("could not start the Tokio runtime");
    if let Err(error) = runtime.block_on(run(config)) {
        eprintln!("opds: {error}");
        std::process::exit(1);
    }
}

async fn run(config: Config) -> Result<(), String> {
    if let Some(parent) = config.db.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }

    let connection = Connection::open(&config.db)
        .map_err(|error| format!("could not open {}: {error}", config.db.display()))?;
    db::init(&connection).map_err(|error| format!("could not prepare the database: {error}"))?;

    let library = Library::new(config.books.clone())
        .map_err(|error| format!("could not open {}: {error}", config.books.display()))?;

    let state = Arc::new(AppState {
        db: Mutex::new(connection),
        library: Arc::new(library),
        admin_user: config.admin_user.clone(),
        admin_password: config.admin_password.clone(),
        public: config.public,
        page_size: config.page_size,
        max_upload_bytes: config.max_upload_bytes,
        auth_cache: Mutex::new(HashMap::new()),
    });

    let max_upload = usize::try_from(config.max_upload_bytes).unwrap_or(usize::MAX);
    let app = Router::new()
        .route("/", get(opds::root))
        .route("/opds", get(opds::root))
        .route("/catalog", get(opds::catalog))
        .route("/search", get(opds::search))
        .route("/opensearch.xml", get(opds::opensearch))
        .route("/download/{filename}", get(opds::download))
        .route("/covers/{filename}", get(opds::cover))
        .route("/healthcheck", get(opds::healthcheck))
        .route("/admin", get(ui::dashboard))
        .route("/admin/upload", post(ui::upload))
        .route("/admin/books/{filename}/delete", post(ui::delete_book))
        .route("/admin/users", post(ui::create_user))
        .route("/admin/users/{id}/password", post(ui::reset_password))
        .route("/admin/users/{id}/delete", post(ui::delete_user))
        .layer(DefaultBodyLimit::max(max_upload))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(|error| format!("could not bind {}: {error}", config.bind))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("could not read the bound address: {error}"))?;

    println!("Simple OPDS listening on http://{address}");
    println!("  Books folder : {}", config.books.display());
    println!("  Database     : {}", config.db.display());
    println!(
        "  Catalog      : {}",
        if config.public {
            "public (no login)".to_string()
        } else {
            "requires an OPDS user".to_string()
        }
    );
    println!(
        "  Admin UI     : http://{address}/admin  (user '{}', password '{}')",
        config.admin_user, config.admin_password
    );

    axum::serve(listener, app)
        .await
        .map_err(|error| format!("server error: {error}"))
}

fn parse_args() -> Result<Config, String> {
    let mut bind = "0.0.0.0:8080".to_string();
    let mut books = PathBuf::from("books");
    let mut database = PathBuf::from("opds.db");
    let mut admin_user = "admin".to_string();
    let mut admin_password = util::random_hex(8);
    let mut public = false;
    let mut page_size = 50usize;
    let mut max_upload = 512 * 1024 * 1024u64;

    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match argument.as_str() {
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            "--bind" => bind = value("--bind")?,
            "--books" | "--library" => books = PathBuf::from(value("--books")?),
            "--db" => database = PathBuf::from(value("--db")?),
            "--admin-user" => admin_user = value("--admin-user")?,
            "--admin-password" => admin_password = value("--admin-password")?,
            "--page-size" => {
                page_size = value("--page-size")?
                    .parse()
                    .map_err(|_| "--page-size must be a number".to_string())?;
                if page_size == 0 {
                    return Err("--page-size must be at least 1".to_string());
                }
            }
            "--max-upload-mb" => {
                let megabytes: u64 = value("--max-upload-mb")?
                    .parse()
                    .map_err(|_| "--max-upload-mb must be a number".to_string())?;
                if megabytes == 0 {
                    return Err("--max-upload-mb must be at least 1".to_string());
                }
                max_upload = megabytes.saturating_mul(1024 * 1024);
            }
            "--public" | "--no-auth" => public = true,
            other => return Err(format!("unknown option {other}")),
        }
    }

    if admin_user.is_empty() || admin_user.contains(':') {
        return Err("--admin-user must be non-empty and contain no ':'".to_string());
    }
    if admin_password.is_empty() {
        return Err("--admin-password must not be empty".to_string());
    }

    let bind: SocketAddr = bind
        .parse()
        .map_err(|_| "invalid --bind address (try 0.0.0.0:8080)".to_string())?;

    Ok(Config {
        bind,
        books,
        db: database,
        admin_user,
        admin_password,
        public,
        page_size,
        max_upload_bytes: max_upload,
    })
}

fn usage() {
    println!(
        "Simple OPDS {} - a single-binary EPUB catalog\n\
         \n\
         Usage: opds [options]\n\
         \n\
         Options:\n\
         \x20 --bind <ADDR>              Address to listen on (default 0.0.0.0:8080)\n\
         \x20 --books <DIR>              Folder scanned for .epub files (default books)\n\
         \x20 --db <FILE>                SQLite database for users (default opds.db)\n\
         \x20 --admin-user <NAME>        Admin UI username (default admin)\n\
         \x20 --admin-password <PASS>    Admin UI password (default: random, printed at startup)\n\
         \x20 --public                   Serve the catalog without a login\n\
         \x20 --page-size <N>            Books per OPDS page (default 50)\n\
         \x20 --max-upload-mb <N>        Upload size limit in MiB (default 512)\n\
         \x20 -h, --help                 Show this help",
        env!("CARGO_PKG_VERSION")
    );
}
