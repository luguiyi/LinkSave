# LinkSave

[中文](README.md) | [English](README.en.md)

[![CI](https://github.com/luguiyi/LinkSave/actions/workflows/ci.yml/badge.svg)](https://github.com/luguiyi/LinkSave/actions/workflows/ci.yml)
[![Powered by dsh](https://img.shields.io/badge/powered_by-dsh-4D6BFE?style=flat-square&logo=deepseek&logoColor=white)](https://github.com/deepseek-ai/deepseek-harness)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Rust 1.96+](https://img.shields.io/badge/Rust-1.96%2B-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Go 1.22+](https://img.shields.io/badge/Go-1.22%2B-00ADD8?logo=go&logoColor=white)](https://go.dev/)
[![CLI v0.0.10](https://img.shields.io/badge/CLI-v0.0.10-4D6BFE)](https://github.com/luguiyi/LinkSave/releases)
[![server v0.3.10](https://img.shields.io/badge/server-v0.3.10-00ADD8)](https://github.com/luguiyi/LinkSave/releases)

LinkSave 是一个**前端无关的存档同步 CLI**。它把一组游戏存档在本地目录与远端之间做带版本仲裁的双向同步，并把冲突决定权交回调用方。远端默认是 **WebDAV**，也可以选择可选的 **HTTP 后端**（`linksave-server`）、**S3 兼容对象存储**（`kind = "s3"`）或 **局域网同步**（`kind = "lan"`，无需额外部署、两台设备同一 WiFi/热点即可互相同步，CLI 需启用 `lan-sync`）。

它最初从 linkSlot 的云存档能力中拆分而来，但现在不绑定任何前端：平台、核心、存档形态、本地目录和云端口径都由 **profile** 声明。默认使用中性的 `generic` profile 和 `linksave` 私有命名空间；linkSlot 卡只需显式选择 `linkslot` profile。

- 快速接入：[docs/QUICKSTART.md](docs/QUICKSTART.md)
- 机器接口：[docs/PROTOCOL.md](docs/PROTOCOL.md)
- 配置说明：[docs/CONFIG.md](docs/CONFIG.md)
- 恢复、灾备与兼容矩阵：[docs/RECOVERY.md](docs/RECOVERY.md)
- 下载：<https://github.com/luguiyi/LinkSave/releases>

## 版本线

CLI 和 `linksave-server` 是两条独立版本线，同一个仓库维护，用 tag/Release 区分：

- **CLI**：`v0.0.x`，版本见 `linksave version --json`；只有 CLI 行为变化时才升版。
- **server**：`linksave-server 0.3.x`，只递增 patch；发布标签为 `server-v0.3.x`，版本见 `/v1/health`。
- server 更新**不需要升级 CLI**；兼容性看 `protocol`、云端 `layout`、`meta.json` schema，而不是两个版本号是否相等。
- 两个产品分别发布：CLI 的 Latest 保持为 `v0.0.x`，server-only Release 使用 `server-v0.3.x`，不占用 CLI 的 `v0.0.x` 标签。

## 设计要点

- **Profile 驱动**：`platforms`、`cores`、`roots`、`units` 由 profile 描述；内置 `generic` 与 `linkslot`，也可加载 `linksave/profile/1` JSON 文件。
- **动态单元**：除 `state`、`sav` 外，profile 可声明任意附加 unit；单文件 unit 直接同步，目录型 unit 按 `files.match` 收集多文件。
- **中性默认值**：默认 `generic` profile、`<root>/linksave` 私有目录、云端 `app = "linksave"`、UA `linksave/<version>`；linkSlot 部署显式保留旧布局。
- **可替换存储**：同步引擎通过 `Storage` trait 访问远端；内置 WebDAV、可选 HTTP 后端与 S3 兼容对象存储（AWS S3、Cloudflare R2、Backblaze B2、MinIO 等）适配器。HTTP 服务端是独立的 Go 程序 `server/`，其 Web 管理页也可把 S3 库当作游戏库存档库管理。
- **局域网同步（LAN Sync）**：一台设备运行 `linksave lan host` 把自己的 `<data-dir>/Lan/hub/` 变成临时局域网 HTTPS 中转（仍是标准 V2 布局），其他设备 `linksave lan join` 配对一次后用普通 `sync/status/push/pull/history/restore` 同步。TLS 固定主机 SPKI、一次性配对码 + SPAKE2、每设备可撤销 token、单写者租约、活动单元原子事务；LAN 缓存按 `host_id + hub_id` 与云缓存隔离。`linksave-server` 不参与、也不需要修改。
- **安全同步**：三方版本仲裁、临时文件 + 原子替换、journal、覆盖前备份、残留恢复、单元锁。
- **机器接口**：`--json` 输出 NDJSON（事件流 + 一条 `result`），前端不需要解析人类可读文本。

## LinkSave 与 Syncthing 的区别

LinkSave 和 Syncthing 都能把文件带到其他设备，但解决的问题不同，不能互相替代：

- **LinkSave 是游戏存档同步工具。** 它通过 profile 识别平台、ROM 和存档单元（如即时存档 `state`、电池存档 `sav`），对单元做双向同步、版本与哈希仲裁；两端都修改时默认不写入并返回冲突，同时提供历史快照、恢复和覆盖前备份。它不是通用文件同步器。
- **Syncthing 是通用文件夹复制工具。** 它持续在设备间复制目录，以最终一致的方式传播文件，不理解哪些文件属于同一个存档单元，也不做存档版本仲裁。它遇到同名文件的并发修改时保留 `.sync-conflict-*` 冲突副本；这些副本不属于 LinkSave 的历史/冲突格式，LinkSave 的 `history`/`restore` 不会识别或自动处理它们。
- **Syncthing 不是 LinkSave 的同步后端。** LinkSave 当前支持 WebDAV、HTTP（`linksave-server`）和 S3 兼容对象存储；没有 `kind = "syncthing"`，不会控制或调用 Syncthing。Syncthing 也不能直接当 WebDAV 一类的远端存储：它没有面向 LinkSave 的按路径读写接口，并且文件级异步复制无法保证一个存档单元的 `meta.json` 和数据文件一起提交。
- **如何组合使用。** 在线同步仍使用 WebDAV、HTTP 或 S3；如有需要，可以用 Syncthing 在设备间复制**导出的整库备份或冷副本**作为额外灾备。不要把模拟器实际存档目录或 LinkSave 私有数据目录直接交给 Syncthing 同步，否则会把原本由 LinkSave 处理的存档冲突变成普通的文件冲突。

## 快速开始

```bash
cargo build --release --features tls-rustls
./target/release/linksave version --json

# 生成配置模板（默认写到 <root>/linksave/Config/config.toml）
./target/release/linksave config init --root /path/to/sd

# 写入 WebDAV 目标
./target/release/linksave config set \
  --url https://dav.example.com/dav \
  --remote-root /linksave \
  --user alice --root /path/to/sd

# 查看解析出的单元与路径
./target/release/linksave resolve \
  --platform GBA --game "合金弹头" --rom /path/to/run.gba --json

# 双向同步
./target/release/linksave sync \
  --platform GBA --game "合金弹头" --rom /path/to/run.gba --json
```

linkSlot 卡在以上命令中加 `--profile linkslot --data-dir linkSlot`；`units.state.scope = "core"` 的 profile 还需要 `--emulator`。

即时存档按“核心构建/调用方”分云端 lane：传 `--core-build <构建戳>` 为共享模式（同构建直接同步）；不传则为私有模式，默认每个 `<profile>` 一条 lane（同一前端的不同设备默认共享）；不同前端请用不同 profile 或显式 `--caller` 区分。电池存档不受影响；只同步电池存档用 `--only sav`。详见 [docs/PROTOCOL.md](docs/PROTOCOL.md)。

### 可选 HTTP 后端

已有 WebDAV 时不需要它。如果想自建一个轻量同步服务端，可以直接运行 GHCR 上的多架构 Docker 镜像（`linux/amd64` / `linux/arm64`）：

```bash
docker run -d --name linksave-server --restart unless-stopped \
  -p 8788:8788 \
  -v linksave-data:/data \
  -e LINKSAVE_SERVER_USERNAME=admin \
  -e LINKSAVE_SERVER_PASSWORD='change-me-now' \
  ghcr.io/luguiyi/linksave-server:latest
```

镜像标签（`X.Y.Z` / `X.Y` / `latest`）、数据卷、多用户用法和发布说明见 [server/README.md](server/README.md)。也可以从源码构建：

```bash
cd server
go build -o bin/linksave-server ./cmd/linksave-server
./bin/linksave-server -listen 127.0.0.1:8788 -root ./data -username alice
```

然后新增一个 `kind = "http"` 的 `[[storage]]`，用 `--storage <id>` 选择；不传时仍走配置的 `active`（默认 WebDAV）。服务端说明见 [server/README.md](server/README.md)。

也可以新增 `kind = "s3"` 的 `[[storage]]`（`url` 填 endpoint，`remote_root` 即桶内前缀，另有 `s3_bucket`/`s3_region`/`s3_access_key`/`s3_secret_key`/`s3_path_style` 等字段），用 `--storage <id>` 选择；密钥建议用 `LINKSAVE_S3_SECRET_KEY` 注入。字段与示例见 [docs/CONFIG.md](docs/CONFIG.md) §3.1 和 [docs/QUICKSTART.md](docs/QUICKSTART.md)。

服务端还内置 Web 管理页：启动后浏览器打开 `http://127.0.0.1:8788/`，可在“存储库总览”管理本地 HTTP 库、多个 WebDAV 库和 S3 兼容对象存储库，查看游戏/单元版本、预览缩略图、下载存档、上传/替换电池存档与即时存档、删除到回收站；库卡片支持把选中的存档同步到另一个库（目标已有项跳过）。管理员可直接在“WebDAV”页或“S3”页添加/编辑/删除/测试对应连接。默认单管理员，配置 `-users-db` 可启用多用户 Web 登录和普通用户本地库（S3/WebDAV 库仅管理员可见）。页面资源编译期嵌入二进制，查询走运行时生成的纯 Go SQLite 索引，无需额外静态文件。需要部署到飞牛 NAS 时，可用 `server/build/fnos/` 打成 `.fpk`（x86 + arm 同包）。

## 单元与身份

一个同步单元由以下信息确定：

```text
platform + (emulator|scope) + game + ROM 全文件 SHA-256
```

即时存档的云端目录再带一个“核心构建/调用方”lane（`--core-build` 或私有 caller）；它只决定云端路径，不改变本地目录、也不影响电池存档。

- ROM 由 `--rom` 指定；省略时在 `<root>/<games-root>/<platform>/` 下按 `--game` 自动查找唯一 ROM。
- 前端若已有 identity，可用 `--rom-sha256 <64 位 hex>` 跳过全文哈希。
- `state`：即时存档。默认 `generic` 为单文件 `<game>.state`；`linkslot` 为目录 + 时间戳环，按 `files.match` 收集。
- `sav`：电池存档，单文件。
- 附加 unit：例如 `cheats`/`notes`，可以是单文件，也可以是按 `files.match` 收集的目录，云端位于 `<platform>/<sha>/<unit>[/<scope>]`。

## 命令

| 命令 | 说明 |
|---|---|
| `linksave version [--json]` | 版本、协议号与 `features` 能力列表 |
| `linksave resolve … [--json]` | 解析单元身份、本地路径与云端路径；不联网、不写盘 |
| `linksave status … [--offline] [--json]` | 只读对比本地/云端；`--offline` 只读缓存 |
| `linksave verify … [--only state\|sav] [--json]` | 只读下载云端活动单元并逐文件校验实际大小与 SHA-256，不修改数据 |
| `linksave history … [--only state\|sav] [--json]` | 列出云端 `.linksave-history.*`/`.conflict.*` 备份及本机 `.conflict.*` 冲突副本及其完整性；本机 `sav` 与 `state` 冲突副本均标记可恢复 |
| `linksave restore … --snapshot <目录名> [--only state\|sav] [--json]` | 校验所选云端历史/冲突备份，将恢复前当前版另存历史，并以新版本发布恢复内容；加 `--local` 可恢复本机冲突副本（电池档 `.conflict.*.sav` 或即时存档目录 `.conflict.*`，均先备份当前本地档） |
| `linksave conflicts export … --out <恢复包.tar> [--only state\|sav] [--json]` | 校验并打包本机完整 `.conflict.*` 副本为可移植 TAR，供 Web“历史与恢复”上传查看并恢复为云端新版本 |
| `linksave sync … [--json]` | 智能双向同步；冲突时退出码 2 |
| `linksave push` / `pull … [--json]` | 单方向；默认 `state`，可用 `--only <unit>` 指定单元 |
| `linksave config init\|show\|set …` | 生成/查看/修改配置 |
| `linksave profile show\|validate …` | 查看当前 profile 或校验 profile 文件 |
| `linksave cache query [--json]` | 读取本地同步缓存（库视图） |
| `linksave migrate [--dry-run] [--json]` | layout 1 → 2 云端迁移 |
| `linksave remote batch` | 扩展用 NDJSON 远程读写；新增 `caps` |
| `linksave lan host [--json]` | 局域网分享 host：启动临时 HTTPS 中转，输出 `lan ready/pairing/paired` 与最终 `result` |
| `linksave lan join --uri …\|--addr … --code … [--json]` | 用配对码/URI 完成 PAKE 配对，写入 `kind="lan"` 条目 |
| `linksave lan devices / revoke / reset` | 查看/撤销已配对设备；host 停止后用 `--force` 清空 `Lan/` |
| `linksave lan discover [--timeout N] [--json]` | mDNS 发现（P2；当前返回空列表，手动地址/配对码始终可用） |

常用参数：

| 参数 | 作用 |
|---|---|
| `--profile <name\|file>` | 选择 profile；缺省 `generic`，也可用 `LINKSAVE_PROFILE` |
| `--storage <id>` | 选择配置中的同步方式；缺省用 `active`（默认 WebDAV） |
| `--data-dir <dir>` | 私有数据目录；默认 `<root>/linksave` |
| `--only <unit>` | `sync`/`push`/`pull` 只处理指定单元 |
| `--resolve [unit=]upload\|download` | 冲突时强制方向，可覆盖全部或单个单元 |
| `--expect state=N,sav=N` | 提交前校验云端版本 |
| `--full` | 忽略差量，整单元重传/重下 |
| `--force` | `push`/`pull` 强制覆盖（先备份） |
| `--rom-sha256 <hex>` | 直接提供 ROM 身份 |
| `--log-file` / `--log-level` | 诊断日志路径与级别 |
| `--scope <label>` | `units.state.scope = "label"` 时的槽位名 |
| `--core-build <TOKEN>` | 即时存档共享模式：核心构建/版本兼容标记；同 token 共用云端 lane |
| `--caller <ID>` | 即时存档私有模式：调用方标识；缺省 `<profile>`；同一 caller 默认共享，传 `--caller` 可进一步细分 |

完整参数见 `linksave --help`。

## 示例

```bash
# linkSlot 卡：显式使用 linkslot profile 与旧私有目录
linksave resolve --profile linkslot --data-dir linkSlot \
  --platform GBA --emulator mgba --game "合金弹头" --rom run.gba --json

# 中性 profile：无核心的 state 单元（GBA 是内置平台）
linksave sync --profile generic \
  --platform GBA --game Demo --rom demo.gba --json
```

`resolve` 的 `--json` 结果会列出当前 profile 的全部单元：

```json
{"schema":"linksave/v1","protocol":1,"event":"result","action":"resolve","ok":true,
 "data":{"unit":{"platform":"GBA","emulator":"mgba","game":"合金弹头","rom_sha256":"a06b…"},
         "profile":"linkslot",
         "local":{"state_dir":"…/States/GBA/mgba/合金弹头","sav_path":"…/Saves/GBA/合金弹头.sav"},
         "remote":{"game_dir":"GBA/a06b…","state_dir":"GBA/a06b…/state/mgba","sav_dir":"GBA/a06b…/sav"},
         "units":[{"kind":"state","local":"…","remote":"…"},{"kind":"sav","local":"…","remote":"…"}]}}
```

冲突时退出码为 `2`，`result` 为 `conflict`，`conflict_units` 列出冲突单元；**未给 `--resolve` 时本地与云端都不会被写入一个字节**。

## 配置

`config init` 会生成当前模板（`active` + `[[storage]]`，同时兼容旧 `[webdav]` 段）：

```toml
active = "default"

[[storage]]
id = "default"
name = "默认"
kind = "webdav"
app = "linksave"          # linkSlot 部署写 "linkSlot"
url = "https://dav.example.com/dav"
remote_root = "/linksave"
username = "user"
password = ""

[device]
id = ""                   # 留空则按设备型号自动生成

[sync]
timeout_secs = 20
retries = 2
keep_remote = false
```

HTTP 后端只需增加一个存储条目，仍复用同一套 V2 云端布局：

```toml
[[storage]]
id = "http"
name = "LinkSave HTTP"
kind = "http"
app = "linksave"
url = "http://127.0.0.1:8788/v1"   # linksave-server API 根，含 /v1
remote_root = "/linksave"
username = "alice"
password = ""
```

用 `linksave sync --storage http ...` 选择它；不传 `--storage` 时使用 `active` 条目。

- 密码可来自 `LINKSAVE_WEBDAV_PASSWORD`（旧名 `LINKSLOT_WEBDAV_PASSWORD`）或 `config set --password-stdin`。
- 同一云端的部署必须使用相同 `app`；不同前端共享云端时还要保持 `platforms[].cloud` 与游戏名一致。
- `config set` 支持 `--url`、`--user`、`--remote-root`、`--kind`、`--app`、`--ca-cert`、`--insecure`、`--active`、`--timeout-secs`、`--retries`、`--default-profile`、`--identity-user-agent` 等；完整字段见 [docs/CONFIG.md](docs/CONFIG.md)。

## JSON 契约与退出码

- 每条事件一行 JSON：`schema: "linksave/v1"`、`protocol: 1`。
- 最后一行是 `event: "result"`，包含 `action`、`ok`、`result`、`error`；可选 `data`、`conflict_units`、`units`。
- 退出码：`0` 成功或无更新、`1` 网络/远端、`2` 冲突、`3` 配置、`4` 本地文件或校验。
- 契约细节见 [docs/PROTOCOL.md](docs/PROTOCOL.md)。

## 构建

```bash
# 默认：仅 HTTP，无 C 工具链要求
cargo build --release

# 发行版：启用 HTTPS
cargo build --release --features tls-rustls

# 发行版：启用 HTTPS + 局域网同步（LAN 需要额外启用 lan-sync）
cargo build --release --features lan-sync

# 掌机（aarch64, glibc）
cargo build --release --features lan-sync \
  --profile linkslot --target aarch64-unknown-linux-gnu
```

HTTP 后端是独立的 Go 程序，不参与 Cargo 构建：

```bash
cd server
go build -o bin/linksave-server ./cmd/linksave-server
go test ./...
```

离线交叉编译（Docker，镜像内需有 aarch64 GNU 工具链）：

```bash
build/cross-aarch64.sh linkslot-brick-build:latest
# 产物：target-brick/aarch64-unknown-linux-gnu/linkslot/linksave
```

可选 feature：

| feature | 作用 |
|---|---|
| `tls-rustls` | HTTPS（rustls + webpki-roots，支持可选 `ca_cert`） |
| `lan-sync` | 局域网同步（`lan host/join/...` 与 `kind="lan"`）；自动启用 `tls-rustls`，不改变默认 HTTP-only 构建。 |

> 默认构建遇到 `https://` 会以退出码 3 明确拒绝，不会静默降级。

## 设备部署

FAT32 卡没有可执行位，必须经 `/bin/sh` 启动：

```text
System/linkSlot/bin/linksave            ← linksave 二进制（旧卡也识别 linkslot_sync）
System/linkSlot/shell/linkslot.sh      ← 启动包装（exec /lib/ld-linux-aarch64.so.1 …）
linksave/Config/config.toml            ← 配置（linkSlot 卡用 --data-dir linkSlot）
```

`linkslot.sh` 只负责设置 `SLOT_ROOT` 并 exec 二进制；linkSlot 卡还需要传 `--profile linkslot --data-dir linkSlot`。宿主调用时把每个参数作为独立 argv 传入，不要拼接 shell 字符串。

## 测试

```bash
cargo test
```

`tests/support/` 提供进程内 mock WebDAV 服务器，覆盖推送、拉取、冲突、断电恢复、profile/extra-unit、JSON 契约等场景；`tests/conformance.rs` 固定协议号、布局版本与内置 profile 形状。LAN 测试用 `cargo test --features lan-sync` 运行，包含 `tests/lan_e2e.rs`（真实 host 子进程 + 配对 + 双向同步/冲突/恢复/租约/撤销/pin/hub-changed）与单元测试。

## 许可

GPL-3.0-or-later，见 [LICENSE](LICENSE)。
