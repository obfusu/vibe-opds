## Vibecoded repo

# simple-opds

Two small, self-hosted Rust servers for a personal ebook library:

| Project | Binary | What it does |
| --- | --- | --- |
| [`opds/`](opds/) | `opds` | Scans a folder for EPUBs and serves an **OPDS 1.2** catalog, plus a web UI for users, uploads and library management. |
| root crate | `kosync` | [KOReader](https://koreader.rocks/) progress-sync server (kosync v1) with its own admin UI. |

Both are single-binary applications with SQLite compiled in. No external
database, cache, or runtime files are required beyond the database and the books
folder.

---

## Simple OPDS

A standalone OPDS 1.2 server for the EPUBs already in a folder.

- Navigation and acquisition Atom feeds, OpenSearch, paging.
- Metadata and cover images are read from each EPUB's OPF package document.
  Broken or metadata-less EPUBs fall back to the filename.
- Browser admin UI to create/reset/delete users, upload EPUBs, and delete books.
- Uploads are validated as EPUBs (ZIP + `container.xml` + package document),
  cleaned up on failure, and renamed automatically when a name already exists.
- Catalog access uses HTTP Basic auth against users stored in SQLite
  (Argon2 password hashes). Use `--public` to disable catalog login.
- Download supports HTTP `Range` requests, so readers can resume.
- Only regular `.epub` files in the library folder are listed; hidden files and
  other extensions are ignored.
- Cover images get a restrictive `Content-Security-Policy` because EPUBs may
  contain SVG covers.

### Build

```sh
cargo build --release --manifest-path opds/Cargo.toml
# binary: opds/target/release/opds

# optionally install it
cargo install --path opds

# run the tests
cargo test --manifest-path opds/Cargo.toml
```

### Run

```sh
./opds/target/release/opds
```

```
Simple OPDS listening on http://0.0.0.0:8080
  Books folder : /path/to/books
  Database     : opds.db
  Catalog      : requires an OPDS user
  Admin UI     : http://127.0.0.1:8080/admin  (user 'admin', password '1a2b…')
```

Open `http://<server-ip>:8080/admin`, sign in with the admin credentials, then:

1. Create one or more users for your e-readers.
2. Upload EPUBs, or copy them into the books folder yourself.
3. Add `http://<server-ip>:8080/` as an OPDS catalog in your reader and sign in
   with one of those users.

Options:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--bind <ADDR>` | `0.0.0.0:8080` | Listen address |
| `--books <DIR>` | `books` | Folder scanned for `.epub` files (created if missing) |
| `--db <PATH>` | `opds.db` | SQLite database for users (created if missing) |
| `--admin-user <NAME>` | `admin` | Admin UI username |
| `--admin-password <PASS>` | random | Admin UI password |
| `--public` | off | Serve the catalog without requiring a login |
| `--page-size <N>` | `50` | Books per OPDS acquisition page |
| `--max-upload-mb <N>` | `512` | Maximum upload size in MiB |

The admin password is printed at startup. Pass `--admin-password` (or use a
process manager / environment wrapper) when you need a stable password.

### OPDS endpoints

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/`, `/opds` | OPDS navigation feed |
| `GET` | `/catalog?page=N` | OPDS acquisition feed of all books |
| `GET` | `/search?q=TERM` | Search title, author, or filename |
| `GET` | `/opensearch.xml` | OpenSearch description |
| `GET` | `/download/{filename}` | EPUB download with `Range` support |
| `GET` | `/covers/{filename}` | Extracted cover image |
| `GET` | `/healthcheck` | `{"state":"OK"}` |
| `GET` | `/admin` | Admin UI (Basic auth) |

Admin actions are `POST` requests under `/admin/` (upload, book delete, user
create, password reset, user delete). They are intentionally not linked from the
catalog.

### Metadata and covers

The server reads `META-INF/container.xml`, follows the package document, and
extracts:

- title, creators, language, identifier, publisher, date, description;
- the cover declared by `properties="cover-image"`, the EPUB 2 `<meta
  name="cover">` entry, or an image whose name contains `cover`.

Cover formats supported: JPEG, PNG, GIF, WebP, and SVG. Descriptions are
stripped of markup and truncated for the feed. Everything is cached in memory
and re-read only when a file's size or modification time changes.

### Data and backups

Users and password hashes live in the SQLite file (`opds.db` by default). EPUBs
are never copied into the database.

```sh
sqlite3 opds.db ".backup 'opds-backup.db'"
```

### Security

`--public` is convenient on a trusted LAN, but an unauthenticated catalog lets
anyone download the library. With authentication enabled, OPDS clients send
HTTP Basic credentials, which are only as private as the connection: **put the
server behind TLS** (Caddy, nginx, Traefik), Tailscale, or a VPN if it is
reachable beyond a trusted network. The admin UI also uses Basic auth and has no
CSRF tokens; keep it on a trusted network.

Successful OPDS credentials are cached in memory for five minutes to avoid
running Argon2 on every cover and download request. Resetting a user's password
or deleting the user clears that cache entry immediately.

---

## kosync

A single-binary, self-hosted KOReader progress-sync server with a local SQLite
database and a small web UI for user management and status.

- Implements the kosync v1 protocol (`/users/*`, `/syncs/progress`), verified
  against [`kosync-conformance`](https://github.com/pid1/kosync-conformance):
  **50 passed, 0 failed**.
- SQLite is compiled into the binary. No external database, cache or service.
- One executable (~2.8 MB), no runtime files besides the database.
- Password-protected admin UI: users, last seen/sync, books, reading positions,
  devices, create/reset/delete.

### Build and run

```sh
cargo build --release
# binary: target/release/kosync

./target/release/kosync
```

```
kosync is running
  admin UI:   http://127.0.0.1:8080/admin
  sync URL:   http://<this-machine-ip>:8080
  database:   /path/to/kosync.db
  admin user: admin
  admin pass: 4f1c…  (generated; set KOSYNC_ADMIN_PASSWORD to choose your own)
```

Options:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--bind <ADDR>` | `0.0.0.0:8080` | Listen address |
| `--db <PATH>` | `kosync.db` | SQLite database file (created if missing) |
| `--admin-user <NAME>` | `admin` | Admin UI username |
| `--admin-password <PASS>` | random | Admin UI password (or `KOSYNC_ADMIN_PASSWORD`) |
| `--no-registration` | off | Disable KOReader self-registration |

If no admin password is supplied, a random one is generated and printed once at
startup. Set `KOSYNC_ADMIN_PASSWORD` (or pass `--admin-password`) for a stable
password.

### Connect KOReader

1. Start `kosync` on a machine your e-reader can reach.
2. In KOReader: **Tools → Progress sync → Custom sync server**, enter
   `http://<server-ip>:8080` (no trailing `/syncs`).
3. Create the account either in KOReader's registration dialog or in the admin
   UI, then use the same username/password on every device.
4. Usernames may not contain `:` (a protocol rule). Passwords are hashed to MD5
   on the device; the server never sees the plaintext.

Reading progress, device name, device id, timestamp and—if the device opts in—
book metadata (filename, title, authors) are stored per user and per book.

### Admin UI

Open `http://<server-ip>:8080/admin`. The browser prompts for the admin
credentials (HTTP Basic auth). From there you can:

- see server totals and the 50 most recent syncs;
- create users with a plaintext password (hashed to MD5 for KOReader);
- open a user to see every synced book, progress, position, device and timestamp;
- reset a user's password or delete the user and all their progress.

### Protocol endpoints

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/healthcheck` | `{"state":"OK"}` |
| `POST` | `/users/create` | Register (`username`, MD5 `password`) |
| `GET` | `/users/auth` | Validate `x-auth-user` / `x-auth-key` |
| `PUT` | `/syncs/progress` | Push a position |
| `GET` | `/syncs/progress/{document}` | Pull a position; unknown docs return `200 {}` |
| `PUT` | `/users/password` | Change password with current credentials |
| `DELETE` | `/users/me` | Delete the account and all its progress |

The `Accept` header is not required, and request `Content-Type` is not enforced,
which keeps KOReader and third-party clients working.

### Data and backups

Everything lives in the SQLite file (`kosync.db` by default). WAL mode and
foreign keys are enabled; deleting a user cascades to their progress.

```sh
sqlite3 kosync.db ".backup 'kosync-backup.db'"
```

The database stores KOReader's client-side MD5 credential, not the password. It
does not store book files—only opaque document hashes.

### Security

The protocol sends the MD5 credential in plaintext headers on every request, so
**run this over TLS** if it is reachable beyond a trusted LAN. Put it behind a
reverse proxy (Caddy, nginx, Traefik), Tailscale, or a VPN. The admin UI uses
HTTP Basic auth and has no CSRF tokens; do not expose it to untrusted networks.

---

## Legacy Python prototype

`server.py` is the original dependency-free OPDS server. The Rust `opds` binary
above supersedes it, but the script remains for reference:

```sh
python3 server.py --dir ./books --port 9000
```
