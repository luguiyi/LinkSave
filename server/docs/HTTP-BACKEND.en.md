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

HTTP Basic (or user-database authentication when `-users-db` is configured).
The default listen address is `127.0.0.1:8788`. An unauthenticated non-loopback
listener is refused unless `-allow-anonymous` (or
`LINKSAVE_SERVER_ALLOW_ANONYMOUS=true`) is explicitly enabled. LinkSave sends
the configured `username`/`password`; it never logs credentials.

## Endpoints

### `GET /v1/health`

Returns `200` and:

```json
{"ok":true,"service":"linksave-server","api":1,"version":"0.3.10"}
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

**Active unit protection**: a direct PUT that would replace a payload file or
`meta.json` inside a unit whose manifest already exists returns
`409 use_atomic_move`. The LinkSave client keeps its original wire protocol:
PUT `<name>.linksave-tmp.<token>` and then MOVE to the target name. The server
keeps those temporary objects in hidden staging. Payload MOVEs do not modify
the active unit; only the MOVE of `meta.json` validates and publishes the whole
unit. An interrupted upload leaves the old version readable. If two clients
start from the same old version, the second manifest commit returns
`409 stale_base` without damaging the first client's data and manifest.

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
LinkSave's upload temp-file commit. A MOVE from `.linksave-tmp.<token>` uses
the atomic unit staging protocol above. If the recorded base changed, the
server returns `409 stale_base`; a client must not fall back to overwriting the
active manifest directly. Other moves keep the ordinary semantics.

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
| GET | `/v1/web/libraries/{id}/sync` | sync targets, source saves, conflict flags and `source_revision`/`target_revision` |
| POST | `/v1/web/libraries/{id}/sync` | verify and stage selected saves; items must carry preview revisions; stale confirmations return `409 stale_confirmation`, failed items return `207`/`ok=false` |
| GET | `/v1/web/libraries/{id}/games` | games grouped by platform + ROM SHA-256 |
| GET | `/v1/web/libraries/{id}/game?platform=GBA&sha=...` | one game; units include raw `meta.json` |
| GET | `/v1/web/libraries/{id}/download?path=...` | download one file as an attachment |
| GET | `/v1/web/libraries/{id}/preview?path=...` | inline image preview (png/jpeg/webp/gif) |
| POST | `/v1/web/libraries/{id}/sav?platform=GBA&sha=...` | upload/replace a battery save (raw `.sav`) |
| POST | `/v1/web/libraries/{id}/state?platform=GBA&sha=...&scope=...` | upload/replace a state (`.state` or ring zip) |
| GET | `/v1/web/libraries/{id}/trash` | list trash entries |
| GET | `/v1/web/libraries/{id}/trash/download?name=...` | download a trash entry as a zip |
| POST | `/v1/web/libraries/{id}/trash/restore` | verify a trash backup and restore it as a new version (or move a deleted game back when absent) |
| DELETE | `/v1/web/libraries/{id}/trash?name=...` | permanently purge a trash entry |
| GET | `/v1/web/libraries/{id}/history?platform=...&sha=...&unit=...&scope=...` | list immutable history snapshots for one unit |
| POST | `/v1/web/libraries/{id}/history/restore` | publish a history snapshot as a new version, preserving the current version and checking target revision |
| POST | `/v1/web/libraries/{id}/history/pin` | pin or unpin a history snapshot; pinned snapshots are never pruned |
| POST | `/v1/web/libraries/{id}/history/prune` | prune by `keep_last`, `max_age_days` and `max_bytes`, with `dry_run`; pinned snapshots and the newest verified copy are always protected |
| GET | `/v1/web/libraries/{id}/verify` | recompute hashes/manifests from actual bytes for active units and history snapshots, returning health and issues without modifying data |
| GET | `/v1/web/libraries/{id}/conflicts` | list `.conflict.*` cloud conflict backups kept inside active units with completeness/recoverability |
| POST | `/v1/web/libraries/{id}/conflicts/restore` | publish a complete, byte-verified conflict backup as a new current version while preserving the pre-restore version |
| GET | `/v1/web/libraries/{id}/export` | export active saves, history snapshots, conflict backups and layout as a ZIP (excluding trash and transaction/temp/audit directories) |
| POST | `/v1/web/libraries/{id}/import` | import that archive into an empty library (1 GiB limit); verifies every active unit and history snapshot after writing and rolls back on failure; never overwrites existing games |
| GET | `/v1/web/libraries/{id}/audit?limit=...` | read recent write-operation audit events (default 100, max 1000, newest first; no credentials) |
| POST | `/v1/web/libraries/{id}/local-conflicts/inspect` | upload a `.tar` recovery pack produced by CLI `conflicts export`; verifies format, paths, file sizes and SHA-256 and returns entry metadata without writing data |
| POST | `/v1/web/libraries/{id}/local-conflicts/restore?entry_id=&platform=&sha=&unit=&scope=&expected_target_revision=` | re-verify the pack and publish the selected local conflict copy as a new version using the existing cloud meta as template; keeps the old current version and hidden history dirs; the target unit must exist and stale revisions return `409 stale_confirmation` |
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
- The server recomputes file hashes and `aggregate_hash`, writes and verifies
  the complete unit in hidden staging, then switches the active unit through a
  journaled transaction. `version` is incremented and old units/versions move
  to the hidden `.linksave-trash/` directory. A failure or interruption leaves
  the old unit directly readable.
- Before each successful server-side replacement the old complete unit is also
  stored as an immutable snapshot under `.linksave-server/history/`.
  `/history/restore` publishes selected historical content as a new target
  version, keeps the pre-restore version, and undo is another new version.
- Every history entry reports `compatibility` (`compatible`/`incompatible`/
  `unknown`) by comparing the snapshot's `core`/`state_format` with the current
  unit; restore enforces the same check. Save states and battery saves remain
  independent units and are not promised as paired snapshots.
- Cross-library imports allocate `target current version + 1` (or 1 for a new
  target) instead of copying the source version number, and record source
  library/version/meta digest/import time in `meta.json`'s `imported_from`.
- Trash records carry game/platform/ROM/unit/scope/version/device/file/byte/
  reason/digest metadata. `/trash/restore` verifies stored bytes first, restores
  a unit as a new version when the target exists, and restores a whole game
  only when that game is currently absent.
- Trash never participates in LinkSave sync, but deletion is not a tombstone:
  a device that still has a local save may push it back.

## Errors

```json
{"ok":false,"error":"not_found","detail":"object not found"}
```

Stable error codes: `bad_path`, `not_found`, `library_not_found`, `conflict`, `auth`,
`body_too_large`, `io`, `bad_request`, `method_not_allowed`, plus
`stale_confirmation`, `stale_base`, `use_atomic_move` and `integrity_mismatch`.

LinkSave maps `401/403` to `auth`, `404/410` to a missing object, `408` to
`timeout`, and other failures to `server`.

## Conformance

The Go tests in `internal/httpapi` cover health/auth, object lifecycle,
stat/list, move conflict, delete and traversal rejection. The Rust adapter tests
in `src/http_backend.rs` use the same JSON shapes; the end-to-end script in
`tests/e2e.sh` exercises a real `linksave` binary against this server.
