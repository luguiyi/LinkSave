# linksave-server

[中文](README.md) | [English](README.en.md)

`linksave-server` 是 LinkSave 的**可选 HTTP 后端**。它主要是一个自包含的 Go 对象服务，负责文件级对象 I/O；V2 云端布局、版本仲裁、缓存和冲突处理仍由 LinkSave 客户端负责。

它还内置一个 **Web 管理页**（`http://host:port/`），用于浏览、下载、上传/替换和删除云端存档；本地 HTTP 库始终存在，配置 `-libraries libraries.json` 后还可以管理多个 WebDAV 存储库。HTML/CSS/JS 在编译期用 `//go:embed` 嵌入二进制，查询走运行时生成的纯 Go SQLite 索引；部署时仍只有一个可执行文件，不需要附带静态资源目录。

它不是 WebDAV 服务端，也不会替代现有 WebDAV 部署。LinkSave 的默认后端仍然是 `kind = "webdav"`，HTTP 是显式可选项；Web 管理页的 WebDAV 支持是只读/管理客户端，不改变客户端的同步路径。

## API

- API 版本：`v1`（独立于 LinkSave CLI 的 `protocol: 1`）
- API 根：`http://host:port/v1`
- 认证：配置 `-username` 后使用 HTTP Basic；不配置则匿名访问
- OpenAPI：[api/openapi.yaml](api/openapi.yaml)
- 存储布局：以普通文件保存 LinkSave 的 V2 布局（`layout: 2`、`meta.json` schema 2）

端点：

| 方法 | 路径 | 作用 |
|---|---|---|
| GET | `/v1/health` | 就绪检查与认证探测 |
| GET | `/v1/objects?path=...` | 原始对象字节 |
| GET | `/v1/objects?path=...&stat=1` | 单个 `Entry` |
| GET | `/v1/objects?path=...&list=1` | 目录列表 |
| PUT | `/v1/objects?path=...` | 创建/替换对象（原子写） |
| DELETE | `/v1/objects?path=...` | 删除文件或空目录 |
| POST | `/v1/objects/mkdir?path=...` | 创建目录及父目录 |
| POST | `/v1/objects/move` | 重命名，可覆盖目标 |
| GET | `/` | 内置 Web 管理页 |
| GET | `/v1/web/libraries` | 列出存储库（本地 HTTP + WebDAV）及统计/状态 |
| GET | `/v1/web/backends` | `/libraries` 的兼容别名 |
| GET | `/v1/web/libraries/{id}/overview` | 指定库的统计、平台分布和最近更新 |
| GET | `/v1/web/libraries/{id}/games` | 指定库的游戏/单元列表 |
| GET | `/v1/web/libraries/{id}/game?platform=&sha=` | 指定库的单个游戏详情（含 `meta.json`） |
| GET | `/v1/web/libraries/{id}/download?path=...` | 以附件下载指定库文件 |
| GET | `/v1/web/libraries/{id}/preview?path=...` | 返回指定库缩略图（png/jpeg/webp/gif） |
| POST | `/v1/web/libraries/{id}/sav?platform=&sha=` | 上传/替换电池存档（原始 `.sav`） |
| POST | `/v1/web/libraries/{id}/state?platform=&sha=&scope=&template=` | 上传/替换即时存档（`.state` 或环状 zip） |
| GET | `/v1/web/libraries/{id}/trash` | 指定库的回收站列表 |
| GET | `/v1/web/libraries/{id}/trash/download?name=` | 把指定库回收站条目打包为 zip |
| DELETE | `/v1/web/libraries/{id}/trash?name=` | 永久删除条目（需 `X-LinkSave-Web: 1`） |
| DELETE | `/v1/web/libraries/{id}/unit?platform=&sha=&unit=&scope=` | 删除指定单元到回收站（需 `X-LinkSave-Web: 1`） |
| DELETE | `/v1/web/libraries/{id}/game?platform=&sha=` | 删除整游戏到回收站（需 `X-LinkSave-Web: 1`） |
| GET | `/v1/web/overview` / `/v1/web/games` / ... | v0.0.7 兼容别名；`backend=<id>` 选择库，不传时使用 `local` |

规范接口是 `/v1/web/libraries/{id}/...`；旧 `backend=<id>` 参数保留一个版本周期。写操作还需要 `X-LinkSave-Web: 1`。

`path` 是相对服务端 `-root` 的斜杠路径，不能包含绝对路径、`..`、空路径段或控制字符。

## Web 管理页

浏览器打开 `http://127.0.0.1:8788/`（或实际 `-listen` 地址）即可：

