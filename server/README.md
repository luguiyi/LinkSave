# linksave-server

[中文](README.md) | [English](README.en.md)

`linksave-server` 是 LinkSave 的**可选 HTTP 后端**。它主要是一个自包含的 Go 对象服务，负责文件级对象 I/O；V2 云端布局、版本仲裁、缓存和冲突处理仍由 LinkSave 客户端负责。

它还内置一个 **Web 管理页**（`http://host:port/`），用于浏览、下载、上传/替换和删除云端存档；本地 HTTP 库始终存在，配置 `-libraries libraries.json` 后还可以管理多个 WebDAV 存储库。HTML/CSS/JS 在编译期用 `//go:embed` 嵌入二进制，查询走运行时生成的纯 Go SQLite 索引；部署时仍只有一个可执行文件，不需要附带静态资源目录。

它不是 WebDAV 服务端，也不会替代现有 WebDAV 部署。LinkSave 的默认后端仍然是 `kind = "webdav"`，HTTP 是显式可选项；Web 管理页的 WebDAV 支持是只读/管理客户端，不改变客户端的同步路径。

## API

- API 版本：`v1`（独立于 LinkSave CLI 的 `protocol: 1`）
- API 根：`http://host:port/v1`
- 认证：单管理员模式配置 `-username` 后使用 HTTP Basic；多用户模式配置 `-users-db` 后 Web 使用会话登录、CLI 使用 Basic；都不配置时只允许本机回环匿名访问
- OpenAPI：[api/openapi.yaml](api/openapi.yaml)
- 存储布局：以普通文件保存 LinkSave 的 V2 布局（`layout: 2`、`meta.json` schema 2）

端点：

| 方法 | 路径 | 作用 |
|---|---|---|
| GET | `/v1/health` | 就绪检查与认证探测 |
| GET | `/v1/objects?path=...` | 原始对象字节 |
| GET | `/v1/objects?path=...&stat=1` | 单个 `Entry` |
| GET | `/v1/objects?path=...&list=1` | 目录列表 |
| PUT | `/v1/objects?path=...` | 创建对象；活动存档单元的文件必须走临时文件 + MOVE 整单元提交 |
| DELETE | `/v1/objects?path=...` | 删除文件或空目录 |
| POST | `/v1/objects/mkdir?path=...` | 创建目录及父目录 |
| POST | `/v1/objects/move` | 重命名，可覆盖目标 |
| GET | `/` | 内置 Web 管理页（公开 SPA，页面内登录） |
| GET | `/v1/web/session` | 当前会话/认证模式 |
| POST | `/v1/web/login` | Web 登录（用户名/密码，创建会话 cookie） |
| POST | `/v1/web/logout` | 退出并销毁会话 |
| GET | `/v1/web/libraries` | 列出当前用户可见的存储库及统计/状态 |
| GET | `/v1/web/backends` | `/libraries` 的兼容别名 |
| GET | `/v1/web/libraries/{id}/overview` | 指定库的统计、平台分布和最近更新 |
| GET | `/v1/web/libraries/{id}/sync` | 可同步目标库、源库存档和目标已有项标记 |
| POST | `/v1/web/libraries/{id}/sync` | 复制/覆盖选中存档；覆盖前把目标旧单元移入目标回收站 |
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
| GET | `/v1/web/users` | 管理员列出用户（普通用户 403） |
| POST | `/v1/web/users` | 管理员创建普通用户并自动分配本地库 |
| PATCH | `/v1/web/users/{username}` | 管理员重置密码/停用/启用用户 |
| GET | `/v1/web/webdav` | 管理员列出 WebDAV 连接配置（不含密码） |
| POST | `/v1/web/webdav` | 管理员添加 WebDAV 连接 |
| PATCH | `/v1/web/webdav/{id}` | 管理员编辑 WebDAV 连接 |
| POST | `/v1/web/webdav/{id}/test` | 管理员测试连接（只探测远端根目录） |
| DELETE | `/v1/web/webdav/{id}` | 管理员删除连接配置（不删除远端数据） |

