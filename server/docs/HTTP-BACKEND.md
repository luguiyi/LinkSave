# LinkSave HTTP Backend API v1

[中文](HTTP-BACKEND.md) | [English](HTTP-BACKEND.en.md)

本文是 LinkSave `kind = "http"` 后端的公开契约。服务端实现位于当前目录；LinkSave 只消费该 API。

## 定位

- LinkSave CLI 协议保持 `protocol: 1`。
- 云端布局保持 `layout: 2`；`meta.json` schema 保持 2。
- HTTP API 版本为 **`v1`**，与 CLI 协议版本独立。
- WebDAV 仍是默认后端；HTTP 通过 `[[storage]]` 显式启用；S3 兼容对象存储是另一种可选后端（`kind = "s3"`，见 [docs/CONFIG.md](../../docs/CONFIG.md) §3.1）。

## URL 与路径模型

LinkSave 存储条目：

```toml
[[storage]]
id = "http"
kind = "http"
url = "https://sync.example.com/v1"
remote_root = "/linksave"
```

`url` 是 API 根（包含 `/v1`）。`remote_root` 是对象命名空间；客户端通过 `path` query 参数发送 `<remote_root>/<rel>`，服务端把它映射到自己的 `-root` 下。

示例：`url=https://sync.example.com/v1`、`remote_root=/linksave`，对象 `GBA/<sha>/state/resume.state` 对应：

```text
GET https://sync.example.com/v1/objects?path=linksave%2FGBA%2F...%2Fresume.state
```

## 认证

HTTP Basic。`-username` 为空时服务端关闭认证；默认监听 `0.0.0.0:8788`，匿名模式只适合可信局域网。LinkSave 发送配置的 `username`/`password`，不会把凭据写入日志。

## 端点

### `GET /v1/health`

返回 `200`：

```json
{"ok":true,"service":"linksave-server","api":1,"version":"0.3.8"}
```

LinkSave 用它作为 `probe()`。

### `GET /v1/objects?path=PATH`

返回原始对象字节。`404` 表示不存在；`409` 表示该路径是目录。

查询标记：

- `stat=1`：返回单个 entry：

  ```json
  {"name":"resume.state","is_dir":false,"size":1234,"modified":"2026-12-09T12:00:00Z"}
  ```

- `list=1`：返回目录列表：

  ```json
  {"entries":[{"name":"state","is_dir":true,"size":0}]}
  ```

### `PUT /v1/objects?path=PATH`

请求体是原始字节。父目录必须存在；服务端使用临时文件 + rename 写入（Unix 原子替换；Windows 替换已有目标时有短暂窗口）。`201` 创建，`204` 替换，`409` 父目录缺失，`413` 超过限制。

### `DELETE /v1/objects?path=PATH`

`204` 删除，`404` 不存在。目录必须为空。

### `POST /v1/objects/mkdir?path=PATH`

创建目录及父目录。`201` 创建，`204` 已存在。

### `POST /v1/objects/move`

```json
{"from":"linksave/GBA/a.tmp","to":"linksave/GBA/a.state","overwrite":true}
```

`200` 移动成功，`404` 源不存在，`409` 目标父目录缺失或 `overwrite=false` 时目标已存在。LinkSave 上传临时文件提交时发送 `overwrite=true`；遇到 `405/501/409` 会回退为直接 PUT（与 WebDAV 相同）。

## Web 管理页

服务端在 `/` 提供内嵌的单页管理页（HTML/CSS/JS 编译期嵌入二进制），与 API
共用 HTTP Basic 认证。页面以“存储库总览 + 分库页面”管理本地 `-root`，也可以通过
`-libraries libraries.json` 同时管理多个 WebDAV 云端；本地库始终存在。

