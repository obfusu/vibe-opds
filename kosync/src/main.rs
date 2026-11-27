mod api;
mod db;
mod ui;

use std::io::Read;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::response::Redirect;
use axum::routing::{get, post};
use rusqlite::Connection;

pub struct AppState {
    pub db: Mutex<Connection>,
    pub admin_user: String,
    pub admin_password: String,
    pub registration_enabled: bool,
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Constant-time-ish string comparison, so credential checks do not leak the
/// matching prefix length through timing.
pub fn secure_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

struct Config {
    bind: String,
    db_path: PathBuf,
    admin_user: String,
    admin_password: Option<String>,
    registration_enabled: bool,
}

fn main() {
    let config = parse_args();

    if let Some(parent) = config.db_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        die(format!(
            "cannot create database directory {}: {err}",
            parent.display()
        ));
    }

    let conn = Connection::open(&config.db_path).unwrap_or_else(|err| {
        die(format!(
            "cannot open database {}: {err}",
            config.db_path.display()
        ))
    });
    db::init(&conn).unwrap_or_else(|err| die(format!("cannot initialise database: {err}")));

    let (admin_password, generated) = match config.admin_password.or_else(|| {
        std::env::var("KOSYNC_ADMIN_PASSWORD")
            .ok()
            .filter(|s| !s.is_empty())
    }) {
        Some(password) => (password, false),
        None => (random_hex(16), true),
    };

    let state = Arc::new(AppState {
        db: Mutex::new(conn),
        admin_user: config.admin_user,
        admin_password,
        registration_enabled: config.registration_enabled,
    });

    let app = build_router(state.clone());

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to start async runtime");
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&config.bind)
            .await
            .unwrap_or_else(|err| die(format!("cannot bind {}: {err}", config.bind)));

        let local = listener
            .local_addr()
            .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 0)));
        let display = if local.ip().is_unspecified() {
            format!("127.0.0.1:{}", local.port())
        } else {
            local.to_string()
        };

        println!("kosync is running");
        println!("  admin UI:   http://{display}/admin");
        println!("  sync URL:   http://<this-machine-ip>:{}", local.port());
        println!("  database:   {}", config.db_path.display());
        println!("  admin user: {}", state.admin_user);
        if generated {
            println!(
                "  admin pass: {}  (generated; set KOSYNC_ADMIN_PASSWORD to choose your own)",
                state.admin_password
            );
        } else {
            println!("  admin pass: (from --admin-password or KOSYNC_ADMIN_PASSWORD)");
        }
        if !state.registration_enabled {
            println!("  note:       new user registration is disabled");
        }

        axum::serve(listener, app).await.expect("server error");
    });
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::to("/admin") }))
        .route("/healthcheck", get(api::healthcheck))
        .route("/users/create", post(api::create_user))
        .route("/users/auth", get(api::users_auth))
        .route("/users/me", axum::routing::delete(api::delete_me))
        .route("/users/password", axum::routing::put(api::change_password))
        .route("/syncs/progress", axum::routing::put(api::put_progress))
        .route("/syncs/progress/{document}", get(api::get_progress))
        .route("/admin", get(ui::dashboard))
        .route("/admin/users", post(ui::create_user))
        .route("/admin/users/{id}", get(ui::user_detail))
        .route("/admin/users/{id}/delete", post(ui::delete_user))
        .route("/admin/users/{id}/password", post(ui::reset_password))
        .with_state(state)
}

fn parse_args() -> Config {
    let mut config = Config {
        bind: "0.0.0.0:8080".to_string(),
        db_path: PathBuf::from("kosync.db"),
        admin_user: "admin".to_string(),
        admin_password: None,
        registration_enabled: true,
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--bind" => config.bind = value(&args, &mut index, "--bind"),
            "--db" => config.db_path = PathBuf::from(value(&args, &mut index, "--db")),
            "--admin-user" => config.admin_user = value(&args, &mut index, "--admin-user"),
            "--admin-password" => {
                config.admin_password = Some(value(&args, &mut index, "--admin-password"))
            }
            "--no-registration" => config.registration_enabled = false,
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "--version" => {
                println!("kosync {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => die(format!("unknown argument: {other}\nTry --help.")),
        }
        index += 1;
    }
    config
}

fn value(args: &[String], index: &mut usize, flag: &str) -> String {
    *index += 1;
    args.get(*index)
        .cloned()
        .unwrap_or_else(|| die(format!("{flag} requires a value")))
}

fn print_help() {
    println!(
        "kosync {} - a single-binary KOReader progress sync server

USAGE:
    kosync [OPTIONS]

OPTIONS:
    --bind <ADDR>              Address to listen on (default: 0.0.0.0:8080)
    --db <PATH>                SQLite database path (default: kosync.db)
    --admin-user <NAME>        Admin UI username (default: admin)
    --admin-password <PASS>    Admin UI password (or KOSYNC_ADMIN_PASSWORD)
    --no-registration          Disable KOReader self-registration
    -h, --help                 Print this help
    --version                  Print the version

The admin UI is served at /admin. If no admin password is supplied, a random
one is generated and printed at startup.",
        env!("CARGO_PKG_VERSION")
    );
}

fn random_hex(byte_count: usize) -> String {
    let mut bytes = vec![0u8; byte_count];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_ok()
    {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:032x}")
}

fn die(message: impl AsRef<str>) -> ! {
    eprintln!("kosync: {}", message.as_ref());
    std::process::exit(2);
}
