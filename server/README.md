# linksave-server

[中文](README.md) | [English](README.en.md)

`linksave-server` 是 LinkSave 的**可选 HTTP 后端**。它是一个自包含的 Go 对象服务，只负责文件级对象 I/O；V2 云端布局、版本仲裁、缓存和冲突处理仍然由 LinkSave 客户端负责。

它不是 WebDAV 服务端，也不会替代现有 WebDAV 部署。LinkSave 的默认后端仍然是 `kind = "webdav"`，HTTP 是显式可选项。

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

`path` 是相对服务端 `-root` 的斜杠路径，不能包含绝对路径、`..`、空路径段或控制字符。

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

`-tls-cert` 和 `-tls-key` 必须同时提供。公网或不可信局域网部署建议放在 TLS 终止代理之后，或直接使用这两个参数；若使用私有 CA，LinkSave 侧配置 `ca_cert`。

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
- 路径穿越会被拒绝；普通对象不会跟随符号链接。
- 写入使用同目录临时文件 + rename。
- `move` 在同一文件系统上是原子的；`overwrite` 为真时替换目标。
- 没有内置多用户 ACL。一个部署使用一个账号，或按存储根隔离。
- LinkSave 仍负责 app 布局、冲突检测和备份；服务端只保存字节。
- 不内置 Web UI；配置、日志和部署由运维侧负责。

## 版本

服务端二进制有独立的 `Version`（`internal/httpapi.Version`）和发布节奏。它**不会**修改 LinkSave CLI 的 `schema` / `protocol`，也不会修改 V2 云端 `layout` 或 `meta.json` schema。

## 文档

- HTTP API 详细说明：[docs/HTTP-BACKEND.md](docs/HTTP-BACKEND.md)
- OpenAPI：[api/openapi.yaml](api/openapi.yaml)
- English README：[README.en.md](README.en.md)