页面查询走 SQLite 索引（`modernc.org/sqlite`，纯 Go）；本地索引默认位于服务端
可执行文件同目录，WebDAV 库默认使用同目录的 `linksave-server-<id>.sqlite`。
可用 `-index` 改写本地索引，或设为 `off` 关闭；每个库可在 JSON 中用 `index` 覆盖。
索引是派生缓存，删除后会重建。

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/v1/web/session` | 当前会话/认证模式（公开） |
| POST | `/v1/web/login` | 用户名密码登录，设置会话 cookie（公开） |
| POST | `/v1/web/logout` | 退出并销毁会话 |
| GET | `/v1/web/libraries` | 列出当前用户可见的存储库、统计和状态 |
| GET | `/v1/web/libraries/{id}/overview` | 指定库的计数、平台分布、最近更新、服务信息 |
| GET | `/v1/web/libraries/{id}/sync` | 可同步目标库、源库存档和目标冲突标记 |
| POST | `/v1/web/libraries/{id}/sync` | 复制/覆盖选中存档；覆盖前目标旧单元入回收站 |
| GET | `/v1/web/libraries/{id}/games` | 指定库的游戏/单元列表 |
| GET | `/v1/web/libraries/{id}/game?platform=GBA&sha=...` | 指定库的单个游戏，含原始 `meta.json` |
| GET | `/v1/web/libraries/{id}/download?path=...` | 下载指定库文件 |
| GET | `/v1/web/libraries/{id}/preview?path=...` | 内联缩略图（png/jpeg/webp/gif） |
| POST | `/v1/web/libraries/{id}/sav?platform=GBA&sha=...` | 上传/替换电池存档 |
| POST | `/v1/web/libraries/{id}/state?platform=GBA&sha=...&scope=...` | 上传/替换即时存档 |
| GET | `/v1/web/libraries/{id}/trash` | 回收站列表 |
| GET | `/v1/web/libraries/{id}/trash/download?name=...` | 回收站条目 zip 下载 |
| DELETE | `/v1/web/libraries/{id}/trash?name=...` | 永久删除回收站条目 |
| DELETE | `/v1/web/libraries/{id}/unit?platform=GBA&sha=...&unit=state&scope=...` | 删除指定单元到回收站 |
| DELETE | `/v1/web/libraries/{id}/game?platform=GBA&sha=...` | 删除整游戏到回收站 |
| GET | `/v1/web/users` | 管理员列出用户 |
| POST | `/v1/web/users` | 管理员创建普通用户并自动分配本地库 |
| PATCH | `/v1/web/users/{username}` | 管理员重置密码/停用/启用用户 |
| GET | `/v1/web/webdav` | 管理员列出 WebDAV 连接配置（不含密码） |
| POST | `/v1/web/webdav` | 管理员添加 WebDAV 连接 |
| PATCH | `/v1/web/webdav/{id}` | 管理员编辑 WebDAV 连接 |
| POST | `/v1/web/webdav/{id}/test` | 管理员测试连接：只对远端根目录做 PROPFIND |
| DELETE | `/v1/web/webdav/{id}` | 管理员删除连接配置，不删除远端数据 |
| GET | `/v1/web/s3` | 管理员列出 S3 连接配置（不含 `secret_key`） |
| POST | `/v1/web/s3` | 管理员添加 S3 兼容对象存储库连接并持久化 |
| PATCH | `/v1/web/s3/{id}` | 管理员编辑 S3 连接（`secret_key` 留空保留原值） |
| POST | `/v1/web/s3/{id}/test` | 管理员测试连接：只做 HeadBucket 轻量探测，不扫描整库 |
| DELETE | `/v1/web/s3/{id}` | 管理员删除连接配置，不删除桶内数据 |

v0.0.7 的 `/v1/web/overview`、`/v1/web/games` 等旧接口保留为兼容别名，支持
`backend=<id>`；不传时使用 `local`。管理页本身使用库作用域接口，不再有全局
“当前后端”切换。写操作还需请求头 `X-LinkSave-Web: 1`；只读库会返回
`403 read_only`。

配置 `-users-db` 后进入多用户模式：Web 使用会话 cookie，CLI 继续使用 Basic；
管理员能看到所有用户本地库 + WebDAV，普通用户只能看到并访问自己的本地库。
`/v1/objects` 对普通用户绑定自己的库，管理员绑定管理员 `-root`；浏览器会话
只允许对 `/v1/objects` 做 GET/HEAD。密码/用户/会话存独立的持久 SQLite，
索引仍只是派生缓存。

管理员也可以在 Web“WebDAV”页直接添加/编辑/删除连接，不需要手改 JSON 或重启。
配置会写回 `-libraries` 文件；未指定时为 `<users-db 目录>/linksave-server-libraries.json`
（无 users DB 时为 `-root` 父目录同名文件）。网页新增连接保存的是服务端配置文件中
的密码，API 不返回密码；配置文件应限制为服务端可读（0600）。删除连接只删除配置，
不会删除 WebDAV 上的存档。

管理员还可以在 Web“S3”页添加/编辑/删除/测试 S3 兼容对象存储库连接，格式与行为见
[server/README.md](../README.md) 的“S3 兼容对象存储库”一节。S3 库与 WebDAV 库一样
只对管理员可见、可管理；配置端点只支持 `libraries.json`/网页管理，不支持外部 HTTP 库。
S3 连接与 WebDAV 连接共用同一份 `-libraries` 文件，编辑一种连接不会丢失另一种。
`/v1/objects`（HTTP API v1）仍只操作本地 `-root`，不会代理 S3 库。

上传限制：

- 电池存档只接受 `.sav`，目标游戏必须已存在；没有 `sav` 单元时会补建。
- 即时存档只接受单文件 `.state` 或 linkSlot 环状 zip（必须含 `resume.state`，
  时间戳 `.state` 与对应 `.png` 成对）；目标单元必须已存在。
- 补即时存档单元时用 `template=<已有 state 单元路径>` 复制 `core` /
  `state_format` / `ring.max`，不会凭空创建新的 state lane。
- 服务端重新计算文件哈希和 `aggregate_hash`，`version` 递增，最后写
  `meta.json`；旧单元/旧版本移到该库根目录的隐藏 `.linksave-trash/`。
- 回收站不参与 LinkSave 同步；但删除不是 tombstone，仍有本地存档的设备
  下次同步可能重新推送。

示例 `libraries.json` 见 `configs/libraries.example.json`；旧 `backends.json`
格式仍兼容（见 `configs/backends.example.json`）。

## 错误

```json
{"ok":false,"error":"not_found","detail":"object not found"}
```

稳定错误码：`bad_path`、`not_found`、`library_not_found`、`conflict`、`auth`、`body_too_large`、`io`、`bad_request`、`method_not_allowed`。

LinkSave 把 `401/403` 映射为 `auth`，`404/410` 映射为缺失对象，`408` 映射为 `timeout`，其它失败映射为 `server`。

## 一致性测试

`internal/httpapi` 的 Go 测试覆盖健康检查/认证、对象生命周期、stat/list、move 冲突、删除和路径穿越拒绝。`src/http_backend.rs` 的 Rust 适配器测试使用相同 JSON 形状；`tests/e2e.sh` 用真实 `linksave` 二进制对真实服务端做端到端测试。