- **存储库**：存储库总览列出本地 HTTP 库和所有 WebDAV 库，显示在线状态、只读状态、游戏/单元/文件/容量；进入某个库后再浏览存档。
- **存档库**：按平台筛选、按游戏名/SHA 搜索；查看每个游戏的 `state`/`sav`/附加单元版本、设备、更新时间与文件列表；有缩略图时直接预览；下载单个文件；上传/替换电池存档和即时存档；在已有游戏下补 `sav`，或从已有 state lane 模板补即时存档；删除指定存档单元或整游戏（需输入游戏名确认，删除会进入回收站）。
- **回收站**：按库查看；网页删除的单元/整游戏先移到该库根目录的 `.linksave-trash/`，不参与 LinkSave 同步；可下载或永久删除。
- **文件**：只读浏览本地 HTTP 库的目录树，逐层进入并下载文件。
- **关于**：服务端版本、存储根、认证状态和 API 列表。

### WebDAV 存储库

除本地 `-root` 外，可通过 `-libraries libraries.json` 让 Web 管理页同时管理多个 WebDAV 云端。配置文件是管理员维护的 JSON，例如：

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
    },
    {
      "id": "fnos",
      "name": "fnOS",
      "kind": "webdav",
      "url": "http://192.168.1.10:5005/linksave",
      "username": "linksave",
      "password_env": "LINKSAVE_WEBDAV_FNOS_PASSWORD",
      "read_only": false
    }
  ]
}
```

- 本地 HTTP 库是**自动的**，不需要写在 JSON 里，始终使用 `-root`。
- `-backends backends.json` 是旧格式兼容别名；新配置请用 `-libraries`，JSON 也可以用 `backends` 数组。
- `url` 是包含 `layout.json` 的 WebDAV collection；服务端只访问该 collection 内部，拒绝 `..`、绝对路径和控制字符。
- 密码优先从 `password_env` 指定的环境变量读取；`password` 字段只建议在受限权限的本地配置里应急使用。
- 每个库有独立 SQLite 索引（默认 `linksave-server-<id>.sqlite`，与主索引同目录）和独立回收站；`read_only: true` 时页面隐藏写操作，服务端也会拒绝写请求。
- Web 管理页是**存储库总览 + 分库页面**，没有全局“切换后端”下拉；本地库和所有 WebDAV 库同时显示。
- HTTP API v1（`/v1/objects`）仍只操作本地 `-root`，与 WebDAV 管理互不影响。
- 网页上传只接受 LinkSave 存档：电池存档为 `.sav`；即时存档为单文件 `.state` 或 linkSlot 环状 zip（`resume.state` + 时间戳 `.state`/`.png`）。服务端会校验路径/文件名/meta/schema，并重新生成 `meta.json`、递增 version、计算哈希；不会上传任意 WebDAV 文件。
- 删除/替换会先移到隐藏回收站；LinkSave 客户端看不到回收站。但删除不是 tombstone：仍有本地存档的设备下次同步可能重新推送，页面会明确提示。
- 凭据只在服务端使用，不下发浏览器；管理页仍使用服务端自己的 Basic 认证。生产环境请配置 `-username`/`-password` 并使用 HTTPS。

认证与 HTTP API 共用一套 Basic 认证：配置了 `-username` 后，页面和 API 都需要登录；未配置时页面匿名可访问（仅适合本机/可信网络）。删除请求必须携带页面自动发送的 `X-LinkSave-Web: 1`，避免跨站请求借 Basic 凭据误删。删除不可撤销，请先确认云端已有备份。

> 服务端默认监听 `0.0.0.0:8788`（局域网可访问）。未配置 `-username` 时没有任何认证，任何能访问该端口的人都能读取、修改或删除存档；请务必配置账号，或显式改成 `-listen 127.0.0.1:8788`。

LinkSave 客户端的 `remote_root`（例如 `/linksave`）是客户端命名空间：服务端会在 `-root`、其一层和二层子目录中寻找 `layout.json` 自动定位云端根；一个服务端 `-root` 建议只放一个 LinkSave 云端，存在多个时会选字典序第一个并显示警告。

## 构建

```bash
cd server
go build -o bin/linksave-server ./cmd/linksave-server
go test ./...
```

跨语言冒烟测试（真实 Go 服务端 + 真实 LinkSave 客户端）：

```bash
cd server
LINKSAVE_BIN=../target/debug/linksave sh tests/e2e.sh
```

## 运行

```bash
./bin/linksave-server \
  -listen 127.0.0.1:8788 \
  -root ./data \
  -username alice \
  -password 'change-me'
