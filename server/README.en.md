# linksave-server

[中文](README.md) | [English](README.en.md)

`linksave-server` is the optional **HTTP backend** for LinkSave. It is a thin,
self-contained Go object server; LinkSave remains responsible for the V2 cloud
layout, version arbitration, caching and conflict handling.

It also ships a built-in **web console** (`http://host:port/`) for browsing,
downloading, uploading/replacing and deleting cloud saves. With
`-libraries libraries.json` it can also act as a WebDAV management client for
multiple WebDAV clouds. The local HTTP library is always present. HTML/CSS/JS
are embedded into the binary with
`//go:embed`, and queries use a runtime-generated pure-Go SQLite index, so
deployment is still a single executable with no runtime asset directory.

It is **not** a WebDAV server and it does not replace a WebDAV provider for
existing deployments. The default LinkSave backend remains `kind = "webdav"`;
the console's WebDAV support is a management client and does not change the
client sync path.

## API

- API version: `v1` (independent of LinkSave's CLI `protocol: 1`)
- Base URL: `http://host:port/v1`
- Authentication: HTTP Basic when `-username` is configured, session login with `-users-db`, or loopback-only anonymous when neither is set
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
| GET | `/` | embedded web console |
| GET | `/v1/web/session` | current session / authentication mode |
| POST | `/v1/web/login` | browser login (username/password, session cookie) |
| POST | `/v1/web/logout` | destroy the browser session |
| GET | `/v1/web/libraries` | libraries visible to the current user, with stats/status |
| GET | `/v1/web/libraries/{id}/overview` | counters, platforms and recent updates for one library |
| GET | `/v1/web/libraries/{id}/sync` | list sync targets and source saves (existing target units marked) |
| POST | `/v1/web/libraries/{id}/sync` | copy/overwrite selected saves; overwritten target units move to trash first |
| GET | `/v1/web/libraries/{id}/games` | game/unit list for one library |
| GET | `/v1/web/libraries/{id}/game?platform=&sha=` | one game with raw `meta.json` |
| GET | `/v1/web/libraries/{id}/download?path=...` | download one object as an attachment |
| GET | `/v1/web/libraries/{id}/preview?path=...` | inline save-state thumbnail (png/jpeg/webp/gif) |
| POST | `/v1/web/libraries/{id}/sav?platform=&sha=` | upload/replace a battery save (raw `.sav`) |
| POST | `/v1/web/libraries/{id}/state?platform=&sha=&scope=&template=` | upload/replace a save state (`.state` or ring zip) |
| GET | `/v1/web/libraries/{id}/trash` | list trash entries |
| GET | `/v1/web/libraries/{id}/trash/download?name=` | download a trash entry as a zip |
| DELETE | `/v1/web/libraries/{id}/trash?name=` | permanently purge a trash entry (requires `X-LinkSave-Web: 1`) |
| DELETE | `/v1/web/libraries/{id}/unit?platform=&sha=&unit=&scope=` | move one save unit to trash (requires `X-LinkSave-Web: 1`) |
| DELETE | `/v1/web/libraries/{id}/game?platform=&sha=` | move one whole game to trash (requires `X-LinkSave-Web: 1`) |
| GET | `/v1/web/users` | list users (admin only) |
| POST | `/v1/web/users` | create a normal user with an automatic local library (admin only) |
| PATCH | `/v1/web/users/{username}` | reset password / enable / disable (admin only) |
| GET | `/v1/web/webdav` | list WebDAV configs without passwords (admin only) |
| POST | `/v1/web/webdav` | add a WebDAV connection (admin only) |
| PATCH | `/v1/web/webdav/{id}` | edit a WebDAV connection (admin only) |
| POST | `/v1/web/webdav/{id}/test` | test a connection by probing the remote root (admin only) |
| DELETE | `/v1/web/webdav/{id}` | delete config only; remote data is untouched (admin only) |

v0.0.7 endpoints such as `/v1/web/games` remain compatibility aliases and accept
`backend=<id>`; without it they use `local`. Writes require
`X-LinkSave-Web: 1`.

`path` is slash-separated, relative to the server `-root`, and must not contain
absolute paths, `..`, empty segments or control characters.

## Web console

Open `http://127.0.0.1:8788/` (or the actual `-listen` address):

- **Libraries**: an overview of the local HTTP library and every WebDAV library, with status, read-only state, games/units/files and storage usage; enter one library to manage it. **Sync saves** on a library card copies selected saves to another accessible library; identical content is skipped and differing content can be selected for overwrite.
- **Saves**: filter by platform, search by game name or SHA; inspect each game's `state`/`sav`/extra units with versions, devices, timestamps and file lists; preview thumbnails when present; download individual files; upload/replace battery saves and save states; add a missing `sav` or a state from an existing state-lane template; delete one save unit or a whole game after typing its name to confirm. Deletes move to the trash.
- **Trash**: per-library web deletes move to that library's hidden `.linksave-trash/` directory, which LinkSave ignores; entries can be downloaded or permanently purged there.
- **Files**: read-only browse of the local HTTP library tree with per-file downloads.
- **WebDAV** (admin only): add/edit/delete WebDAV connections; changes persist on the server.
- **Users** (admin only, multi-user mode): create/disable users, reset passwords, inspect their local libraries.
- **About**: server version, storage root, authentication state and API list.

### WebDAV libraries

Pass `-libraries libraries.json` to let the console manage one or more WebDAV
libraries in addition to the local HTTP library. The JSON file is
administrator-owned:

```json
{
  "libraries": [
    {
      "id": "nextcloud",
      "name": "Nextcloud",
      "kind": "webdav",
      "url": "https://cloud.example.com/remote.php/dav/files/user/linksave",
      "username": "user",
      "password_env": "LINKSAVE_WEBDAV_NEXTCLOUD_PASSWORD",
      "read_only": false,
      "index": "",
      "timeout_seconds": 30
    }
  ]
}
```

- The local HTTP library is automatic and always present; it uses `-root`.
- The admin **WebDAV** page can add/edit/delete connections without editing JSON
  or restarting. Each connection card has a **Test** button that probes only the
  remote root, not the whole library. Changes are written back to the `-libraries`
  file; when omitted, the default is `<users-db dir>/linksave-server-libraries.json`
  (without a users DB, next to the `-root` parent). UI-entered passwords stay in
  that server-side file, are never returned by the API, and the file should be
  restricted to the service account (0600). Deleting a connection removes config
  only.
- `-backends backends.json` remains a compatibility alias. New deployments
  should use `-libraries`; a `backends` array is also accepted.
- `url` is the WebDAV collection containing `layout.json`; the server stays
  inside that collection and rejects `..`, absolute paths and control
  characters.
- `password_env` is preferred for file-provided entries; UI-created entries use
  the server-side `password` field. WebDAV credentials never reach the browser.
- Each library gets its own SQLite index (`linksave-server-<id>.sqlite` next to
  the main index by default) and its own trash. `read_only: true` hides and
  rejects all writes.
- The console uses a library overview plus per-library pages; there is no global
  backend switch. The HTTP API v1 (`/v1/objects`) always operates on the local
  `-root`.
- **Sync saves** on a library card validates the source file set, sizes and
  actual payload SHA-256, stages the replacement in the target library's hidden
  transaction area, and verifies the target copy before switching. Only after
  every check passes is the old target unit moved into `.linksave-trash/`.
  Interrupting or failing any step leaves the old version directly readable.
  Identical files are skipped; differing files show target version/update
  time/diffs. The target must have a `layout.json` and must not be read-only.
- Sync options return each unit's `source_revision`, `target_revision`,
  `target_version`, `target_updated_at`, `identical`, `different` and `diffs`.
  Every POST item must carry the previewed `source_revision` and
  `target_revision` (empty string when the target is absent) plus an explicit
  `"overwrite": true` to replace different content. If either side changed
  before confirmation, the request returns `409 stale_confirmation` without
  writing or moving anything. Any failed item yields HTTP `207`, top-level
  `ok=false` and per-item `failed` details.
- Uploads are limited to LinkSave saves: `.sav` for battery saves, `.state` or
  a linkSlot ring zip (`resume.state` plus timestamped `.state`/`.png`) for save
  states. The server validates schema/paths and regenerates `meta.json` with a
  new version and hashes; it is not a generic WebDAV file uploader.
- Deletes/replacements move the old unit to the hidden trash. This is not a
  tombstone: a device that still has a local save may push it back on its next
  sync.
- Each unit in game details has a **History & recovery** dialog: list immutable
  snapshots, pin/unpin versions, restore a historical version or a verified
  cloud conflict backup as a new version, and prune unpinned snapshots while
  keeping the latest verified version. Save-state snapshots whose core/state
  format is incompatible with the current unit are marked and cannot be restored.
- For disaster recovery, `GET /v1/web/libraries/{id}/export` produces a ZIP of
  active saves, history snapshots, cloud conflict backups and layout;
  `POST .../import` restores it into an empty library (1 GiB limit, verifies
  every unit and rolls back on failure). Trash and transaction/temp directories
  are excluded; keep exported archives on a different disk or account.

### S3-compatible libraries (`kind: "s3"`)

The console can also manage S3-compatible object storage (AWS S3, Cloudflare
R2, Backblaze B2 S3 API, MinIO, S3-compatible OSS/COS/OBS) as game-save
libraries. Admins add/edit/delete/test connections on the **S3** page or
pre-configure them in `-libraries libraries.json`:

```json
{
  "libraries": [
    {
      "id": "r2",
      "name": "Cloudflare R2",
      "kind": "s3",
      "endpoint": "https://<account>.r2.cloudflarestorage.com",
      "region": "auto",
      "bucket": "linksave-saves",
      "prefix": "/linksave",
      "access_key": "your-access-key-id",
      "secret_key_env": "LINKSAVE_R2_SECRET",
      "path_style": "auto",
      "read_only": false,
      "index": "",
      "timeout_seconds": 30
    }
  ]
}
```

- `endpoint` is scheme + host[:port] only (no path/query/fragment); `region` is
  required (`auto` for R2, the real region for AWS/B2, usually `us-east-1` for
  MinIO); `path_style` is `auto` (default), `on` (force path-style) or `off`
  (force virtual-hosted-style). `prefix` is the key prefix holding `layout.json`
  (empty = bucket root) and matches the LinkSave CLI's `remote_root`; CLI and
  server must use the same bucket and prefix to share saves.
- Secret resolution: the environment variable named by `secret_key_env` wins
  over `secret_key`; one of them must be non-empty. Secrets entered in the web
  form are written to the managed `libraries.json` (0600) and never returned to
  the browser; leave the secret blank while editing to keep the stored one.
- S3 libraries are administrator-only like WebDAV libraries; normal users keep
  seeing only their own local library. `/v1/objects` (HTTP API v1) still only
  operates on local `-root`; the CLI talks to S3 directly with `kind = "s3"`.
- Admin API (admin session + `X-LinkSave-Web: 1`): `GET/POST /v1/web/s3`,
  `PATCH/DELETE /v1/web/s3/{id}`, `POST /v1/web/s3/{id}/test` (HeadBucket probe
  only, no full scan). Deleting a connection never deletes bucket objects.
- S3 has no real directories or atomic rename: directories use trailing-slash
  zero-byte marker objects (filtered from listings); `Move`/`MoveTree` are
  CopyObject + DeleteObject with idempotent retries; `RemoveTree` deletes the
  prefix recursively (falling back to per-key DELETE when batch DeleteObjects is
  unsupported). Trash remains the application-level `.linksave-trash/` prefix.
- Overview, browsing, preview/download, `.sav`/`.state` upload/replace,
  trash/restore and library-to-library sync all work through the same
  `WebBackend` interface. `read_only: true` rejects writes. Single PUT/GET per
  object (no multipart upload) is a documented limit.

### Multi-user mode

Set `-users-db users.sqlite` (or `LINKSAVE_SERVER_USERS_DB`) to enable:

- browser session login for the web console; LinkSave CLI keeps using Basic;
- the admin sees every normal-user local library, the admin local library,
  all WebDAV libraries and all S3 libraries;
- a normal user sees only their own local HTTP library, including
  `/v1/objects`, uploads, deletes and the file browser;
- WebDAV and S3 libraries remain administrator-only;
- the admin manages normal-user libraries through the web console, not through
  cross-user `/v1/objects` calls.

On the first start the users database must be empty; `-username`/`-password`
bootstrap the administrator:

```bash
linksave-server \
  -root /var/lib/linksave-server/admin \
  -users-db /var/lib/linksave-server/users.sqlite \
  -users-root /var/lib/linksave-server/users \
  -username admin -password 'change-me-now'
```

- `-root` and `-users-root` must not overlap; a normal user gets
  `<users-root>/<username>`.
- Passwords use bcrypt; users and sessions live in a durable SQLite database,
  separate from rebuildable indexes.
- Password reset/disable immediately revokes sessions; the admin cannot disable
  their own account.
- Without `-users-db`, the v0.3.4 single-admin/Basic behavior is preserved.

Authentication in the legacy single-admin mode remains Basic: with `-username`
set, both the console and the API require credentials; without it anonymous
access is allowed only on loopback. Non-loopback listeners require
authentication unless `-allow-anonymous` is explicitly supplied. Delete requests
must carry `X-LinkSave-Web: 1` (the page sends it automatically) so a cross-site
request cannot delete saves through cached credentials. Deletes are
irreversible; keep a backup.

> The server listens on `127.0.0.1:8788` by default. For LAN/container access,
> pass `-listen 0.0.0.0:8788` together with `-username`/`-password` or
> `-users-db`; otherwise startup is refused. Anonymous non-loopback service
> requires the explicit `-allow-anonymous` (or
> `LINKSAVE_SERVER_ALLOW_ANONYMOUS=true`) switch and logs a warning.

The LinkSave client's `remote_root` (for example `/linksave`) is a client-side
namespace: the server looks for `layout.json` in `-root`, one level down, then
two levels down to locate the cloud root automatically. Keep one LinkSave cloud
per server `-root`; when several are found the lexically first one is used and a
warning is shown.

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

The example explicitly uses `-listen 127.0.0.1:8788` for local-only access. When
`-listen` is omitted the default is also `127.0.0.1:8788`; a non-loopback
listener requires credentials (or an explicit anonymous opt-in).

Flags / environment:

| Flag | Environment | Default |
|---|---|---|
| `-listen` | `LINKSAVE_SERVER_LISTEN` | `127.0.0.1:8788` |
| `-root` | `LINKSAVE_SERVER_ROOT` | `./linksave-data` |
| `-username` | `LINKSAVE_SERVER_USERNAME` | empty (loopback-only anonymous unless explicitly allowed) |
| `-password` | `LINKSAVE_SERVER_PASSWORD` | empty |
| `-max-body` | `LINKSAVE_SERVER_MAX_BODY` | `67108864` (64 MiB) |
| `-tls-cert` | `LINKSAVE_SERVER_CERT` | empty |
| `-tls-key` | `LINKSAVE_SERVER_KEY` | empty |
| `-index` | `LINKSAVE_SERVER_INDEX` | `linksave-server.sqlite` next to the executable; `off` disables |
| `-libraries` | `LINKSAVE_SERVER_LIBRARIES` | empty; WebDAV libraries JSON |
| `-backends` | `LINKSAVE_SERVER_BACKENDS` | empty; compatibility alias for `-libraries` |
| `-users-db` | `LINKSAVE_SERVER_USERS_DB` | empty; enables multi-user web login |
| `-users-root` | `LINKSAVE_SERVER_USERS_ROOT` | empty; defaults to `<users-db dir>/users` |
| `-allow-anonymous` | `LINKSAVE_SERVER_ALLOW_ANONYMOUS` | `false`; explicit anonymous read/write on non-loopback listens |

`-tls-cert` and `-tls-key` must be supplied together. For a LAN or public
deployment, put the server behind a TLS terminator or use these flags and
configure LinkSave's `ca_cert` if the CA is private.

## Docker image (GHCR)

The server is published as the multi-architecture image
`ghcr.io/luguiyi/linksave-server` (`linux/amd64` and `linux/arm64`), suitable
for Docker-capable NAS systems and VPS hosts; fnOS can keep using the `.fpk`.
The image includes the web console and CA certificates, with no external asset
directory to mount.

Image tags follow `server/build/version.txt`:

- `X.Y.Z`: full version (for example `0.3.10`); pin it in production. The
  `version` reported by `/v1/health` matches it.
- `X.Y`: latest patch on the same minor line.
- `latest`: the most recently published server version.

Run it directly:

```bash
docker run -d --name linksave-server --restart unless-stopped \
  -p 8788:8788 \
  -v linksave-data:/data \
  -e LINKSAVE_SERVER_USERNAME=admin \
  -e LINKSAVE_SERVER_PASSWORD='change-me-now' \
  ghcr.io/luguiyi/linksave-server:latest
```

Or with Compose:

```yaml
services:
  linksave-server:
    image: ghcr.io/luguiyi/linksave-server:latest
    container_name: linksave-server
    restart: unless-stopped
    ports:
      - "8788:8788"
    volumes:
      - linksave-data:/data
    environment:
      LINKSAVE_SERVER_USERNAME: admin
      LINKSAVE_SERVER_PASSWORD: change-me-now  # use .env or secrets in production

volumes:
  linksave-data:
```

Then open `http://<host>:8788/`.

- The container entrypoint always listens on `0.0.0.0:8788`, so authentication
  is required: use `LINKSAVE_SERVER_USERNAME` / `LINKSAVE_SERVER_PASSWORD` for
  single-admin mode, or add `-e LINKSAVE_SERVER_USERS_DB=/data/users.sqlite`
  for multi-user mode (the first start on an empty database still bootstraps
  the administrator from those variables; per-user roots default to
  `/data/users`). `-e LINKSAVE_SERVER_ALLOW_ANONYMOUS=true` explicitly enables
  anonymous access for controlled networks only. The image ships no default
  credentials.
- `/data` is the only persistent volume you need: the storage root is
  `/data/root`, the SQLite index is `/data/linksave-server.sqlite`, and WebDAV/S3
  libraries added in the console are saved to
  `/data/linksave-server-libraries.json`. All of them stay in the volume in
  both single-admin and multi-user mode. `LINKSAVE_SERVER_LIBRARIES` can point
  at an existing libraries file instead.
- The container runs as UID `10001` (`linksave`); when bind-mounting a host
  directory to `/data`, make it writable by that UID. Put the container behind
  an HTTPS reverse proxy for public deployments.

[`.github/workflows/release-server-image.yml`](../.github/workflows/release-server-image.yml)
publishes the image. It runs only when a `server-vX.Y.Z` tag is pushed (it must
match `build/version.txt`) or `workflow_dispatch` is started manually; regular
PR/CI runs only verify that the image builds. The release job logs in to GHCR
with the built-in `GITHUB_TOKEN`, needs no extra secrets, builds and pushes the
`X.Y.Z`, `X.Y` and `latest` tags with Buildx, and records the source,
revision and version as OCI labels. A package is private after its first push:
the maintainer must change the visibility of `linksave-server` to **Public** in
the GitHub package settings before anonymous `docker pull` and repo Packages
links work.

## SQLite index

The web console and `/v1/web/*` queries use a runtime-generated SQLite index
(`modernc.org/sqlite`, **pure Go, no CGO**):

- By default the database is `linksave-server.sqlite` **next to the server
  executable**. The file and schema are created at startup, and the data is
  built on the first web query.
- `-index FILE` / `LINKSAVE_SERVER_INDEX` changes the path; `-index off`
  disables the index and makes the console scan the filesystem instead.
- The index is a **derived cache**: the cloud files remain the only source of
  truth. Deleting the database is safe and the next query rebuilds it.
- Server writes (`PUT`, `DELETE`, `MKCOL`, `MOVE`, unit/whole-game delete) mark the
  index dirty; the next query rebuilds it. External filesystem edits are picked
  up after roughly 30 seconds.
- If the executable directory is read-only (for example a systemd install in
  `/usr/local/bin`), point `-index` at a writable directory. The systemd and
  Docker examples in this repository already do that.
- Index files found inside `-root` are hidden from the object API and file
  browser. They are safe to exclude from backups; they can always be rebuilt.
  A custom `-index` placed inside `-root` should use the default file name or
  live outside the root, otherwise it is not hidden.

## fnOS (Feiniu) package

`build/fnos/` follows SaveContinue's fnOS packaging and produces one `.fpk`
containing both architectures:

```bash
# Windows
build\fnos\build-fnos.bat

# Linux / macOS / Git Bash
sh build/fnos/build-fnos.sh
```

The output is `dist/fnos/linksave.fpk`. It contains
`linksave-server-amd64` and `linksave-server-arm64`; `cmd/main` picks one with
`uname -m` at startup. The object store, SQLite index, logs and generated
`server.env` live in fnOS's persistent `TRIM_PKGVAR`, so upgrades keep them.
The first start generates an `admin` password and writes it to
`credentials.txt`.

Starting with 0.3.7, a **fresh installation** writes `users.sqlite` / `users/`
and enables multi-user mode by default; the Users page is available, but only
the admin is created initially. Upgrades that already have `server.env` are not
migrated automatically and keep single-admin/HTTP Basic until the operator adds
`LINKSAVE_SERVER_USERS_DB` / `LINKSAVE_SERVER_USERS_ROOT` and restarts.

Packaging needs `fnpack` (a Windows build is vendored as
`build/fnos/fnpack-*`). See [build/fnos/README.md](build/fnos/README.md) for
details.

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
- Path traversal is rejected; symlinks used as the object itself are not followed. Do not place symlinks that escape the root inside `-root` (parent directories are an operator responsibility).
- Writes use a temp file + rename in the same directory (atomic replace on
  Unix; Windows has a small window when replacing an existing target).
- `move` is atomic on one filesystem; an optional `overwrite` replaces the
  destination.
- Multi-user mode has two roles: the admin manages every library; a normal user
  can only access their own local library. WebDAV and S3 libraries are admin-only.
  There is no per-library sharing ACL.
- LinkSave still enforces its own app layout, conflict detection and backups;
  the server only stores bytes.
- The console can delete one save unit or a whole game into a trash; configure
  authentication and do not expose an anonymous console to an untrusted network.
- The console only reads the cloud layout; it never rewrites `layout.json` or
  `meta.json`.

## Documentation

- HTTP API: [docs/HTTP-BACKEND.en.md](docs/HTTP-BACKEND.en.md)
- OpenAPI: [api/openapi.yaml](api/openapi.yaml)
- Chinese README: [README.md](README.md)

## Versioning

The server binary has its own `Version` (`internal/httpapi.Version`, currently
`0.3.10`) and its own release cadence. It does **not** change LinkSave's CLI
`protocol` or the V2 cloud layout.
