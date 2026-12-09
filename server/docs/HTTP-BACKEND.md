# LinkSave HTTP Backend API v1

[中文](HTTP-BACKEND.md) | [English](HTTP-BACKEND.en.md)

本文是 LinkSave `kind = "http"` 后端的公开契约。服务端实现位于当前目录；LinkSave 只消费该 API。

## 定位

- LinkSave CLI 协议保持 `protocol: 1`。
- 云端布局保持 `layout: 2`；`meta.json` schema 保持 2。
- HTTP API 版本为 **`v1`**，与 CLI 协议版本独立。
- WebDAV 仍是默认后端；HTTP 通过 `[[storage]]` 显式启用。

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
{"ok":true,"service":"linksave-server","api":1,"version":"0.3.2"}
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
共用 HTTP Basic 认证。页面读取云端布局并在服务端聚合成以下只读 JSON：

页面查询走服务端本地的 SQLite 索引（`modernc.org/sqlite`，纯 Go）；索引默认位于
服务端可执行文件同目录，可用 `-index` 改写或 `off` 关闭，删除后会自动重建。

服务端会在 `-root`、其一层和二层子目录中寻找 `layout.json` 来定位客户端的
`remote_root`（例如 `/linksave`）；一个 `-root` 建议只放一个 LinkSave 云端。

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/v1/web/overview` | 计数、平台分布、最近更新、服务信息 |
| GET | `/v1/web/games` | 按平台 + ROM SHA-256 分组的游戏/单元列表 |
| GET | `/v1/web/game?platform=GBA&sha=...` | 单个游戏，单元额外带原始 `meta.json` |
| GET | `/v1/web/download?path=...` | 附件方式下载单个文件 |
| GET | `/v1/web/preview?path=...` | 内联图片预览（png/jpeg/webp/gif） |

写操作有两个：

```text
DELETE /v1/web/unit?platform=GBA&sha=<64 hex>&unit=state&scope=<scope>
DELETE /v1/web/game?platform=GBA&sha=<64 hex>
X-LinkSave-Web: 1
```

`unit` 删除只移除该单元目录，其它单元保留；`scope` 可省略（电池存档或
scope=none 的即时存档）。两者都缺少 `X-LinkSave-Web: 1` 时返回
`403 forbidden`，且不可撤销。页面要求输入游戏名二次确认。
服务端不提供单文件上传/覆盖：那会绕过 LinkSave 的版本、哈希和冲突校验。

## 错误

```json
{"ok":false,"error":"not_found","detail":"object not found"}
```

稳定错误码：`bad_path`、`not_found`、`conflict`、`auth`、`body_too_large`、`io`、`bad_request`、`method_not_allowed`。

LinkSave 把 `401/403` 映射为 `auth`，`404/410` 映射为缺失对象，`408` 映射为 `timeout`，其它失败映射为 `server`。

## 一致性测试

`internal/httpapi` 的 Go 测试覆盖健康检查/认证、对象生命周期、stat/list、move 冲突、删除和路径穿越拒绝。`src/http_backend.rs` 的 Rust 适配器测试使用相同 JSON 形状；`tests/e2e.sh` 用真实 `linksave` 二进制对真实服务端做端到端测试。
