# LinkSave HTTP Backend API v1

[中文](HTTP-BACKEND.md) | [English](HTTP-BACKEND.en.md)

This document is the public contract for `kind = "http"` in LinkSave. The
server implementation lives in this directory; LinkSave only consumes the API.

## Positioning

- LinkSave CLI protocol stays `protocol: 1`.
- Cloud layout stays `layout: 2`; `meta.json` schema stays 2.
- HTTP API version is **`v1`**, independent of the CLI protocol.
- WebDAV remains the default backend. HTTP is opt-in via `[[storage]]`.

## URL and path model

The LinkSave storage entry:

```toml
[[storage]]
id = "http"
kind = "http"
url = "https://sync.example.com/v1"
remote_root = "/linksave"
```

`url` is the API base, including `/v1`. `remote_root` is the object namespace;
the client sends paths as `<remote_root>/<rel>` through the `path` query
parameter. The server maps that path under its own `-root`.

Example: `url=https://sync.example.com/v1`, `remote_root=/linksave`, object
`GBA/<sha>/state/resume.state` becomes:

```text
GET https://sync.example.com/v1/objects?path=linksave%2FGBA%2F...%2Fresume.state
```

## Authentication

HTTP Basic. If `-username` is empty the server disables authentication; the
default listen address is `0.0.0.0:8788`, so anonymous mode is only suitable
for a trusted LAN. LinkSave sends the configured `username`/`password`; it never
logs credentials.

## Endpoints

### `GET /v1/health`

Returns `200` and:

```json
{"ok":true,"service":"linksave-server","api":1,"version":"0.3.2"}
```

Used as the LinkSave `probe()`.

### `GET /v1/objects?path=PATH`

Raw object bytes. `404` means missing. `409` means the path is a directory.

Query flags:

- `stat=1`: return one entry:

  ```json
  {"name":"resume.state","is_dir":false,"size":1234,"modified":"2026-12-09T12:00:00Z"}
  ```

- `list=1`: return directory entries:

  ```json
  {"entries":[{"name":"state","is_dir":true,"size":0}]}
  ```

### `PUT /v1/objects?path=PATH`

Raw body. Parent directories must exist; the server writes via a temp file and
rename (atomic replace on Unix; Windows has a small window when replacing an
existing target). `201` created, `204` replaced, `409` missing parent, `413` too large.

### `DELETE /v1/objects?path=PATH`

`204` deleted, `404` missing. Directories must be empty.

### `POST /v1/objects/mkdir?path=PATH`

Creates the directory and parents. `201` created, `204` already exists.

### `POST /v1/objects/move`

```json
{"from":"linksave/GBA/a.tmp","to":"linksave/GBA/a.state","overwrite":true}
```

`200` moved, `404` source missing, `409` destination parent missing or
destination exists with `overwrite=false`. The client sends `overwrite=true` for
LinkSave's upload temp-file commit; on `405/501/409` LinkSave falls back to a
direct PUT (same as WebDAV).

## Web console

The server serves an embedded single-page console at `/` (HTML/CSS/JS are
compiled into the binary) using the same HTTP Basic authentication as the API.
It aggregates the cloud layout into these read-only JSON endpoints:

Console queries use a local SQLite index (`modernc.org/sqlite`, pure Go). The
index lives next to the server executable by default; use `-index` to move it or
`-index off` to disable it. It is derived and rebuilds automatically.

The server locates the client's `remote_root` (for example `/linksave`) by
looking for `layout.json` in `-root`, one level down, then two levels down. Keep
one LinkSave cloud per server `-root`.

| Method | Path | Purpose |
|---|---|---|
| GET | `/v1/web/overview` | counters, platform breakdown, recent updates, server info |
| GET | `/v1/web/games` | games grouped by platform + ROM SHA-256 |
| GET | `/v1/web/game?platform=GBA&sha=...` | one game; units include raw `meta.json` |
| GET | `/v1/web/download?path=...` | download one file as an attachment |
| GET | `/v1/web/preview?path=...` | inline image preview (png/jpeg/webp/gif) |

There are two write operations:

```text
DELETE /v1/web/unit?platform=GBA&sha=<64 hex>&unit=state&scope=<scope>
DELETE /v1/web/game?platform=GBA&sha=<64 hex>
X-LinkSave-Web: 1
```

The unit delete removes only that unit directory and keeps the other units;
`scope` may be omitted for the battery save or a scope-less state. Both calls
require `X-LinkSave-Web: 1` and cannot be undone; the page asks the operator to
type the game name first. There is deliberately no single-file upload/replace:
that would bypass LinkSave's version, hash and conflict checks.

## Errors

```json
{"ok":false,"error":"not_found","detail":"object not found"}
```

Stable error codes: `bad_path`, `not_found`, `conflict`, `auth`,
`body_too_large`, `io`, `bad_request`, `method_not_allowed`.

LinkSave maps `401/403` to `auth`, `404/410` to a missing object, `408` to
`timeout`, and other failures to `server`.

## Conformance

The Go tests in `internal/httpapi` cover health/auth, object lifecycle,
stat/list, move conflict, delete and traversal rejection. The Rust adapter tests
in `src/http_backend.rs` use the same JSON shapes; the end-to-end script in
`tests/e2e.sh` exercises a real `linksave` binary against this server.