规范接口是 `/v1/web/libraries/{id}/...`；旧 `backend=<id>` 参数保留一个版本周期。写操作还需要 `X-LinkSave-Web: 1`。

多用户模式下，`/v1/objects` 的 Basic 用户会被限制到自己的本地库；管理员通过 Web 管理普通用户的库，不通过 `/v1/objects` 跨用户操作。浏览器会话只允许通过 `/v1/objects` 做 GET/HEAD（文件浏览），写操作走 Web 库接口。

`path` 是相对服务端 `-root` 的斜杠路径，不能包含绝对路径、`..`、空路径段或控制字符。

## Web 管理页

浏览器打开 `http://127.0.0.1:8788/`（或实际 `-listen` 地址）即可：

- **存储库**：存储库总览列出本地 HTTP 库和所有 WebDAV 库，显示在线状态、只读状态、游戏/单元/文件/容量；进入某个库后再浏览存档。库卡片上的“同步存档”可以把选中的存档复制到另一个可访问的库；内容相同自动跳过，内容不同可逐项选择覆盖。
- **存档库**：按平台筛选、按游戏名/SHA 搜索；查看每个游戏的 `state`/`sav`/附加单元版本、设备、更新时间与文件列表；有缩略图时直接预览；下载单个文件；上传/替换电池存档和即时存档；在已有游戏下补 `sav`，或从已有 state lane 模板补即时存档；删除指定存档单元或整游戏（需输入游戏名确认，删除会进入回收站）。
- **回收站**：按库查看；网页删除的单元/整游戏先移到该库根目录的 `.linksave-trash/`，不参与 LinkSave 同步；可下载或永久删除。
- **文件**：只读浏览本地 HTTP 库的目录树，逐层进入并下载文件。
- **关于**：服务端版本、存储根、认证状态和 API 列表。
- **WebDAV**（仅管理员）：添加/编辑/删除 WebDAV 连接，配置持久化到服务端；普通用户看不到。
- **用户**（仅管理员，多用户模式）：创建/停用普通用户、重置密码、查看各自的本地库。

### 多用户模式

设置 `-users-db users.sqlite`（或 `LINKSAVE_SERVER_USERS_DB`）后启用：

- Web 使用登录页 + 会话 cookie；LinkSave CLI 继续使用 HTTP Basic；
- 管理员登录后看到所有普通用户本地库 + 管理员本地库 + WebDAV 库；
- 普通用户只看到自己的本地 HTTP 库，/libraries、文件、上传、删除都限定在该库；
- 普通用户的 LinkSave CLI 使用自己的 Basic 账号，`/v1/objects` 自动绑定到自己的库；
- 管理员通过 Web 管理普通用户库，不通过 `/v1/objects` 跨用户访问；
- WebDAV 库仅管理员可见。

首次启用时 users 数据库必须为空，用 `-username`/`-password` 引导管理员：

```bash
linksave-server \
  -root /var/lib/linksave-server/admin \
  -users-db /var/lib/linksave-server/users.sqlite \
  -users-root /var/lib/linksave-server/users \
  -username admin -password 'change-me-now'
```

- `-users-root` 与 `-root` 必须是互不嵌套的目录；每个普通用户得到
  `<users-root>/<username>`；
- 密码使用 bcrypt，users/sessions 存在持久 SQLite 中，和可重建的索引分开；
- 用户创建、密码重置、停用后会话会立即失效；管理员不能停用自己；
- 未配置 `-users-db` 时保持 v0.3.4 的单管理员/旧 Basic 行为。

### WebDAV 存储库

除本地 `-root` 外，Web 管理页可以管理多个 WebDAV 云端。管理员可以直接在 Web“WebDAV”页添加/编辑/删除连接，也可以继续用 `-libraries libraries.json` 预置。配置例如：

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

