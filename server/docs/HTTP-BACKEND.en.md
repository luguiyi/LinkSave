# LinkSave HTTP Backend API v1

[中文](HTTP-BACKEND.md) | [English](HTTP-BACKEND.en.md)

This document is the public contract for `kind = "http"` in LinkSave. The
server implementation lives in this directory; LinkSave only consumes the API.

## Positioning

- LinkSave CLI protocol stays `protocol: 1`.
- Cloud layout stays `layout: 2`; `meta.json` schema stays 2.
- HTTP API version is **`v1`**, independent of the CLI protocol.
- WebDAV remains the default backend. HTTP is opt-in via `[[storage]]`; S3-compatible object storage is another optional backend (`kind = "s3"`, see [docs/CONFIG.md](../../docs/CONFIG.md) section 3.1).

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
{"ok":true,"service":"linksave-server","api":1,"version":"0.3.8"}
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
It shows the local HTTP library and every configured WebDAV library in one
storage-library overview. With `-libraries libraries.json` it manages one or
more WebDAV libraries; the local `-root` library is always present.

Console queries use SQLite indexes (`modernc.org/sqlite`, pure Go). The local
index lives next to the server executable by default; use `-index` to move it
or `-index off` to disable it. WebDAV libraries default to
`linksave-server-<id>.sqlite` next to it; a library may override `index` in the
JSON. The indexes are derived and rebuild automatically.

| Method | Path | Purpose |
|---|---|---|
| GET | `/v1/web/session` | current session/auth mode (public) |
| POST | `/v1/web/login` | username/password login, sets a session cookie (public) |
| POST | `/v1/web/logout` | destroy the browser session |
| GET | `/v1/web/libraries` | libraries visible to the current user, with stats/status |
| GET | `/v1/web/libraries/{id}/overview` | counters, platform breakdown, recent updates, server info |
| GET | `/v1/web/libraries/{id}/sync` | sync targets, source saves and target-conflict flags |
| POST | `/v1/web/libraries/{id}/sync` | copy/overwrite selected saves; overwritten target units go to trash first |
| GET | `/v1/web/libraries/{id}/games` | games grouped by platform + ROM SHA-256 |
| GET | `/v1/web/libraries/{id}/game?platform=GBA&sha=...` | one game; units include raw `meta.json` |
| GET | `/v1/web/libraries/{id}/download?path=...` | download one file as an attachment |
| GET | `/v1/web/libraries/{id}/preview?path=...` | inline image preview (png/jpeg/webp/gif) |
| POST | `/v1/web/libraries/{id}/sav?platform=GBA&sha=...` | upload/replace a battery save (raw `.sav`) |
| POST | `/v1/web/libraries/{id}/state?platform=GBA&sha=...&scope=...` | upload/replace a state (`.state` or ring zip) |
| GET | `/v1/web/libraries/{id}/trash` | list trash entries |
| GET | `/v1/web/libraries/{id}/trash/download?name=...` | download a trash entry as a zip |
| DELETE | `/v1/web/libraries/{id}/trash?name=...` | permanently purge a trash entry |
| DELETE | `/v1/web/libraries/{id}/unit?platform=GBA&sha=...&unit=state&scope=...` | move a unit to trash |
| DELETE | `/v1/web/libraries/{id}/game?platform=GBA&sha=...` | move a whole game to trash |
| GET | `/v1/web/users` | list users (admin) |
| POST | `/v1/web/users` | create a normal user with a local library (admin) |
| PATCH | `/v1/web/users/{username}` | reset password/enable/disable (admin) |
| GET | `/v1/web/webdav` | list WebDAV configs without passwords (admin) |
| POST | `/v1/web/webdav` | add a WebDAV connection (admin) |
| PATCH | `/v1/web/webdav/{id}` | edit a WebDAV connection (admin) |
| POST | `/v1/web/webdav/{id}/test` | test a connection: PROPFIND on the remote root only (admin) |
| DELETE | `/v1/web/webdav/{id}` | delete config only; remote data is untouched (admin) |
| GET | `/v1/web/s3` | list S3 configs without `secret_key` (admin) |
| POST | `/v1/web/s3` | add and persist an S3-compatible library connection (admin) |
| PATCH | `/v1/web/s3/{id}` | edit an S3 connection; blank `secret_key` keeps the stored one (admin) |
| POST | `/v1/web/s3/{id}/test` | lightweight HeadBucket probe only, no full scan (admin) |
| DELETE | `/v1/web/s3/{id}` | delete config only; bucket data is untouched (admin) |

The v0.0.7 `/v1/web/overview`, `/v1/web/games`, etc. endpoints remain
compatibility aliases and accept `backend=<id>`; `local` is the default.
Writes require `X-LinkSave-Web: 1`; a read-only library returns
`403 read_only`.

With `-users-db`, the console uses session cookies while the CLI keeps Basic:
the admin sees every user local library and WebDAV; a normal user sees only their
own local library. `/v1/objects` is bound to the authenticated user's library
(admin: `-root`), and a browser session may only use GET/HEAD there. Users,
password hashes and sessions live in a durable SQLite file, separate from the
rebuildable indexes.

The admin can also manage S3-compatible library connections on the **S3** page
(see the S3 section of [server/README.en.md](../README.en.md)); S3 and WebDAV
connections share the same `-libraries` file, and editing one kind never drops
the other. S3 libraries are admin-only like WebDAV libraries; `/v1/objects`
still operates on local `-root` only and never proxies S3.

The admin can also add/edit/delete WebDAV connections on the WebDAV page. The
server writes them back to the `-libraries` file (or, when omitted, to
`<users-db dir>/linksave-server-libraries.json`; without a users DB, next to the
`-root` parent). Passwords entered in the UI are stored in that server-side file
and are never returned by the API; restrict the file to the service account
(0600). Deleting a connection removes config only, not remote saves.

Uploads are restricted to LinkSave files:

- `.sav` for battery saves; the game must already exist, and a missing `sav`
  unit is created.
- `.state` or a linkSlot ring zip (must contain `resume.state`; timestamped
  `.state`/`.png` pairs) for save states; the target state unit must exist.
- Creating a missing state unit requires `template=<existing state unit path>`;
  the server copies `core`, `state_format` and `ring.max` and never invents a
  new state lane.
- The server recomputes file hashes and `aggregate_hash`, increments `version`
  and writes `meta.json` last. Old units/versions move to the hidden
  `.linksave-trash/` directory at the backend root.
- Trash never participates in LinkSave sync, but deletion is not a tombstone:
  a device that still has a local save may push it back.

## Errors

```json
{"ok":false,"error":"not_found","detail":"object not found"}
```

Stable error codes: `bad_path`, `not_found`, `library_not_found`, `conflict`, `auth`,
`body_too_large`, `io`, `bad_request`, `method_not_allowed`.

LinkSave maps `401/403` to `auth`, `404/410` to a missing object, `408` to
`timeout`, and other failures to `server`.

## Conformance

The Go tests in `internal/httpapi` cover health/auth, object lifecycle,
stat/list, move conflict, delete and traversal rejection. The Rust adapter tests
in `src/http_backend.rs` use the same JSON shapes; the end-to-end script in
`tests/e2e.sh` exercises a real `linksave` binary against this server.
