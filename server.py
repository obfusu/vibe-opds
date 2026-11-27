#!/usr/bin/env python3
"""A minimal OPDS 1.2 catalog server built on the Python standard library.

Serve a directory of ebooks as an OPDS catalog:

    python3 server.py --dir ./books --port 8080

Then point an OPDS reader (KOReader, Thorium, Moon+ Reader, ...) at
http://<host>:8080/
"""

from __future__ import annotations

import argparse
import re
import uuid
from dataclasses import dataclass
from datetime import datetime, timezone
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote, unquote, urlsplit
from xml.sax.saxutils import escape, quoteattr

OPDS_NAV = "application/atom+xml;profile=opds-catalog;kind=navigation"
OPDS_ACQ = "application/atom+xml;profile=opds-catalog;kind=acquisition"

NAV_FEED_ID = "urn:uuid:" + str(uuid.uuid5(uuid.NAMESPACE_URL, "simple-opds:navigation"))
CATALOG_FEED_ID = "urn:uuid:" + str(uuid.uuid5(uuid.NAMESPACE_URL, "simple-opds:catalog"))

MEDIA_TYPES = {
    ".epub": "application/epub+zip",
    ".pdf": "application/pdf",
    ".mobi": "application/x-mobipocket-ebook",
    ".azw": "application/vnd.amazon.ebook",
    ".azw3": "application/vnd.amazon.ebook",
    ".fb2": "application/x-fictionbook+xml",
    ".cbz": "application/vnd.comicbook+zip",
    ".cbr": "application/vnd.comicbook-rar",
    ".txt": "text/plain",
    ".md": "text/markdown",
}

CHUNK_SIZE = 64 * 1024


@dataclass(frozen=True)
class Book:
    name: str
    path: Path
    title: str
    author: str
    media_type: str
    updated: datetime
    size: int

    @property
    def id(self) -> str:
        return "urn:uuid:" + str(uuid.uuid5(uuid.NAMESPACE_URL, "simple-opds:" + self.name))

    @property
    def href(self) -> str:
        return "/download/" + quote(self.name, safe="")


def iso(moment: datetime) -> str:
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def now_iso() -> str:
    return iso(datetime.now(timezone.utc))


def split_name(stem: str) -> tuple[str, str]:
    """Turn ``Author - Title`` file names into title/author metadata."""
    match = re.match(r"^(?P<author>.+?)\s+-\s+(?P<title>.+)$", stem)
    if match:
        return match["title"].strip(), match["author"].strip()
    return stem.strip(), "Unknown"


def scan_books(directory: Path) -> dict[str, Book]:
    try:
        entries = sorted(directory.iterdir(), key=lambda p: p.name.casefold())
    except OSError:
        return {}

    books: dict[str, Book] = {}
    for path in entries:
        if not path.is_file() or path.name.startswith("."):
            continue
        media_type = MEDIA_TYPES.get(path.suffix.lower())
        if media_type is None:
            continue
        try:
            stat = path.stat()
        except OSError:
            continue
        title, author = split_name(path.stem)
        books[path.name] = Book(
            name=path.name,
            path=path,
            title=title,
            author=author,
            media_type=media_type,
            updated=datetime.fromtimestamp(stat.st_mtime, timezone.utc),
            size=stat.st_size,
        )
    return books


def feed_header(title: str, feed_id: str, self_href: str, kind: str, updated: str) -> list[str]:
    return [
        '<?xml version="1.0" encoding="UTF-8"?>',
        '<feed xmlns="http://www.w3.org/2005/Atom"'
        ' xmlns:opds="http://opds-spec.org/2010/catalog"'
        ' xmlns:dc="http://purl.org/dc/terms/">',
        f"  <id>{escape(feed_id)}</id>",
        f"  <title>{escape(title)}</title>",
        f"  <updated>{updated}</updated>",
        "  <author><name>Simple OPDS</name></author>",
        f"  <link rel=\"self\" href={quoteattr(self_href)} type={quoteattr(kind)}/>",
        f"  <link rel=\"start\" href=\"/\" type={quoteattr(OPDS_NAV)}/>",
    ]


def navigation_feed(books: dict[str, Book]) -> str:
    stamp = now_iso()
    lines = feed_header("Simple OPDS", NAV_FEED_ID, "/", OPDS_NAV, stamp)
    lines += [
        "  <entry>",
        "    <title>All Books</title>",
        f"    <id>{CATALOG_FEED_ID}</id>",
        f"    <updated>{stamp}</updated>",
        f'    <content type="text">{len(books)} book(s) in the library</content>',
        f"    <link rel=\"subsection\" href=\"/catalog\" type={quoteattr(OPDS_ACQ)}/>",
        "  </entry>",
        "</feed>",
    ]
    return "\n".join(lines) + "\n"


