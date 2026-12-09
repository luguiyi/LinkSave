# linksave-server

[中文](README.md) | [English](README.en.md)

`linksave-server` is the optional **HTTP backend** for LinkSave. It is a thin,
self-contained Go object server; LinkSave remains responsible for the V2 cloud
layout, version arbitration, caching and conflict handling.

It is **not** a WebDAV server and it does not replace a WebDAV provider for
existing deployments. The default LinkSave backend remains `kind = "webdav"`.

## API

- API version: `v1` (independent of LinkSave's CLI `protocol: 1`)
- Base URL: `http://host:port/v1`
- Authentication: HTTP Basic when `-username` is configured; otherwise open
- OpenAPI: [api/openapi.yaml](api/openapi.yaml)
- Storage layout: LinkSave's V2 layout (`layout: 2`, `meta.json` schema 2) is
  stored as ordinary files under `-root`

Endpoints:

| Method | Path | Purpose |
|---|---|---|
| GET | `/v1/health` | readiness + authentication probe |
| GET | `/v1/objects?path=...` | raw object bytes |
| GET | `/v1/objects?path=...&stat=1` | one `Entry` |
| GET | `/v1/objects?path=...&list=1` | directory listing |
| PUT | `/v1/objects?path=...` | create/replace object (atomic) |
| DELETE | `/v1/objects?path=...` | delete file or empty directory |
| POST | `/v1/objects/mkdir?path=...` | create directory and parents |
| POST | `/v1/objects/move` | rename with optional overwrite |

`path` is slash-separated, relative to the server `-root`, and must not contain
absolute paths, `..`, empty segments or control characters.

## Build

```bash
cd server
go build -o bin/linksave-server ./cmd/linksave-server
go test ./...
```

Cross-language smoke test (real Go server + real LinkSave binary):

```bash
cd server
LINKSAVE_BIN=../target/debug/linksave sh tests/e2e.sh
```

## Run

```bash
./bin/linksave-server \
  -listen 127.0.0.1:8788 \
  -root ./data \
  -username alice \
  -password 'change-me'
```

Prefer environment variables for the password:

```bash
export LINKSAVE_SERVER_PASSWORD='change-me'
./bin/linksave-server -listen 127.0.0.1:8788 -root ./data -username alice
```

Flags / environment:

| Flag | Environment | Default |
|---|---|---|
| `-listen` | `LINKSAVE_SERVER_LISTEN` | `127.0.0.1:8788` |
| `-root` | `LINKSAVE_SERVER_ROOT` | `./linksave-data` |
| `-username` | `LINKSAVE_SERVER_USERNAME` | empty (auth disabled) |
| `-password` | `LINKSAVE_SERVER_PASSWORD` | empty |
| `-max-body` | `LINKSAVE_SERVER_MAX_BODY` | `67108864` (64 MiB) |
| `-tls-cert` | `LINKSAVE_SERVER_CERT` | empty |
| `-tls-key` | `LINKSAVE_SERVER_KEY` | empty |

`-tls-cert` and `-tls-key` must be supplied together. For a LAN or public
deployment, put the server behind a TLS terminator or use these flags and
configure LinkSave's `ca_cert` if the CA is private.

## LinkSave configuration

```toml
active = "default"

[[storage]]
id = "default"
name = "默认"
kind = "webdav"                        # existing WebDAV stays the default
app = "linksave"
url = "https://dav.example.com/dav"
remote_root = "/linksave"
username = "user"
password = ""

[[storage]]
id = "http"
name = "LinkSave HTTP"
kind = "http"
app = "linksave"
url = "http://127.0.0.1:8788/v1"       # API base, includes /v1
remote_root = "/linksave"
username = "alice"
password = "change-me"
```

Select the HTTP backend only when wanted:

```bash
linksave sync --storage http ...
```

Without `--storage`, `active` is used. An absent/empty `kind` means `webdav`,
so existing configurations keep working.

## Security and limits

- The server is a file-service process: run it as a dedicated user, with a
  dedicated `-root`, and do not expose it without authentication and TLS.
- Path traversal is rejected; symlinks are not followed for regular objects.
- Writes use a temp file + rename in the same directory.
- `move` is atomic on one filesystem; an optional `overwrite` replaces the
  destination.
- There is no built-in multi-user ACL. Use one server account per deployment or
  isolate storage roots.
- LinkSave still enforces its own app layout, conflict detection and backups;
  the server only stores bytes.

## Documentation

- HTTP API: [docs/HTTP-BACKEND.en.md](docs/HTTP-BACKEND.en.md)
- OpenAPI: [api/openapi.yaml](api/openapi.yaml)
- Chinese README: [README.md](README.md)

## Versioning

The server binary has its own `Version` (`internal/httpapi.Version`) and its own
release cadence. It does **not** change LinkSave's CLI `protocol` or the V2
cloud layout.