- Web“WebDAV”页仅管理员可见；添加/编辑/删除会立即生效并持久化到配置文件，每张连接卡片可以直接“测试连接”（只探测远端根目录，不扫描整库）。网页新增的密码会写入该文件（权限尽量设为 0600）。删除连接只删配置，不删远端数据。
- 未传 `-libraries` 时，默认管理文件是 `<users-db 目录>/linksave-server-libraries.json`（无 users DB 时为 `-root` 父目录下的同名文件）；第一次通过网页添加时会自动创建。
- `-backends backends.json` 是旧格式兼容别名；新配置请用 `-libraries`，JSON 也可以用 `backends` 数组。
- `url` 是包含 `layout.json` 的 WebDAV collection；服务端只访问该 collection 内部，拒绝 `..`、绝对路径和控制字符。
- 密码优先从 `password_env` 指定的环境变量读取；网页表单新增的连接使用服务端配置文件中的 `password`，不会下发浏览器。配置文件中的密码应视为敏感数据。
- 每个库有独立 SQLite 索引（默认 `linksave-server-<id>.sqlite`，与主索引同目录）和独立回收站；`read_only: true` 时页面隐藏写操作，服务端也会拒绝写请求。
- Web 管理页是**存储库总览 + 分库页面**，没有全局“切换后端”下拉；本地库和所有 WebDAV 库同时显示。
- 库卡片的“同步存档”弹窗选择目标库和具体单元后，先验证源文件集合、长度与实际字节 SHA-256，再写入目标库隐藏暂存区并回读校验；全部通过后才把旧单元移入目标库 `.linksave-trash/` 并切换到新版本。任一步中断或失败时旧版本保持可直接读取。内容完全相同自动跳过；内容不同会显示目标版本、更新时间和文件差异，用户勾选覆盖后才允许替换。目标库必须已有 `layout.json` 且不能是只读库；源库可以是只读的。同步不会删除源文件。
- 同步选项接口返回每个单元的 `source_revision`、`target_revision`、`target_version`、`target_updated_at`、`identical`、`different` 和 `diffs`。POST 的每个 item 必须带回预览得到的 `source_revision` 与 `target_revision`（目标不存在时为空串）并显式设置 `"overwrite": true` 才可覆盖；确认前源或目标任一方变化会返回 `409 stale_confirmation`，不会移动或写入目标。存在失败项时返回 HTTP `207`、顶层 `ok=false` 和逐项 `failed`，不再返回误导性的 `200/ok=true`。
- HTTP API v1（`/v1/objects`）仍只操作本地 `-root`，与 WebDAV 管理互不影响。
- 网页上传只接受 LinkSave 存档：电池存档为 `.sav`；即时存档为单文件 `.state` 或 linkSlot 环状 zip（`resume.state` + 时间戳 `.state`/`.png`）。服务端会校验路径/文件名/meta/schema，并重新生成 `meta.json`、递增 version、计算哈希；不会上传任意 WebDAV 文件。
- 删除/替换会先移到隐藏回收站；LinkSave 客户端看不到回收站。但删除不是 tombstone：仍有本地存档的设备下次同步可能重新推送，页面会明确提示。
- 游戏详情的每个单元新增“历史与恢复”弹窗：可查看不可变历史快照、固定/取消固定、把历史版本或通过校验的云端冲突备份恢复为新版本，并可按“仅保留最新+固定版本”清理未固定旧快照；不完整冲突备份不可恢复，即时存档核心/格式与当前单元不兼容的快照会标注并禁用恢复。
- 整库灾备可调用 `GET /v1/web/libraries/{id}/export` 导出活动存档、历史快照、云端冲突备份与布局 ZIP，再用 `POST .../import` 导入空存储库（上限 1 GiB，导入后逐单元校验，失败回滚）。回收站、事务/临时目录不在归档内；建议把导出文件存到与该存储库不同的磁盘或账号。
- 凭据只在服务端使用，不下发浏览器；单管理员模式使用服务端自己的 Basic 认证，多用户模式使用登录会话。生产环境请配置认证并使用 HTTPS。

### S3 兼容对象存储库（`kind = "s3"`）

除本地 `-root` 与 WebDAV 库外，服务端还可以把 S3 兼容对象存储（AWS S3、Cloudflare R2、Backblaze B2 S3 API、MinIO、兼容 S3 协议的 OSS/COS/OBS 等）当作游戏库存档库管理。管理员可在 Web“S3”页添加/编辑/删除/测试连接，或在 `-libraries libraries.json` 里预置：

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

