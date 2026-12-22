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

HTTP Basic；配置 `-users-db` 时也接受用户数据库认证。默认只监听 `127.0.0.1:8788`；未配置认证时非回环监听会被拒绝，只有显式使用 `-allow-anonymous`（或 `LINKSAVE_SERVER_ALLOW_ANONYMOUS=true`）才允许匿名读写。LinkSave 发送配置的 `username`/`password`，不会把凭据写入日志。

## 端点

### `GET /v1/health`

返回 `200`：

```json
{"ok":true,"service":"linksave-server","api":1,"version":"0.3.10"}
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

**活动存档单元保护**：直接覆盖已有 `meta.json` 的单元目录内的载荷或清单会返回 `409 use_atomic_move`。LinkSave 客户端仍使用原协议：先 PUT `<name>.linksave-tmp.<token>` 临时对象，再 MOVE 到目标名。服务端会把这些临时对象放入隐藏暂存区；载荷文件暂存后活动单元不变，只有 `meta.json` 的 MOVE 才会校验整单元并原子发布。中断时旧版保持可读；两个客户端基于同一旧版交错提交时，后提交者返回 `409 stale_base`，不会破坏先提交者的数据与清单。

### `DELETE /v1/objects?path=PATH`

`204` 删除，`404` 不存在。目录必须为空。

### `POST /v1/objects/mkdir?path=PATH`

创建目录及父目录。`201` 创建，`204` 已存在。

### `POST /v1/objects/move`

```json
{"from":"linksave/GBA/a.tmp","to":"linksave/GBA/a.state","overwrite":true}
```

`200` 移动成功，`404` 源不存在，`409` 目标父目录缺失或 `overwrite=false` 时目标已存在。LinkSave 上传临时文件提交时发送 `overwrite=true`。对 `.linksave-tmp.<token>` 源文件的 MOVE 按上节的整单元暂存协议处理；目标基准已变化时返回 `409 stale_base`，客户端不应回退为直接覆盖活动清单。普通路径移动仍沿用原语义。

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
| GET | `/v1/web/libraries/{id}/sync` | 可同步目标库、源库存档、目标冲突标记及 `source_revision`/`target_revision` |
| POST | `/v1/web/libraries/{id}/sync` | 校验源字节并暂存发布；每个 item 必须带预览 revision，陈旧确认返回 `409 stale_confirmation`，失败项返回 `207`/`ok=false` |
| GET | `/v1/web/libraries/{id}/games` | 指定库的游戏/单元列表 |
| GET | `/v1/web/libraries/{id}/game?platform=GBA&sha=...` | 指定库的单个游戏，含原始 `meta.json` |
| GET | `/v1/web/libraries/{id}/download?path=...` | 下载指定库文件 |
| GET | `/v1/web/libraries/{id}/preview?path=...` | 内联缩略图（png/jpeg/webp/gif） |
| POST | `/v1/web/libraries/{id}/sav?platform=GBA&sha=...` | 上传/替换电池存档 |
| POST | `/v1/web/libraries/{id}/state?platform=GBA&sha=...&scope=...` | 上传/替换即时存档 |
| GET | `/v1/web/libraries/{id}/trash` | 回收站列表 |
| GET | `/v1/web/libraries/{id}/trash/download?name=...` | 回收站条目 zip 下载 |
| POST | `/v1/web/libraries/{id}/trash/restore` | 校验回收站备份并恢复为当前库新版本（整游戏删除目标不存在时恢复整游戏） |
| DELETE | `/v1/web/libraries/{id}/trash?name=...` | 永久删除回收站条目 |
| GET | `/v1/web/libraries/{id}/history?platform=...&sha=...&unit=...&scope=...` | 列出单元不可变历史快照 |
| POST | `/v1/web/libraries/{id}/history/restore` | 将历史快照发布为新版本，保留恢复前版本并校验目标 revision |
| POST | `/v1/web/libraries/{id}/history/pin` | 固定或取消固定某个历史快照（固定版本不参与清理） |
| POST | `/v1/web/libraries/{id}/history/prune` | 按 `keep_last`、`max_age_days`、`max_bytes` 清理历史；支持 `dry_run`，固定版本和最新已验证副本始终保留 |
| GET | `/v1/web/libraries/{id}/verify` | 按实际字节重算活动单元与历史快照的 SHA-256/清单，返回健康状态和问题列表（不自动修改数据） |
| GET | `/v1/web/libraries/{id}/conflicts` | 列出活动单元内保留的 `.conflict.*` 云端冲突备份及完整性/可恢复状态 |
| POST | `/v1/web/libraries/{id}/conflicts/restore` | 将清单完整且字节复验通过的冲突备份发布为当前库新版本并保留旧当前档 |
| GET | `/v1/web/libraries/{id}/export` | 导出当前活动存档、历史快照、冲突备份和 layout 的 ZIP 归档（排除回收站、事务/临时/审计目录） |
| POST | `/v1/web/libraries/{id}/import` | 向空存储库导入上述归档（上限 1 GiB）；写入后逐个校验活动单元和历史快照，失败自动回滚，不覆盖已有游戏 |
| GET | `/v1/web/libraries/{id}/audit?limit=...` | 读取写入类操作审计事件（默认 100 条，最大 1000，按时间倒序；不含凭据） |
| POST | `/v1/web/libraries/{id}/local-conflicts/inspect` | 上传 CLI `conflicts export` 生成的 `.tar` 恢复包，校验格式/路径/文件大小与 SHA-256 后返回条目元数据（不写入数据） |
| POST | `/v1/web/libraries/{id}/local-conflicts/restore?entry_id=&platform=&sha=&unit=&scope=&expected_target_revision=` | 重新校验恢复包，按当前云端 meta 模板把选中本机冲突副本发布为新版本（保留旧当前版本与隐藏历史目录；目标单元必须已存在，过期 revision 返回 `409 stale_confirmation`） |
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
- 服务端重新计算文件哈希和 `aggregate_hash`，先写入隐藏暂存区并回读校验，再通过事务切换当前单元；`version` 递增，旧单元/旧版本移到该库根目录的隐藏 `.linksave-trash/`。失败或中断时旧单元保持原位可读。
- 每次服务端成功替换旧版前会写入独立历史快照（完整字节+清单+校验记录，位于隐藏 `.linksave-server/history/`）；`/history/restore` 始终生成目标库新版本并保留当前档，撤销恢复同样生成新版本。
- 历史列表对每个快照返回 `compatibility`（`compatible`/`incompatible`/`unknown`），比较快照与当前单元的 `core`/`state_format`；恢复接口也执行同样校验并拒绝不兼容即时存档。即时存档与电池存档仍是独立单元，不承诺成对恢复。
- 跨库导入在目标库按 `目标当前版本 + 1` 递增（目标无单元时为 1），并把来源库 ID/名称、源版本、源清单摘要、导入时间写入 `meta.json` 的 `imported_from`，不再直接复制源版本号。
- 回收站记录扩展游戏名、平台/ROM 哈希、单元/作用域、版本、设备、文件数/字节数、删除原因、元数据摘要及完整性标记；`/trash/restore` 先校验实际字节，存在当前单元时以新版本发布并保留旧当前档，整游戏恢复仅在目标游戏不存在时执行。
- 回收站不参与 LinkSave 同步；但删除不是 tombstone，仍有本地存档的设备
  下次同步可能重新推送。

示例 `libraries.json` 见 `configs/libraries.example.json`；旧 `backends.json`
格式仍兼容（见 `configs/backends.example.json`）。

## 错误

```json
{"ok":false,"error":"not_found","detail":"object not found"}
```

稳定错误码：`bad_path`、`not_found`、`library_not_found`、`conflict`、`auth`、`body_too_large`、`io`、`bad_request`、`method_not_allowed`，以及多端提交相关错误 `stale_confirmation`、`stale_base`、`use_atomic_move`、完整性错误 `integrity_mismatch`。

LinkSave 把 `401/403` 映射为 `auth`，`404/410` 映射为缺失对象，`408` 映射为 `timeout`，其它失败映射为 `server`。

## 一致性测试

`internal/httpapi` 的 Go 测试覆盖健康检查/认证、对象生命周期、stat/list、move 冲突、删除和路径穿越拒绝。`src/http_backend.rs` 的 Rust 适配器测试使用相同 JSON 形状；`tests/e2e.sh` 用真实 `linksave` 二进制对真实服务端做端到端测试。
