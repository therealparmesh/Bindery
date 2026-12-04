# Content server interoperability

The standalone server serves one or more calibre libraries over HTTP or HTTPS. Browsers and OPDS readers can discover, search and download books. Stock calibre 9.20 and the native client can authenticate, select a library, read metadata and perform supported changes. Start it on an explicit interface to share the collection on a local network. The default interface is loopback.

Sharing announces the OPDS catalogue via Bonjour. Local readers receive its address, port and catalogue path. The service withdraws the announcement on shutdown. The command line accepts `--disable-use-bonjour` to turn discovery off. `--url-prefix /books/shelf` gives the catalogue and its links a path for use behind a reverse proxy. `--max-opds-items` controls the size of acquisition pages (default 30), and `--num-per-page` sets the number of books per browser page (default 50). [Discovery](parity/content_discovery.py) · [Search pages and downloads](parity/opds_pages.py)

```sh
calibre-server --userdb users.sqlite --manage-users -- add editor < editor-password.txt
calibre-server --userdb users.sqlite --manage-users -- add --readonly reader < reader-password.txt
calibre-server --enable-auth --userdb users.sqlite --listen-on 127.0.0.1 --port 8080 "Shelf A" "Shelf B"
calibredb list --with-library 'http://127.0.0.1:8080#Shelf_A' --username reader --password '<stdin>'
```

The account database uses calibre’s SQLite schema and password representation. The server rereads credentials, write permissions and allow/block lists on each request. Administrators can use add, remove, list, chpass, readonly, change_set_password and libraries with the stock `--manage-users --` syntax. Self-service password changes require the current password and respect the account setting. `--ssl-certfile` and `--ssl-keyfile` enable HTTPS. Automatic authentication selects Basic over TLS and Digest otherwise. With no password argument, the command-line administrator reads the password from standard input through EOF. Digest uses expiring one-time challenges with nonce counts. Cross-origin browser writes are rejected. Anonymous writes require an explicit loopback setting.

| Surface | Working coverage |
| --- | --- |
| Browser and OPDS | Library selection, fielded and saved searches, paginated listings, covers, ebook downloads and single-byte ranges. Each library has its own acquisition and search links. |
| JSON library endpoints | Library discovery, book lists and metadata, search, format downloads, add book, edit fields, replace cover and trash books. |
| Stock calibredb command protocol | Bounded MessagePack/JSON with typed calibre values, read and write account checks, list, search, saved searches, show/set metadata, add, add format, remove and export. Export includes attached book data files. |
| Restricted accounts | Allow/block library names, standard bibliographic per-library filters, named search expansion and boolean combinations. Unsupported access filters deny access. Stock command RPC is disabled for an account with a filter on the selected library. |
| Native calibredb as HTTP client | Basic and Digest negotiation with explicit timeout and password input from stdin or a file. Reads and changes go to the selected library. |

`rust/parity/server_clients.py` uses real 9.20 executables, temporary catalogues, separate local ports and a temporary account database. It checks original client to Rust over Basic and Digest and Rust to the original server over Digest. It exercises authenticated addition, display, write, export, deletion, saved searches, read-only and per-book boundaries, same-origin checks and password changes. An independent HTTPS client verifies a private test certificate and authenticated access. The Linux packaged smoke also checks Digest on a clean Debian system.

The native web interface covers catalogue browsing and downloads. The upstream web application, background jobs, full command RPC matrix, every CLI option, interactive user administration, plugboards, server-side templates and advanced access filters do not have full compatibility. Local reading, annotations and plugins fall outside this edition.

When launched without library folders, the standalone server reads the desktop's saved library usage counts. The most frequently opened available library is the default. Explicit folder arguments select the shared libraries for that launch. Rune records opened libraries in the same settings as calibre. [Compare library discovery](parity/known_libraries.py)