- `endpoint` 只能是 `http://` 或 `https://` 的 scheme + host[:port]，不能带路径、query 或 fragment；`prefix` 是 `layout.json` 所在的桶内 key 前缀（可空=桶根），与 LinkSave CLI 的 `remote_root` 对应，**CLI 与服务端必须使用同一个桶、同一个前缀**才能读写同一份存档。
- `region` 必填（R2 用 `auto`，AWS/B2 用实际区域，MinIO 常用 `us-east-1`）。`path_style` 取 `auto`（默认）、`on`（强制 path-style）或 `off`（强制 virtual-hosted-style）。
- 密钥来源：`secret_key_env` 指定的环境变量优先于 `secret_key`；两者都未提供时启动失败或保存连接时报错。Web 页表单新增的连接把密钥保存在 `libraries.json`（权限尽量 0600），GET 响应与页面均不回显 `secret_key`；编辑时密钥留空表示保留原值。
- 该库与 WebDAV 库一样**仅管理员可见/可管理**；普通用户仍只看到自己的本地库。`/v1/objects`（HTTP API v1）仍只操作本地 `-root`，不会代理 S3。LinkSave CLI 直接以 `kind = "s3"` 读写 S3，两边使用同一份 `layout: 2` 数据。
- 管理 API（管理员会话 + `X-LinkSave-Web: 1`）：`GET/POST /v1/web/s3`、`PATCH/DELETE /v1/web/s3/{id}`、`POST /v1/web/s3/{id}/test`（只做 HeadBucket 轻量探测，不扫描整库）。删除连接只删除配置，不删除桶内对象。
- S3 没有真正的目录与原子重命名：目录用尾斜杠零字节标记对象表示（适配器在列举时过滤），`Move`/`MoveTree` 由 CopyObject + DeleteObject 组成并带幂等重试；`RemoveTree` 递归删除前缀下对象（不支持批量 DeleteObjects 的实现自动回退逐 key DELETE）。回收站仍是应用层 `.linksave-trash/` 前缀，不依赖桶版本控制。
- 网页能力与 WebDAV 库一致：总览显示在线/只读状态、游戏/单元/文件/容量统计；库内可浏览游戏与单元、预览缩略图、下载、上传/替换 `.sav` 与 `.state`、删除到回收站并恢复、库间同步。`read_only: true` 时服务端拒绝写请求。S3 库同样使用可关闭的 SQLite 索引（默认 `linksave-server-<id>.sqlite`）。
- 限制：单个对象按单次 PUT/GET 处理（不支持 Multipart Upload，存档文件通常远小于 S3 单对象限制）；S3 的请求次数与延迟通常高于 WebDAV，建议保留索引以减少全量列举。自签/私有 CA 的 HTTPS endpoint 请放在受信任 TLS 代理后，或使用 `http://` 内网地址（注意风险）。

认证方式：

- 单管理员模式（未配置 `-users-db`）：配置了 `-username` 后，页面和 API 共用 HTTP Basic；未配置时只在回环地址允许匿名，非回环监听必须使用认证，或显式传入 `-allow-anonymous`（仅适合受控环境）。
- 多用户模式（配置 `-users-db`）：Web 页面使用登录会话，CLI/API 使用 Basic；管理员 Web 可管理所有库，普通用户只能访问自己的本地库。
- 删除/创建/停用等写请求必须携带页面自动发送的 `X-LinkSave-Web: 1`，避免跨站请求借凭据误操作。删除不可撤销，请先确认云端已有备份。

> 服务端默认监听 `127.0.0.1:8788`（仅本机访问）。需要局域网/容器访问时显式设置 `-listen 0.0.0.0:8788`，同时必须配置 `-username`/`-password` 或 `-users-db`；否则服务拒绝启动。只有在确实要做匿名服务时才显式传入 `-allow-anonymous`（或 `LINKSAVE_SERVER_ALLOW_ANONYMOUS=true`），启动日志会打印匿名可读写警告。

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

