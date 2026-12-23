# LinkSave

[中文](README.md) | [English](README.en.md)

[![CI](https://github.com/luguiyi/LinkSave/actions/workflows/ci.yml/badge.svg)](https://github.com/luguiyi/LinkSave/actions/workflows/ci.yml)
[![Powered by dsh](https://img.shields.io/badge/powered_by-dsh-4D6BFE?style=flat-square&logo=deepseek&logoColor=white)](https://github.com/deepseek-ai/deepseek-harness)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Rust 1.96+](https://img.shields.io/badge/Rust-1.96%2B-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Go 1.22+](https://img.shields.io/badge/Go-1.22%2B-00ADD8?logo=go&logoColor=white)](https://go.dev/)
[![CLI v0.0.10](https://img.shields.io/badge/CLI-v0.0.10-4D6BFE)](https://github.com/luguiyi/LinkSave/releases)
[![server v0.3.10](https://img.shields.io/badge/server-v0.3.10-00ADD8)](https://github.com/luguiyi/LinkSave/releases)

LinkSave is a **frontend-agnostic save-sync CLI**. It keeps a game's save files in sync, in both directions, between a local directory and a remote, with version arbitration. The remote is WebDAV by default; an optional HTTP backend (`linksave-server`), S3-compatible object storage (`kind = "s3"`), and LAN Sync (`kind = "lan"`, no extra server, two devices on the same Wi-Fi/hotspot, requires the `lan-sync` feature) are also available. When local and remote have both changed, the conflict is handed back to the caller instead of being guessed.

The project started as the cloud-save CLI inside linkSlot, but it is no longer tied to that frontend. Platforms, cores, save layouts, local roots, and cloud naming are all described by a **profile**. The default is the neutral `generic` profile and the `linksave` private namespace; a linkSlot card simply selects `linkslot` explicitly.

- Quick start: [docs/QUICKSTART.md](docs/QUICKSTART.md)
- Machine interface: [docs/PROTOCOL.md](docs/PROTOCOL.md)
- Configuration: [docs/CONFIG.md](docs/CONFIG.md)
- Recovery, disaster backup and compatibility matrix: [docs/RECOVERY.md](docs/RECOVERY.md)
- Downloads: <https://github.com/luguiyi/LinkSave/releases>

> The linked protocol, configuration, and quick-start documents are currently written in Chinese.

## Version lines

The CLI and `linksave-server` are two independent version lines in one repository,
separated by tags and releases:

- **CLI**: `v0.0.x`; see `linksave version --json`. It only bumps when CLI behavior changes.
- **server**: `linksave-server 0.3.x`; patch-only. Server-only releases use the
  `server-v0.3.x` tag and report their version at `/v1/health`.
- A server update does **not** require a CLI upgrade. Compatibility is defined by
  `protocol`, cloud `layout` and `meta.json` schema, not by matching version numbers.
- CLI releases keep the Latest badge on `v0.0.x`; server-only releases use
  `server-v0.3.x` and do not consume CLI tags.

## Design

- **Profile-driven**: `platforms`, `cores`, `roots`, and `units` come from a profile. Built-in `generic` and `linkslot` profiles are available, and a `linksave/profile/1` JSON file can be loaded too.
- **Dynamic units**: beyond `state` and `sav`, a profile may declare arbitrary extra units. Single-file units sync as one file; directory units collect files matching `files.match`.
- **Neutral defaults**: `generic` profile, `<root>/linksave` private directory, cloud `app = "linksave"`, and UA `linksave/<version>`. A linkSlot deployment opts back into the legacy layout explicitly.
- **Replaceable storage**: the sync engine talks to the remote through a `Storage` trait. WebDAV is built in, the optional HTTP backend is a separate Go server under `server/`, and S3-compatible object storage (AWS S3, Cloudflare R2, Backblaze B2, MinIO, ...) is supported with `kind = "s3"`; the server web console can also manage S3 libraries as game-save libraries.
- **LAN Sync**: one device runs `linksave lan host` to serve its `<data-dir>/Lan/hub/` (still the standard V2 layout) over temporary LAN HTTPS; other devices run `linksave lan join` once, then use ordinary `sync/status/push/pull/history/restore` commands. Pinned host SPKI TLS, one-time pairing code + SPAKE2, revocable per-device tokens, a single-writer lease, atomic save-unit transactions, and LAN cache scoped by `host_id + hub_id` separately from clouds. `linksave-server` is not involved and needs no changes.
- **Safe transfers**: three-way version arbitration, temp files plus atomic replacement, journaling, pre-overwrite backups, recovery from interrupted pulls, and a per-unit lock.
- **Machine interface**: `--json` emits NDJSON (event stream plus one final `result`), so a frontend never has to parse human-readable text.

## How LinkSave differs from Syncthing

LinkSave and Syncthing can both move files between devices, but they solve different problems and are not interchangeable:

- **LinkSave is a game-save synchronizer.** Through a profile it identifies platforms, ROMs, and save units such as save states (`state`) and battery saves (`sav`), then performs bidirectional sync with version and hash arbitration. When both sides changed, it writes nothing by default and reports a conflict; it also provides history snapshots, restore, and pre-overwrite backups. It is not a general-purpose file synchronizer.
- **Syncthing is a general-purpose folder replicator.** It continuously replicates directories between devices and propagates files with eventual consistency. It does not know which files belong to one save unit or perform save-version arbitration. When the same file is modified concurrently, it preserves a `.sync-conflict-*` copy; these copies are not in LinkSave's history/conflict format, so LinkSave's `history`/`restore` commands do not recognize or automatically handle them.
- **Syncthing is not a LinkSave sync backend.** LinkSave currently supports WebDAV, HTTP (`linksave-server`), and S3-compatible object storage. There is no `kind = "syncthing"`, and LinkSave does not control or invoke Syncthing. Syncthing cannot serve directly as a WebDAV-like remote either: it does not expose the path-based read/write interface LinkSave needs, and its asynchronous per-file replication cannot guarantee that a save unit's `meta.json` and data files are committed together.
- **Using them together.** Keep WebDAV, HTTP, or S3 as the online sync target. If needed, use Syncthing to replicate **exported full-library backups or cold copies** between devices as extra disaster protection. Do not hand emulator save directories or LinkSave's private data directory directly to Syncthing, or conflicts that LinkSave should arbitrate become ordinary file conflicts.

## Quick start

```bash
cargo build --release --features tls-rustls
./target/release/linksave version --json

# Generate a config template (defaults to <root>/linksave/Config/config.toml)
./target/release/linksave config init --root /path/to/sd

# Point it at a WebDAV target
./target/release/linksave config set \
  --url https://dav.example.com/dav \
  --remote-root /linksave \
  --user alice --root /path/to/sd

# Show the resolved unit and local/remote paths
./target/release/linksave resolve \
  --platform GBA --game "Metal Slug" --rom /path/to/run.gba --json

# Bidirectional sync
./target/release/linksave sync \
  --platform GBA --game "Metal Slug" --rom /path/to/run.gba --json
```

For a linkSlot card, add `--profile linkslot --data-dir linkSlot` to the commands above. A profile whose `units.state.scope = "core"` also requires `--emulator`.

Save states are kept in per-identity cloud lanes: pass `--core-build <build-token>` for shared mode (same build syncs directly); without it the CLI uses a private lane per `<profile>` (devices of the same frontend share it by default); use `--caller <ID>` to split or name it explicitly. Battery saves are unaffected; use `--only sav` to sync only the battery save. See [docs/PROTOCOL.md](docs/PROTOCOL.md).

## Units and identity

A sync unit is identified by:

```text
platform + (emulator|scope) + game + full-file SHA-256 of the ROM
```

Save states additionally carry a core-build/caller lane in the cloud path (`--core-build` or a private caller). It only selects the cloud lane; local paths and battery saves are unchanged.

- The ROM is passed with `--rom`. If omitted, LinkSave looks for a unique ROM whose stem matches `--game` under `<root>/<games-root>/<platform>/`.
- If the frontend already has the identity, `--rom-sha256 <64 hex chars>` skips hashing the whole file.
- `state`: emulator state. The default `generic` profile uses a single `<game>.state`; `linkslot` uses a directory ring filtered by `files.match`.
- `sav`: battery save, a single file.
- Extra units: for example `cheats`/`notes`. They may be a single file or a directory filtered by `files.match`; the cloud path is `<platform>/<sha>/<unit>[/<scope>]`.

## Commands

| Command | Purpose |
|---|---|
| `linksave version [--json]` | Version, protocol number, and `features` capability list |
| `linksave resolve … [--json]` | Resolve identity, local paths, and remote paths; no network, no writes |
| `linksave status … [--offline] [--json]` | Read-only local/remote comparison; `--offline` reads only the cache |
| `linksave verify … [--only state\|sav] [--json]` | Download active cloud units and verify every file's actual size and SHA-256 without modifying data |
| `linksave history … [--only state\|sav] [--json]` | List cloud `.linksave-history.*`/`.conflict.*` backups and local `.conflict.*` copies with completeness (local sav and state copies are both restorable) |
| `linksave restore … --snapshot <name> [--only state\|sav] [--json]` | Verify the selected cloud history/conflict backup, save the pre-restore version as history, and publish restored content as a new version; add `--local` to restore a local battery-save file or state conflict directory after backing up the current local unit |
| `linksave conflicts export … --out <pack.tar> [--only state\|sav] [--json]` | Verify and package complete local `.conflict.*` copies into a portable TAR for Web “History & Recovery” upload and restore as a new cloud version |
| `linksave sync … [--json]` | Smart bidirectional sync; exit code 2 on conflict |
| `linksave push` / `pull … [--json]` | One direction; `state` by default, `--only <unit>` selects a unit |
| `linksave config init\|show\|set …` | Create, inspect, or edit configuration |
| `linksave profile show\|validate …` | Show the active profile or validate a profile file |
| `linksave cache query [--json]` | Read the local sync cache (library view) |
| `linksave migrate [--dry-run] [--json]` | Migrate cloud layout 1 → 2 |
| `linksave remote batch` | NDJSON remote I/O for extensions; includes `caps` |
| `linksave lan host [--json]` | LAN sharing host: temporary HTTPS hub endpoint; emits `lan ready/pairing/paired` and one final `result` |
| `linksave lan join --uri …\|--addr … --code … [--json]` | Complete PAKE pairing and write a `kind="lan"` entry |
| `linksave lan devices / revoke / reset` | List/revoke paired devices; `reset --force` clears `Lan/` after the host stops |
| `linksave lan discover [--timeout N] [--json]` | mDNS discovery (P2; currently returns an empty list; manual address + code and pairing URIs always work) |

Common options:

| Option | Purpose |
|---|---|
| `--profile <name\|file>` | Select a profile; defaults to `generic`, also `LINKSAVE_PROFILE` |
| `--storage <id>` | Select a configured sync method; defaults to `active` (WebDAV by default) |
| `--data-dir <dir>` | Private data directory; defaults to `<root>/linksave` |
| `--only <unit>` | Restrict `sync`/`push`/`pull` to one unit |
| `--resolve [unit=]upload\|download` | Force a direction for all units or one unit |
| `--expect state=N,sav=N` | Validate remote versions before committing |
| `--full` | Ignore deltas and transfer the whole unit |
| `--force` | Force `push`/`pull` after backing up the overwritten side |
| `--rom-sha256 <hex>` | Supply the ROM identity directly |
| `--log-file` / `--log-level` | Diagnostic log path and level |
| `--scope <label>` | Slot name when `units.state.scope = "label"` |
| `--core-build <TOKEN>` | Shared save-state mode: core build/version compatibility token |
| `--caller <ID>` | Private save-state mode; defaults to `<profile>`; reuse it to share, override it to split |

Run `linksave --help` for the full list.

## Examples

```bash
# linkSlot card: use the linkslot profile and the legacy private directory
linksave resolve --profile linkslot --data-dir linkSlot \
  --platform GBA --emulator mgba --game "Metal Slug" --rom run.gba --json

# Neutral profile: a state unit without a core dimension (GBA is a built-in platform)
linksave sync --profile generic \
  --platform GBA --game Demo --rom demo.gba --json
```

`resolve --json` lists every unit declared by the active profile:

```json
{"schema":"linksave/v1","protocol":1,"event":"result","action":"resolve","ok":true,
 "data":{"unit":{"platform":"GBA","emulator":"mgba","game":"Metal Slug","rom_sha256":"a06b…"},
         "profile":"linkslot",
         "local":{"state_dir":"…/States/GBA/mgba/Metal Slug","sav_path":"…/Saves/GBA/Metal Slug.sav"},
         "remote":{"game_dir":"GBA/a06b…","state_dir":"GBA/a06b…/state/mgba","sav_dir":"GBA/a06b…/sav"},
         "units":[{"kind":"state","local":"…","remote":"…"},{"kind":"sav","local":"…","remote":"…"}]}}
```

On conflict the exit code is `2`, `result` is `conflict`, and `conflict_units` lists the conflicting units. **Without `--resolve`, LinkSave writes neither the local nor the remote side.**

## Configuration

`config init` generates the current template (`active` plus `[[storage]]`, while the legacy `[webdav]` section remains compatible):

```toml
active = "default"

[[storage]]
id = "default"
name = "Default"
kind = "webdav"
app = "linksave"          # linkSlot deployments use "linkSlot"
url = "https://dav.example.com/dav"
remote_root = "/linksave"
username = "user"
password = ""

[device]
id = ""                   # empty: generated from the device model

[sync]
timeout_secs = 20
retries = 2
keep_remote = false
```

HTTP is an additional storage entry; it reuses the same V2 cloud layout:

```toml
[[storage]]
id = "http"
name = "LinkSave HTTP"
kind = "http"
app = "linksave"
url = "http://127.0.0.1:8788/v1"   # linksave-server API root, including /v1
remote_root = "/linksave"
username = "alice"
password = ""
```

Select it with `linksave sync --storage http ...`; without `--storage`, the
`active` entry is used. See [server/README.en.md](server/README.en.md).

The HTTP backend can also run without compiling it, using the multi-architecture
Docker image on GHCR (`linux/amd64` / `linux/arm64`):

```bash
docker run -d --name linksave-server --restart unless-stopped \
  -p 8788:8788 \
  -v linksave-data:/data \
  -e LINKSAVE_SERVER_USERNAME=admin \
  -e LINKSAVE_SERVER_PASSWORD='change-me-now' \
  ghcr.io/luguiyi/linksave-server:latest
```

See [server/README.en.md](server/README.en.md) for image tags (`X.Y.Z`, `X.Y`,
`latest`), the data volume, multi-user mode and how releases are published.

The server also ships a built-in web console: open `http://127.0.0.1:8788/` to
inspect games/unit versions, preview thumbnails, download saves, upload/replace
battery saves and save states, and delete to a trash that never syncs. With
multiple libraries, a library card can sync selected saves to another library,
skipping saves already present in the target. The admin can also add/edit/delete
WebDAV connections directly on the console's WebDAV page.
The default is single-admin; set `-users-db` to enable multi-user web login and
per-user local libraries. The page assets are embedded into the binary at build time and
queries use a runtime-generated pure-Go SQLite index. For fnOS (Feiniu) NAS deployments,
`server/build/fnos/` builds a `.fpk` containing both x86 and arm binaries.

- The password may come from `LINKSAVE_WEBDAV_PASSWORD` (legacy: `LINKSLOT_WEBDAV_PASSWORD`) or `config set --password-stdin`.
- Every deployment sharing one cloud root must use the same `app`; when different frontends share a cloud, their `platforms[].cloud` values and game names must also agree.
- `config set` supports `--url`, `--user`, `--remote-root`, `--kind`, `--app`, `--ca-cert`, `--insecure`, `--active`, `--timeout-secs`, `--retries`, `--default-profile`, `--identity-user-agent`, and more.

## JSON contract and exit codes

- One JSON object per event line: `schema: "linksave/v1"`, `protocol: 1`.
- The final line is `event: "result"` with `action`, `ok`, `result`, and `error`; optional fields include `data`, `conflict_units`, and `units`.
- Exit codes: `0` success or no update, `1` network/remote, `2` conflict, `3` configuration, `4` local file or verification failure.
- Full contract: [docs/PROTOCOL.md](docs/PROTOCOL.md).

## Build

```bash
# Default: HTTP only, no C toolchain required
cargo build --release

# Distribution build: enable HTTPS
cargo build --release --features tls-rustls

# Distribution build: enable HTTPS + LAN Sync
cargo build --release --features lan-sync

# Handheld (aarch64, glibc)
cargo build --release --features lan-sync \
  --profile linkslot --target aarch64-unknown-linux-gnu
```

The HTTP backend is a separate Go program and is not part of the Cargo build:

```bash
cd server
go build -o bin/linksave-server ./cmd/linksave-server
go test ./...
```

Offline cross-build (Docker image must contain an aarch64 GNU toolchain):

```bash
build/cross-aarch64.sh linkslot-brick-build:latest
# Output: target-brick/aarch64-unknown-linux-gnu/linkslot/linksave
```

Optional features:

| Feature | Purpose |
|---|---|
| `tls-rustls` | HTTPS via rustls + webpki-roots, with optional `ca_cert` |
| `lan-sync` | LAN Sync (`lan host/join/...` and `kind="lan"`); enables `tls-rustls`; default HTTP-only builds remain unchanged. |

> A default build rejects `https://` URLs with exit code 3 instead of silently falling back.

## Device deployment

A FAT32 card has no executable bit, so launch the binary through `/bin/sh`:

```text
System/linkSlot/bin/linksave            ← linksave binary (legacy linkslot_sync also recognized)
System/linkSlot/shell/linkslot.sh      ← launcher (exec /lib/ld-linux-aarch64.so.1 …)
linksave/Config/config.toml            ← config (linkSlot cards use --data-dir linkSlot)
```

`linkslot.sh` only sets `SLOT_ROOT` and execs the binary. A linkSlot card also needs `--profile linkslot --data-dir linkSlot`. Hosts must pass each argument as a separate argv entry, never by concatenating shell strings.

## Tests

```bash
cargo test
```

`tests/support/` contains an in-process mock WebDAV server covering push, pull, conflicts, interrupted-pull recovery, profiles/extra units, and the JSON contract. `tests/conformance.rs` pins the protocol numbers, layout version, and built-in profile shapes. Run LAN tests with `cargo test --features lan-sync`; they include `tests/lan_e2e.rs` (real host subprocess, pairing, bidirectional sync/conflicts/history/lease/revoke/pin/hub-changed) plus unit tests.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