def acquisition_feed(books: dict[str, Book]) -> str:
    ordered = sorted(books.values(), key=lambda b: b.title.casefold())
    stamp = max((iso(book.updated) for book in ordered), default=now_iso())
    lines = feed_header("All Books", CATALOG_FEED_ID, "/catalog", OPDS_ACQ, stamp)
    lines.append(f'  <link rel="up" href="/" type={quoteattr(OPDS_NAV)}/>')

    for book in ordered:
        lines += [
            "  <entry>",
            f"    <title>{escape(book.title)}</title>",
            f"    <id>{book.id}</id>",
            f"    <updated>{iso(book.updated)}</updated>",
            f"    <author><name>{escape(book.author)}</name></author>",
            f'    <dc:format>{escape(book.media_type)}</dc:format>',
            "    <link rel=\"http://opds-spec.org/acquisition\""
            f" href={quoteattr(book.href)} type={quoteattr(book.media_type)}"
            f' length="{book.size}"/>',
            "  </entry>",
        ]

    lines.append("</feed>")
    return "\n".join(lines) + "\n"


class OPDSServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address: tuple[str, int], books_dir: Path):
        self.books_dir = books_dir
        super().__init__(address, OPDSHandler)


class OPDSHandler(BaseHTTPRequestHandler):
    server_version = "SimpleOPDS/1.0"
    protocol_version = "HTTP/1.1"

    @property
    def books_dir(self) -> Path:
        return self.server.books_dir  # type: ignore[attr-defined]

    def do_GET(self) -> None:
        self.handle_request(head=False)

    def do_HEAD(self) -> None:
        self.handle_request(head=True)

    def handle_request(self, head: bool) -> None:
        path = urlsplit(self.path).path

        if path in ("/", "/opds", "/index.xml"):
            self.send_feed(navigation_feed(scan_books(self.books_dir)), OPDS_NAV, head)
        elif path == "/catalog":
            self.send_feed(acquisition_feed(scan_books(self.books_dir)), OPDS_ACQ, head)
        elif path.startswith("/download/"):
            name = unquote(path[len("/download/"):])
            book = scan_books(self.books_dir).get(name)
            if book is None:
                self.send_error(HTTPStatus.NOT_FOUND, "Book not found")
                return
            self.send_book(book, head)
        elif path == "/favicon.ico":
            self.send_response(HTTPStatus.NO_CONTENT)
            self.send_header("Content-Length", "0")
            self.end_headers()
        else:
            self.send_error(HTTPStatus.NOT_FOUND)

    def send_feed(self, body: str, content_type: str, head: bool) -> None:
        data = body.encode("utf-8")
        self.send_response(HTTPStatus.OK)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-cache")
        self.end_headers()
        if not head:
            self.wfile.write(data)

    def send_book(self, book: Book, head: bool) -> None:
        size = book.size
        start, end = 0, size - 1
        status = HTTPStatus.OK
        content_range = None

        range_header = self.headers.get("Range", "").strip()
        if range_header.startswith("bytes="):
            match = re.fullmatch(r"(\d*)-(\d*)", range_header[len("bytes="):].strip())
            if match is None or not (match.group(1) or match.group(2)):
                self.send_range_error(size)
                return
            if match.group(1):
                start = int(match.group(1))
                end = int(match.group(2)) if match.group(2) else size - 1
            else:
                suffix = int(match.group(2))
                if suffix == 0:
                    self.send_range_error(size)
                    return
                start = max(size - suffix, 0)
                end = size - 1
            if start >= size or start > end:
                self.send_range_error(size)
                return
            end = min(end, size - 1)
            status = HTTPStatus.PARTIAL_CONTENT
            content_range = f"bytes {start}-{end}/{size}"

        length = max(end - start + 1, 0)
        ascii_name = book.name.encode("ascii", "replace").decode().replace('"', "_").replace("\\", "_")
        disposition = f"inline; filename=\"{ascii_name}\"; filename*=UTF-8''{quote(book.name)}"

        self.send_response(status)
        self.send_header("Content-Type", book.media_type)
        self.send_header("Content-Length", str(length))
        self.send_header("Content-Disposition", disposition)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Last-Modified", self.date_time_string(book.updated.timestamp()))
        if content_range:
            self.send_header("Content-Range", content_range)
        self.end_headers()

        if head or length == 0:
            return
        try:
            with book.path.open("rb") as handle:
                handle.seek(start)
                remaining = length
                while remaining > 0:
                    chunk = handle.read(min(CHUNK_SIZE, remaining))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    remaining -= len(chunk)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def send_range_error(self, size: int) -> None:
        self.send_response(HTTPStatus.REQUESTED_RANGE_NOT_SATISFIABLE)
        self.send_header("Content-Range", f"bytes */{size}")
        self.send_header("Content-Length", "0")
        self.end_headers()


def main() -> None:
    parser = argparse.ArgumentParser(description="Serve a directory of ebooks as a minimal OPDS catalog.")
    parser.add_argument("--dir", default="books", help="directory containing ebooks (default: ./books)")
    parser.add_argument("--host", default="0.0.0.0", help="address to bind (default: 0.0.0.0)")
    parser.add_argument("--port", type=int, default=8080, help="port to listen on (default: 8080)")
    args = parser.parse_args()

    books_dir = Path(args.dir).expanduser().resolve()
    books_dir.mkdir(parents=True, exist_ok=True)

    server = OPDSServer((args.host, args.port), books_dir)
    shown_host = "127.0.0.1" if args.host in ("", "0.0.0.0", "::") else args.host
    print(f"Serving {books_dir}")
    print(f"OPDS catalog: http://{shown_host}:{server.server_port}/")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\nStopped.")
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