上面显式写了 `-listen 127.0.0.1:8788`，只允许本机访问。省略 `-listen` 时默认也是 `127.0.0.1:8788`；需要对外监听时必须同时配置认证，或显式选择匿名模式。

参数与环境变量：

| 参数 | 环境变量 | 默认值 |
|---|---|---|
| `-listen` | `LINKSAVE_SERVER_LISTEN` | `127.0.0.1:8788` |
| `-root` | `LINKSAVE_SERVER_ROOT` | `./linksave-data` |
| `-username` | `LINKSAVE_SERVER_USERNAME` | 空（关闭认证） |
| `-password` | `LINKSAVE_SERVER_PASSWORD` | 空 |
| `-max-body` | `LINKSAVE_SERVER_MAX_BODY` | `67108864`（64 MiB） |
| `-tls-cert` | `LINKSAVE_SERVER_CERT` | 空 |
| `-tls-key` | `LINKSAVE_SERVER_KEY` | 空 |
| `-index` | `LINKSAVE_SERVER_INDEX` | 可执行文件同目录 `linksave-server.sqlite`；`off` 关闭 |
| `-libraries` | `LINKSAVE_SERVER_LIBRARIES` | 空；WebDAV 存储库 JSON |
| `-backends` | `LINKSAVE_SERVER_BACKENDS` | 空；`-libraries` 的兼容别名 |
| `-users-db` | `LINKSAVE_SERVER_USERS_DB` | 空；设置后启用多用户 Web 登录 |
| `-users-root` | `LINKSAVE_SERVER_USERS_ROOT` | 空；默认 `<users-db 目录>/users` |
| `-allow-anonymous` | `LINKSAVE_SERVER_ALLOW_ANONYMOUS` | `false`；显式允许非回环匿名读写 |

`-tls-cert` 和 `-tls-key` 必须同时提供。公网或不可信局域网部署建议放在 TLS 终止代理之后，或直接使用这两个参数；若使用私有 CA，LinkSave 侧配置 `ca_cert`。

## Docker 镜像（GHCR）

服务端发布为多架构镜像 `ghcr.io/luguiyi/linksave-server`，同时支持 `linux/amd64` 与 `linux/arm64`，适合群晖、Unraid、威联通、VPS 等已有 Docker 的环境；飞牛 NAS 仍可使用 `.fpk`。镜像内置 Web 管理页和 CA 证书，运行时不需要额外的静态资源目录。

镜像标签跟随 `server/build/version.txt`：

- `X.Y.Z`：完整版本号（例如 `0.3.10`），生产环境建议固定使用；`/v1/health` 返回的 `version` 与之一致。
- `X.Y`：同一 minor 版本线的最新 patch。
- `latest`：最近一次发布的服务端版本。

直接运行：

```bash
docker run -d --name linksave-server --restart unless-stopped \
  -p 8788:8788 \
  -v linksave-data:/data \
  -e LINKSAVE_SERVER_USERNAME=admin \
  -e LINKSAVE_SERVER_PASSWORD='change-me-now' \
  ghcr.io/luguiyi/linksave-server:latest
```

或使用 Compose：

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
      LINKSAVE_SERVER_PASSWORD: change-me-now  # 生产环境请改用 .env 或 secrets

volumes:
  linksave-data:
```

启动后打开 `http://<主机>:8788/`。

- 容器入口固定监听 `0.0.0.0:8788`，因此必须提供认证：单管理员模式使用 `LINKSAVE_SERVER_USERNAME` / `LINKSAVE_SERVER_PASSWORD`；多用户模式追加 `-e LINKSAVE_SERVER_USERS_DB=/data/users.sqlite`（空库首次启动仍需管理员变量引导管理员，普通用户目录默认为 `/data/users`）。也可以 `-e LINKSAVE_SERVER_ALLOW_ANONYMOUS=true` 显式匿名，但只建议在受控网络使用。镜像不包含任何默认账号密码。
- `/data` 是唯一需要挂载的持久卷：存档根目录实际为 `/data/root`，SQLite 索引为 `/data/linksave-server.sqlite`，网页保存的 WebDAV/S3 库配置在 `/data/linksave-server-libraries.json`，单管理员和多用户模式都随卷持久化。也可用 `LINKSAVE_SERVER_LIBRARIES` 指向已有的库配置文件。
- 容器以 UID `10001`（`linksave`）运行；若把宿主机目录绑定到 `/data`，需确保该目录对 UID `10001` 可写。公网部署请放在 HTTPS 反向代理之后。