```

密码建议走环境变量：

```bash
export LINKSAVE_SERVER_PASSWORD='change-me'
./bin/linksave-server -listen 127.0.0.1:8788 -root ./data -username alice
```

上面显式写了 `-listen 127.0.0.1:8788`，只允许本机访问。省略 `-listen` 时默认是 **`0.0.0.0:8788`**，局域网可直接访问；这时务必配置 `-username`/`-password`。

参数与环境变量：

| 参数 | 环境变量 | 默认值 |
|---|---|---|
| `-listen` | `LINKSAVE_SERVER_LISTEN` | `0.0.0.0:8788` |
| `-root` | `LINKSAVE_SERVER_ROOT` | `./linksave-data` |
| `-username` | `LINKSAVE_SERVER_USERNAME` | 空（关闭认证） |
| `-password` | `LINKSAVE_SERVER_PASSWORD` | 空 |
| `-max-body` | `LINKSAVE_SERVER_MAX_BODY` | `67108864`（64 MiB） |
| `-tls-cert` | `LINKSAVE_SERVER_CERT` | 空 |
| `-tls-key` | `LINKSAVE_SERVER_KEY` | 空 |
| `-index` | `LINKSAVE_SERVER_INDEX` | 可执行文件同目录 `linksave-server.sqlite`；`off` 关闭 |

`-tls-cert` 和 `-tls-key` 必须同时提供。公网或不可信局域网部署建议放在 TLS 终止代理之后，或直接使用这两个参数；若使用私有 CA，LinkSave 侧配置 `ca_cert`。

## SQLite 索引

Web 管理页和 `/v1/web/*` 查询使用一个运行时生成的 SQLite 索引（`modernc.org/sqlite`，**纯 Go、无 CGO**）：

- 默认路径是**服务端可执行文件同目录**的 `linksave-server.sqlite`；数据库文件和 schema 在启动时创建，第一次 Web 查询时构建数据。
- `-index FILE` / `LINKSAVE_SERVER_INDEX` 可以改路径；`-index off` 关闭索引，Web 页回退为直接扫描文件系统。
- 索引是**派生缓存**，云端文件仍是唯一事实源；删除数据库是安全的，下次查询会重建。
- 服务端写操作（`PUT` / `DELETE` / `MKCOL` / `MOVE` / 删除单元或整游戏）会自动标脏，下次查询重建；外部手工改动最多约 30 秒后触发重扫。
- 如果可执行文件目录不可写（例如 systemd 安装在 `/usr/local/bin`），用 `-index` 指向数据目录；本仓库的 systemd 和 Docker 示例都已这样做。
- 索引文件名出现在 `-root` 内时，会被对象 API 和文件浏览隐藏。备份时如果索引在数据目录内，可排除 `.sqlite*` 文件；它随时可重建。自定义 `-index` 若放在 `-root` 内，建议使用默认文件名或放到根外，否则不会被隐藏。

## 飞牛（fnOS）应用包

参考 SaveContinue 的 fnOS 打包方式，`build/fnos/` 提供一个 **x86 + arm 合一**的 `.fpk`：

```bash
# Windows
build\fnos\build-fnos.bat

# Linux / macOS / Git Bash
sh build/fnos/build-fnos.sh
```

产物是 `dist/fnos/linksave.fpk`。包内同时带 `linksave-server-amd64` 与
`linksave-server-arm64`，安装后由 `cmd/main` 按 `uname -m` 选择；对象存储、
SQLite 索引、日志和生成的 `server.env` 都在飞牛的持久化目录
`TRIM_PKGVAR` 中，升级不会覆盖。首次启动会生成随机 `admin` 密码并写入
`credentials.txt`。

打包需要 `fnpack`（仓库在 `build/fnos/fnpack-*` 带了 Windows 版）；完整说明见
[build/fnos/README.md](build/fnos/README.md)。

## LinkSave 配置

```toml
active = "default"

[[storage]]
id = "default"
name = "默认"
kind = "webdav"                        # 现有 WebDAV 仍是默认后端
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
url = "http://127.0.0.1:8788/v1"       # API 根，含 /v1
remote_root = "/linksave"
username = "alice"
password = "change-me"
```

只在需要时选择 HTTP 后端：

```bash
linksave sync --storage http ...
```

不传 `--storage` 时使用 `active`。`kind` 缺失或为空等价于 `webdav`，因此旧配置不需要迁移。

## 安全与限制

- 服务端是文件服务进程：使用专用用户、专用 `-root` 运行；不要在没有认证和 TLS 的情况下暴露到公网。
- 路径穿越会被拒绝；作为对象本身的符号链接不会被跟随。`-root` 内部不应放置指向根外的符号链接（父目录由运维保证）。
- 写入使用同目录临时文件 + rename（Unix 上为原子替换；Windows 替换已有目标时有短暂窗口）。
- `move` 在同一文件系统上是原子的；`overwrite` 为真时替换目标。
- 没有内置多用户 ACL。一个部署使用一个账号，或按存储根隔离。
- LinkSave 仍负责 app 布局、冲突检测和备份；服务端只保存字节。
- Web 管理页可以删除指定存档单元或整游戏，且没有回收站；生产部署请配置 `-username`/`-password`，不要匿名暴露到不可信网络。
- 配置、日志和部署由运维侧负责；Web 页只读取云端布局，不修改 `layout.json` 或 `meta.json`。

## 版本

服务端二进制有独立的 `Version`（`internal/httpapi.Version`，当前 `0.3.4`）和发布节奏。它**不会**修改 LinkSave CLI 的 `schema` / `protocol`，也不会修改 V2 云端 `layout` 或 `meta.json` schema。

## 文档

- HTTP API 详细说明：[docs/HTTP-BACKEND.md](docs/HTTP-BACKEND.md)
- OpenAPI：[api/openapi.yaml](api/openapi.yaml)
- English README：[README.en.md](README.en.md)