发布由 [`.github/workflows/release-server-image.yml`](../.github/workflows/release-server-image.yml) 负责：只有推送 `server-vX.Y.Z` tag（必须与 `build/version.txt` 一致）或手动执行 `workflow_dispatch` 时才会构建并推送；普通 PR/CI 只验证镜像能构建，不推送。发布任务使用内置 `GITHUB_TOKEN` 登录 GHCR，不需要额外密钥，通过 Buildx 推送 `X.Y.Z`、`X.Y`、`latest` 三个标签，并写入源码地址、提交修订和版本的 OCI 标签。GHCR 包首次推送后默认是私有的，维护者需要在 GitHub 的 Packages 设置里把 `linksave-server` 的可见性改为 **Public**，匿名 `docker pull` 和仓库侧栏的 Packages 展示才可用。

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

0.3.7 起，**全新安装**默认写入 `users.sqlite` / `users/` 并启用多用户模式；
“用户”页出现，但默认只创建管理员，不创建普通用户。已有安装升级时若已有
`server.env`，不会自动迁移，仍保持单管理员/HTTP Basic；需要时手动添加
`LINKSAVE_SERVER_USERS_DB` / `LINKSAVE_SERVER_USERS_ROOT` 并重启。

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

也可以增加一个 S3 兼容对象存储：

```toml
[[storage]]
id = "r2"
name = "Cloudflare R2"
kind = "s3"
app = "linksave"
url = "https://<account>.r2.cloudflarestorage.com"
remote_root = "/linksave"
s3_bucket = "linksave-saves"
s3_region = "auto"
s3_access_key = "your-access-key-id"
s3_secret_key = ""
s3_path_style = "auto"
```

```bash
LINKSAVE_S3_SECRET_KEY='your-secret-access-key' linksave sync --storage r2 ...
```

S3 字段、环境变量与 `config set` 参数见 [docs/CONFIG.md](../docs/CONFIG.md)。

## 安全与限制

- 服务端是文件服务进程：使用专用用户、专用 `-root` 运行；不要在没有认证和 TLS 的情况下暴露到公网。
- 路径穿越会被拒绝；作为对象本身的符号链接不会被跟随。`-root` 内部不应放置指向根外的符号链接（父目录由运维保证）。
- 写入使用同目录临时文件 + rename（Unix 上为原子替换；Windows 替换已有目标时有短暂窗口）。
- `move` 在同一文件系统上是原子的；`overwrite` 为真时替换目标。
- 内置管理员/普通用户两级权限（多用户模式）：管理员管理全部存储库，普通用户只能访问自己的本地库；WebDAV 库与 S3 库仅管理员可见。没有按库共享给其他用户的 ACL。
- LinkSave 仍负责 app 布局、冲突检测和备份；服务端只保存字节。
- Web 管理页可以删除指定存档单元或整游戏，删除进入回收站；生产部署请配置认证，不要匿名暴露到不可信网络。
- 配置、日志和部署由运维侧负责；Web 页只读取云端布局，不修改 `layout.json` 或 `meta.json`。

## 版本

服务端二进制有独立的 `Version`（`internal/httpapi.Version`，当前 `0.3.10`）和发布节奏。它**不会**修改 LinkSave CLI 的 `schema` / `protocol`，也不会修改 V2 云端 `layout` 或 `meta.json` schema。

## 文档

- HTTP API 详细说明：[docs/HTTP-BACKEND.md](docs/HTTP-BACKEND.md)
- OpenAPI：[api/openapi.yaml](api/openapi.yaml)
- English README：[README.en.md](README.en.md)
