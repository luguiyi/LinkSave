# LinkSave 配置说明

面向调用方/前端。LinkSave 的配置是 TOML 文件；除 `config init` / `config set` 外只读。

配套文档：

- 机器接口（JSON/退出码/事件）：[PROTOCOL.md](PROTOCOL.md)
- 从零接入流程：[QUICKSTART.md](QUICKSTART.md)

---

## 1. 文件位置与加载顺序

| 项 | 规则 |
|---|---|
| 存档根目录 `<root>` | `--root <DIR>`，否则环境变量 `LINKSAVE_ROOT`，否则 `SLOT_ROOT`，否则 `/mnt/sdcard` |
| 私有数据目录 `<data-dir>` | `--data-dir <DIR>`，否则 `<root>/linksave`。相对路径按 `<root>` 解析 |
| 主配置 | `--config <FILE>`，否则 `<data-dir>/Config/config.toml` |
| 多套同步方式 | 主配置里的 `active` + `[[storage]]`（推荐）；旧格式 `storages.toml`（可选，兼容） |
| 设备 ID 缓存 | `<data-dir>/Config/device.txt`（由 LinkSave 生成） |
| 同步缓存 / 锁 / 电池工作区 | `<data-dir>/Config/{cache/,linksave.lock,work/}` |
| 默认日志 / 级别文件 | `<data-dir>/Logs/linksave.log`；级别缺省读 `<data-dir>/Config/log_level.txt` |

`--data-dir` 只搬 LinkSave 自己的书本账；公共存档目录由 profile 决定（`generic` 为 `states/`/`saves/`/`roms/`，`linkslot` 为 `States/`/`Saves/`/`Games/`），云端布局不变。文件在目录内的相对位置与文件名也不变。

加载顺序：

1. 解析 `config.toml`；
2. 若主配置有 `[[storage]]`，用顶层 `active` 指定的条目覆盖 `[webdav]`；
3. 否则若同目录存在非空 `storages.toml`，用其中 `active` 条目覆盖 `[webdav]`（旧格式兼容）；
4. 环境变量 `LINKSAVE_WEBDAV_PASSWORD` 覆盖当前 `[webdav].password`；
5. 校验并归一化字段。

配置文件缺失、TOML 非法或字段校验失败都会返回**退出码 3（配置错误）**，并提示
`linksave config init`。未知键会被忽略（没有 `deny_unknown_fields`），所以拼错的可选键不会报错，只会使用默认值。

哪些命令需要配置：

| 命令 | 是否需要 `config.toml` |
|---|---|
| `sync` / `push` / `pull` / `status` | 需要（`status --offline` 也需要，用于判断缓存属于哪个云端目标） |
| `config show` / `config set` / `cache query` / `migrate` | 需要 |
| `remote batch` | 需要（配置加载失败时退出 3） |
| `resolve` | 不强制；配置存在时只读取 `[device].id` |
| `version` / `help` / `config init` | 不需要 |

---

## 2. `config.toml` 字段

### `[webdav]`

> 旧格式。新配置推荐用 §3 的顶层 `active` + `[[storage]]`；两者同时存在时 `[[storage]]` 优先。

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `kind` | string | `""` | `webdav`、`http`、`s3` 或 `lan`；空值等同 `webdav`。HTTP 只用于自建 `linksave-server`；S3 字段见 §3.1，LAN 字段见 §3.2。 |
| `url` | string | 无（必填） | 只支持 `http://` / `https://`；不能包含 query、fragment 或 `user:pass@`；base path 末尾的 `/` 会被去掉。默认构建不支持 HTTPS（需要 `tls-rustls`），否则退出码 3。 |
| `app` | string | `""` | 云端 `layout.json` 的 `app`；空 = 构建默认 `linksave`。linkSlot 部署必须显式写 `app = "linkSlot"`；同一云端的所有前端必须一致。 |
| `remote_root` | string | `"/linkSlot"` | 拼在 `url` 之后的云端根目录。允许为空（表示服务器根）；归一化成 `/a/b`；不能含 `\`、`?`、`#`、控制字符或 `.`/`..` 路径段。 |
| `username` | string | `""` | 允许匿名（用户名和密码都为空）；`password` 非空时不能为空。 |
| `password` | string | `""` | 明文写入 FAT32 卡；建议留空并用 `LINKSAVE_WEBDAV_PASSWORD`。 |
| `ca_cert` | string | `""` | 私有 CA / 自签证书的 PEM 文件路径；非空且 `insecure=false` 时必须是存在且可读的文件。 |
| `insecure` | bool | `false` | 仅调试：禁用 TLS 证书校验；启用时加载配置会打警告。 |

`url` 的 base path 按配置原样使用（请自行做百分号编码）；LinkSave 只负责把各路径段拼接并编码。

### `[device]`

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `id` | string | `""` | 显式指定设备 ID；非空时原样使用。留空时自动生成，见 §5。 |

### `[sync]`

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `timeout_secs` | 整数 | `20` | 单次 HTTP 请求超时，`1..=600`。 |
| `retries` | 整数 | `2` | 可重试错误（连接失败/超时/5xx）的重试次数，`0..=5`。 |
| `keep_remote` | bool | `false` | `false`：push 成功后 best-effort 清理云端已不在新 `meta.json` 里的旧数据文件；`true`：保留。 |

### `[profile]`

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `default` | string | `""` | 默认 profile：内置名（`linkslot`/`generic`）或 profile 文件路径；空 = 内置 `generic`。 |
| `path` | string | `""` | profile 文件路径；非空时优先于 `default`。相对路径按配置文件所在目录解析。 |

优先级：`--profile` / `LINKSAVE_PROFILE` ＞ 显式 `--models-file`/`--layout` ＞ `[profile] path` ＞ `[profile] default` ＞ 内置 `generic`。显式 `--models-file`/`--layout` 是 legacy 别名，会在未给 `--profile` 时覆盖配置里的默认 profile；只给 `--models-file` 时仍使用 legacy linkSlot 本地布局。

### `[identity]`

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `user_agent` | string | `""` | 远端请求的 `User-Agent`（WebDAV/HTTP/S3）；空 = `linksave/<版本>`。优先级：`--user-agent` ＞ `LINKSAVE_USER_AGENT` ＞ 本字段 ＞ 默认。 |

### `[log]`

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `file` | string | `""` | 日志文件；空 = `<data-dir>/Logs/linksave.log`。相对路径按 `<data-dir>` 解析；`none`/`off`/`-` 可关闭文件日志。 |
| `level` | string | `""` | `error`/`warn`/`info`/`debug`；空 = 读 `<data-dir>/Config/log_level.txt`，再缺省 `info`。非法值在加载配置时报错（退出码 3）。 |

优先级：`--log-file`/`--log-level` ＞ `LINKSAVE_LOG_FILE`/`LINKSAVE_LOG_LEVEL` ＞ `[log]` ＞ 旧 `log_level.txt` ＞ 默认。

### 完整示例

```toml
# 当前同步方式（对应下面 [[storage]] 的 id）
active = "default"

[[storage]]
id = "default"
name = "默认"
kind = "webdav"
app = "linksave"      # linkSlot 部署写 "linkSlot"；同一云端所有前端一致
url = "https://nas.example.com/dav"
remote_root = "/linkSlot"
username = "rg34xx"
password = ""          # 建议用 LINKSAVE_WEBDAV_PASSWORD
ca_cert = ""           # 私有 CA / 自签证书的 PEM 路径
insecure = false       # 仅调试

[device]
id = ""                # 留空则自动生成

[sync]
timeout_secs = 20
retries = 2
keep_remote = false

[profile]
default = ""           # 空 = generic；可写 linkslot / generic / 文件路径
path = ""              # 非空时优先于 default

[identity]
user_agent = ""        # 空 = linksave/<版本>

[log]
file = ""              # 空 = <data-dir>/Logs/linksave.log
level = ""             # 空 = log_level.txt -> info
```

`linksave config init` 会生成带注释的同结构模板；它不会覆盖已有文件，除非加 `--force`。

---

## 3. 多套同步方式：`active` + `[[storage]]`

推荐直接写进主配置：顶层 `active` 指定条目 id，`[[storage]]` 声明每个同步目标。条目里的 `kind`/`url`/`remote_root`/`username`/`password`/`ca_cert`/`insecure` 语义与旧 `[webdav]` 相同；`kind = "s3"` 额外使用 §3.1 的 `s3_*` 字段。

```toml
active = "work"

[[storage]]
id = "home"
name = "家里"
kind = "webdav"
url = "http://home.example/dav"
remote_root = "/linkSlot"
username = "u1"
password = "p1"
ca_cert = ""
insecure = false

[[storage]]
id = "work"
name = "公司"
kind = "webdav"
url = "https://work.example/dav"
remote_root = "/linkSlot"
username = "u2"
password = "p2"

[[storage]]
id = "http"
name = "LinkSave HTTP"
kind = "http"
url = "http://127.0.0.1:8788/v1"
remote_root = "/linkSlot"
username = "alice"
password = "secret"

[[storage]]
id = "r2"
name = "Cloudflare R2"
kind = "s3"
app = "linksave"
url = "https://<account>.r2.cloudflarestorage.com"   # S3 endpoint，不含路径
remote_root = "/linksave"                             # 桶内 key 前缀，可空=桶根
s3_bucket = "linksave-saves"
s3_region = "auto"
s3_access_key = "your-access-key-id"
s3_secret_key = ""                                    # 建议用 LINKSAVE_S3_SECRET_KEY
s3_session_token = ""
s3_path_style = "auto"
```

`linksave config init` 生成的模板就是这个形状；`config set --url/--user/--password-stdin/--remote-root/--kind` 会改**当前 active 条目**，`config set --active <id>` 改顶层 `active`。命令行可用 `--storage <id>` 临时选择非 active 条目；不传时使用 `active`。

> 旧 `storages.toml` 兼容限制：当主配置没有 `[[storage]]`、仍使用 sidecar 时，`config set` 的 URL/用户/密码/remote_root/kind/app 等 WebDAV 字段写的是 `[webdav]`，而 LinkSave 实际优先读 sidecar；这些字段应直接编辑 sidecar，或先把 sidecar 迁移到主配置 `[[storage]]`。`--active` 会正确修改 sidecar 的 active。

旧格式 `storages.toml`（与 `config.toml` 同目录）仍然可用：主配置没有 `[[storage]]` 时才会读取它；两者同时存在时主配置优先。

规则：

| 项 | 约定 |
|---|---|
| `id` | 1–32 字符，仅 `a-z` `0-9` `-`，首字符必须是字母或数字；不能重复。 |
| `name` | 1–64 字符；不能重复。 |
| `active` | 必须指向存在的条目；支持 `kind = "webdav"`、`kind = "http"`、`kind = "s3"` 与 `kind = "lan"`（空值等同 webdav）。`lan` 需要 `lan-sync` 构建。 |
| 条目字段 | `kind`、`app`、`url`、`remote_root`、`username`、`password`、`ca_cert`、`insecure`；HTTP 的 `url` 指向 `linksave-server` API 根（含 `/v1`）；S3 另有 `s3_*` 字段；LAN 另有 `lan_*` 字段（§3.2）。 |
| 其它条目 | 会出现在 `config show` 的 `storages` 里；同步使用 active，`--storage <id>` 可临时选择；`remote batch` 的 `storage` 字段也可以按 id 选择。 |
| 缺省 | 没有 `[[storage]]` 也没有旧 sidecar 时，`config show` 只返回一条合成的 `default`（来自 `[webdav]`）。 |
| 密码环境变量 | `LINKSAVE_WEBDAV_PASSWORD` 只覆盖 active 的非 LAN 条目；其它条目的密码保持文件里的值。S3 使用独立的 `LINKSAVE_S3_*` 环境变量（见 §3.1）；LAN 只使用 `LINKSAVE_LAN_TOKEN`（覆盖所有 `kind="lan"` 条目的 token，见 §3.2），永远不会读取 WebDAV 密码变量。 |

`remote_root` 留空时回落到 `/linkSlot`。

### HTTP 后端（可选）

`kind = "http"` 使用独立的 Go 服务端 [server/README.md](../server/README.md)：

- `url` 是 API 根，例如 `http://127.0.0.1:8788/v1`；
- `remote_root` 仍是对象命名空间，例如 `/linkSlot`；
- 认证使用 HTTP Basic（`username`/`password`）；
- 服务端存储的仍是 LinkSave V2 布局，CLI 的 `protocol: 1` 不变；
- 默认/不指定 `kind` 时仍是 WebDAV。

服务端可用 `server/` 下的 `go build` 构建；OpenAPI 在 [server/api/openapi.yaml](../server/api/openapi.yaml)。

### 3.1 S3 兼容对象存储（`kind = "s3"`）

支持 AWS S3、Cloudflare R2、Backblaze B2（S3 API）、MinIO 及兼容 S3 协议的对象存储。云端仍使用 LinkSave V2 布局（`layout: 2`、同一份 `meta.json`），CLI 的 `protocol: 1` 不变：

| 字段 | 必填 | 默认 | 说明 |
|---|---|---|---|
| `url` | 是 | — | S3 endpoint，只能是 `http://` / `https://` 的 scheme + host[:port]，**不能带路径、query 或 fragment**。 |
| `remote_root` | 否 | 现有规则（模板 `/linkSlot`） | 桶内 key 前缀（即 `layout.json` 所在位置），可空表示桶根；S3 推荐写 `/linksave` 或留空。 |
| `s3_bucket` | 是 | — | 桶名；不含 `/`、空白或控制字符。 |
| `s3_region` | 是 | — | 签名区域。R2 写 `auto`；AWS/B2 写实际区域（如 `us-east-1`、`us-west-004`）；MinIO 常用 `us-east-1`。 |
| `s3_access_key` | 是* | — | Access Key ID；可由环境变量提供。 |
| `s3_secret_key` | 是* | — | Secret Access Key；可由环境变量提供。 |
| `s3_session_token` | 否 | `""` | 临时凭据 token；非空时随请求发送 `x-amz-security-token` 并参与签名。 |
| `s3_path_style` | 否 | `auto` | `auto`：AWS 域名用 virtual-hosted-style，自定义 endpoint/IP/localhost 用 path-style；`on` 强制 path-style；`off` 强制 virtual-hosted-style。 |
| `ca_cert` / `insecure` | 否 | 沿用现有 | TLS 私有 CA / 调试禁用校验，与 WebDAV 语义一致；HTTPS 仍需带 `tls-rustls` 的构建。 |

- `*` `s3_access_key` 与 `s3_secret_key` 必须通过配置文件或环境变量提供其一。环境变量覆盖文件值：`LINKSAVE_S3_ACCESS_KEY`、`LINKSAVE_S3_SECRET_KEY`、`LINKSAVE_S3_SESSION_TOKEN`，对所有 `kind = "s3"` 条目生效；**不会**回退读取 `LINKSAVE_WEBDAV_PASSWORD` 等 WebDAV 变量。
- `kind = "s3"` 时 `username`/`password` 不参与鉴权（加载配置会给出警告），请使用 `s3_*` 字段。
- `s3_path_style` 取值只能是 `auto` / `on` / `off`（空值等同 `auto`）。`off` 需要域名 endpoint，不能对 IP 使用。
- 目录用尾斜杠零字节目录标记对象表示，适配器在列举/统计时自动过滤；`Move` 是 `CopyObject + DeleteObject`，不是跨对象的原子事务；单个对象上限遵循 S3 单次 PUT 限制（存档场景足够）。
- 配置示例（MinIO 常用 `path_style = "on"`；R2 用 `region = "auto"`）：

```toml
[[storage]]
id = "minio"
name = "家里 MinIO"
kind = "s3"
app = "linksave"
url = "http://192.168.1.10:9000"
remote_root = "/linksave"
s3_bucket = "linksave"
s3_region = "us-east-1"
s3_access_key = "minioadmin"
s3_secret_key = ""              # 建议用 LINKSAVE_S3_SECRET_KEY
s3_path_style = "on"
```

```bash
export LINKSAVE_S3_SECRET_KEY='your-secret-access-key'
linksave sync --storage minio --platform GBA --game "合金弹头" --json
```

### 3.2 局域网同步（`kind = "lan"`）

由带 `lan-sync` feature 的 CLI 内置临时 HTTPS host 提供局域网同步。通常不需要手写本节字段：由 `linksave lan join`（guest）和 `linksave lan host` 的 `lan-self` 自动维护；不建议用 `config set` 修改 LAN 凭据（重配用 `lan join --replace`）。

```toml
[[storage]]
id = "lan-1a2b3c4d"
name = "A的掌机"
kind = "lan"
app = "linksave"
url = "https://192.168.1.23:47800/v1"   # 最近一次配对可达地址；IP/端口可变
remote_root = ""                        # LAN 固定为空
username = "dev_9b2c8f10a1b2c3d4"       # host 分配的 device_id
password = ""                           # 可留空，用 LINKSAVE_LAN_TOKEN 注入
lan_host_id = "lh_3f9a1c2d4e5f6071"
lan_hub_id = "hub_7c21a9b0c1d2e3f4a5b6c7d8e9f0a1b2"
lan_spki_sha256 = "<64 位小写 hex>"
```

| 字段 | 必填 | 说明 |
|---|---|---|
| `kind` | 是 | 固定 `lan`；未启用 `lan-sync` 的构建加载到 LAN 条目会以配置错误（退出码 3）拒绝。 |
| `id` | 是 | 按 §3 规则；`lan join` 缺省为 `lan-<hub_id 后 8 位>`，同 id 已存在需 `--replace`（仅覆盖旧的 LAN 条目）。 |
| `app` | 是 | 与 hub `layout.json` 的 `app` 一致；由配对响应写入。 |
| `url` | 是 | 必须形如 `https://<IPv4 字面量>:<端口>/v1`；**禁止** `http://`、主机名、缺省端口、路径不是 `/v1`。IP/端口变化可更新 URL（可用发现/重扫/手动改），`target_id` 不变。 |
| `remote_root` | 是 | 必须为空字符串；hub 的 `layout.json` 位于服务根。 |
| `username` | 是 | `dev_...`，用于诊断/展示；真正认证凭据是 token。 |
| `password` | 二选一 | 每设备 256-bit 随机 token（base64url），或留空由 `LINKSAVE_LAN_TOKEN` 注入。token 明文落盘有与 WebDAV 密码相同的 FAT32 风险，建议前端/用户用环境变量。 |
| `lan_host_id` | 是 | hub 所属主机身份 `lh_...`；用于校验 `/v1/health`。 |
| `lan_hub_id` | 是 | hub 实例 id `hub_...`；用于逻辑缓存作用域和 `hub-changed` 检测。 |
| `lan_spki_sha256` | 是 | 主机公钥 SPKI DER 的 SHA-256（64 位小写 hex）；配对的唯一 TLS 信任锚。 |
| `insecure` / `ca_cert` | — | LAN 条目必须 `insecure = false` 且 `ca_cert = ""`，否则配置错误。 |

环境变量与凭据：

- `LINKSAVE_LAN_TOKEN` 覆盖所有 `kind = "lan"` 条目的 `password`；LAN 条目不读取 `LINKSAVE_WEBDAV_PASSWORD` / `LINKSLOT_WEBDAV_PASSWORD`，WebDAV/HTTP/S3 行为不变。
- `config show` 只输出 `password_set`，不输出 token；日志不记录 token、配对码、PAKE 密钥或存档内容。
- 主机侧 `devices.json` 只存 `SHA-256(token)`；`lan devices` 不输出哈希。

主机数据目录与缓存：

```text
<data-dir>/Lan/
  identity.key / identity.json   # 主机长期密钥、host_id、SPKI 指纹
  hub.json                       # hub_id / app / created_at
  devices.json                   # 已配对设备白名单（仅 token 哈希）
  hub/                           # 标准 V2 布局（layout.json + <platform>/<sha>/...）
  staging/                       # 单元事务暂存、提交日志与崩溃恢复
  host.lock                      # 单实例锁
```

- `lan host` 默认自动维护配置里的本机条目 `lan-self`（若 id 被非 LAN 条目占用则 `lan-self-<hub 后 8 位>`），并在 `devices.json` 登记一个 `is_self:true` 的本机设备记录（不占 16 台 guest 名额），通过 `https://127.0.0.1:<端口>/v1` 走完整认证 + 租约；`--no-self-enroll` 关闭。主机自己的存档仍需显式 `sync --storage lan-self`，`lan host` 不扫描/上传本地存档。
- LAN 缓存与云缓存**相互独立**：LAN 使用 `<data-dir>/Config/cache/targets/<sha256(lan:v1:<host_id>:<hub_id>)>/<sha256(unit key)>.json`，忽略 URL/端口变化；`webdav`/`http`/`s3` 继续使用原路径与匹配逻辑，旧缓存不迁移不丢失。`cache query`/`status --offline` 按当前 `--storage` 选择对应作用域。
- 云与 LAN 交替同步使用各自基线，不会互相触发 `no-cache` 或覆盖对方缓存。
- 修改 `--data-dir` 会得到独立主机身份/hub；克隆数据目录后应在副本执行 `lan reset --force`。
- `lan discover` 为 P2 可选能力，当前实现返回空列表；手动地址/配对 URI 始终可用。mDNS 结果永远不能更新 SPKI pin。

---

## 4. 环境变量

| 变量 | 作用 |
|---|---|
| `LINKSAVE_ROOT` | 缺省存档根目录（优先于 `SLOT_ROOT`）；被 `--root` 覆盖。 |
| `SLOT_ROOT` | 旧的缺省存档根目录名；被 `LINKSAVE_ROOT` 与 `--root` 覆盖。 |
| `LINKSAVE_WEBDAV_PASSWORD` | 覆盖当前 `[webdav].password`。**只要设置就覆盖，即使设成空字符串**；优先于旧名。 |
| `LINKSLOT_WEBDAV_PASSWORD` | 同上，旧名（linkSlot 卡内脚本在用）。 |
| `LINKSAVE_S3_ACCESS_KEY` | 覆盖所有 `kind = "s3"` 条目的 `s3_access_key`（**设置即覆盖**）。 |
| `LINKSAVE_S3_SECRET_KEY` | 覆盖所有 `kind = "s3"` 条目的 `s3_secret_key`（**设置即覆盖**）；不会回退读取 WebDAV 密码变量。 |
| `LINKSAVE_S3_SESSION_TOKEN` | 覆盖所有 `kind = "s3"` 条目的 `s3_session_token`。 |
| `LINKSAVE_LAN_TOKEN` | 覆盖所有 `kind = "lan"` 条目的 `password`（每设备 token）；**不会**被 WebDAV/S3 读取，WebDAV 密码变量也不会发给 LAN 主机。 |
| `LINKSAVE_LOG_FILE` | 日志文件路径；被 `--log-file` 覆盖。相对路径按 `<root>` 解析；`none` / `off` / `-` 关闭文件日志。 |
| `LINKSAVE_LOG_LEVEL` | 日志级别（`error`/`warn`/`info`/`debug`）；被 `--log-level` 覆盖。非法值是配置错误（退出码 3）。 |
| `LINKSAVE_USER_AGENT` | 远端请求的 `User-Agent`（WebDAV/HTTP/S3）；被 `--user-agent` 覆盖。缺省 `linksave/<版本>`。 |
| `LINKSAVE_MODELS_FILE` | 自定义机种/核心表；被 `--models-file` 覆盖（profile 优先）。 |
| `LINKSAVE_PROFILE` | 前端 profile 名称或文件；被 `--profile` 覆盖；缺省内置 `generic`。 |
| `LINKSAVE_LAYOUT` | 本地布局预设或布局 JSON 文件；被 `--layout` 覆盖。 |
| `LINKSAVE_DEVICE_TARGET` / `LINKSAVE_DEVICE_MODEL` | 覆盖设备身份；优先于旧的 `LINKSLOT_DEVICE_TARGET` / `LINKSLOT_DEVICE_MODEL`。 |
| `LINKSAVE_META_BUILD` / `LINKSAVE_META_FORK` | 写入云端 `meta.json` 的 `slot` 构建标记；优先于旧的 `LINKSLOT_SLOT_BUILD` / `LINKSLOT_SLOT_FORK`。 |

日志级别优先级：`--log-level` > `LINKSAVE_LOG_LEVEL` > `<data-dir>/Config/log_level.txt` > `info`。
日志文件优先级：`--log-file` > `LINKSAVE_LOG_FILE` > `<data-dir>/Logs/linksave.log`。

---

## 5. 设备 ID（`device_id`）

`device_id` 用于云端 `meta.json` 的 `device_id` 字段（多设备版本仲裁、冲突展示、扩展按设备合并）。

生成顺序：

1. `[device].id` 显式值（非空即用，原样接受）；
2. `<data-dir>/Config/device.txt` 中与当前机型前缀匹配的 ID；
3. `/etc/machine-id`（或 `/var/lib/dbus/machine-id`）派生；
4. 进程/时间随机种子派生。

自动格式：`<BASEOS_TARGET>-<8 位小写 hex>`，例如 `rg34xxsp-a1b2c3d4`。自动生成后会写入 `device.txt`。

设备身份的来源是 BaseOS 的 `/etc/baseos-release`；可用 `LINKSAVE_DEVICE_TARGET` / `LINKSAVE_DEVICE_MODEL`（旧名 `LINKSLOT_DEVICE_*` 仍可用）覆盖，或直接写 `[device].id`。

`resolve --json` 和 `config show --json` 使用**只读**版本：不写 `device.txt`，但在有 `/etc/machine-id` 的设备上与下一次同步得到的 ID 一致。

`device_id` 是**设备**标识，不是用户/账号身份；它由本机配置决定，不能作为权限或计费依据。

---

## 6. 配置命令

### `linksave config init [--force]`

在 `<root>/linksave/Config/` 下生成 `config.toml` 模板。已存在时返回 `noop`；`--force` 才覆盖。`<root>` 必须存在且是目录。

### `linksave config show [--json]`

只读返回当前生效配置，**永不包含密码或 S3 密钥**（只给 `password_set`、`s3_secret_key_set`、`s3_session_token_set`）：
LAN 条目另包含 `lan_host_id`/`lan_hub_id`/`lan_spki_sha256`，不会输出 LAN token。

```json
{"action":"config","ok":true,"result":"ok","error":"none",
 "data":{
   "device_id":"rg34xx-a1b2c3d4",
   "app":"linkSlot",
   "webdav":{"url":"https://dav…","remote_root":"/linkSlot","username":"me",
             "password_set":true,"ca_cert":"","insecure":false},
   "storages":[{"id":"default","name":"默认","kind":"webdav","app":"linkSlot","url":"https://dav…",
                "remote_root":"/linkSlot","username":"me","password_set":true,"active":true}],
   "active":"default",
   "profile":{"default":"generic","path":"","effective":"generic"},
   "identity":{"user_agent":"MyApp/1.0","user_agent_effective":"MyApp/1.0"},
   "log":{"file":"Logs/x.log","level":"debug"},
   "sync":{"timeout_secs":20,"retries":2}}}
```

### `linksave config set`

逐行修改 `config.toml`，保留注释与未涉及的键，至少指定一项：

| 参数 | 修改的字段 |
|---|---|
| `--url U` | 当前同步方式的 `url`（`[[storage]]` 的 active 条目，否则旧 `[webdav]`；空串表示禁用） |
| `--user U` | 当前同步方式的 `username` |
| `--password-stdin` | 从 stdin 读密码写入当前同步方式的 `password`（不接受 argv；去掉末尾换行；空密码报错） |
| `--remote-root R` | 当前同步方式的 `remote_root`，按 §2 的规则归一化 |
| `--kind webdav\|http\|s3` | 当前同步方式的后端类型 |
| `--bucket B` | 当前 S3 同步方式的 `s3_bucket` |
| `--region R` | 当前 S3 同步方式的 `s3_region` |
| `--access-key K` | 当前 S3 同步方式的 `s3_access_key` |
| `--secret-key-stdin` | 从 stdin 读 S3 Secret Access Key 写入 `s3_secret_key`（不接受 argv；去掉末尾换行；空内容报错） |
| `--session-token-stdin` | 从 stdin 读 S3 临时凭据 token 写入 `s3_session_token` |
| `--path-style auto\|on\|off` | 当前 S3 同步方式的 `s3_path_style` |
| `--app A` | 当前同步方式的 `app`（`layout.json` 的应用名，空 = 构建默认 `linksave`） |
| `--ca-cert F` | 当前同步方式的 `ca_cert`（PEM 路径） |
| `--insecure` | 当前同步方式的 `insecure = true`（仅调试；置 false 需编辑文件） |
| `--timeout-secs N` | `[sync] timeout_secs`，`1..=600` |
| `--retries N` | `[sync] retries`，`0..=5` |
| `--active ID` | 主配置的顶层 `active`（有 `[[storage]]` 时）或旧 sidecar 的 `active` |
| `--default-profile P` | `[profile] default` |
| `--profile-path F` | `[profile] path` |
| `--device-id ID` | `[device] id` |
| `--identity-user-agent UA` | `[identity] user_agent` |
| `--config-log-file F` | `[log] file` |
| `--config-log-level L` | `[log] level`（`error`/`warn`/`info`/`debug` 或空串） |

`config set` 覆盖上表字段；`app`/`ca_cert`/`insecure` 也可通过此命令修改。`--password-stdin`、`--secret-key-stdin`、`--session-token-stdin` 一次只能使用一个；S3 的 `config show` 额外包含 `s3_bucket`/`s3_region`/`s3_access_key`/`s3_path_style` 及 `s3_secret_key_set`/`s3_session_token_set`，绝不返回密钥明文。
值会先校验再落盘（`log.level` 走 `LogLevel::parse`，UA/路径拒绝控制字符），写失败不会留下半截文件。成功时 `data` 为 `{"changed":[…],"config":"…/config.toml"}`。

---

## 7. 已知限制

- FAT32 卡无法设置 `600` 权限；密码建议只放环境变量，`config show` 也不会输出密码。
- 默认构建是 HTTP-only；`https://` 需要带 `tls-rustls` 的发行版，否则退出码 3。`kind = "lan"` 与 `lan` 命令需要额外的 `lan-sync` feature（它包含 `tls-rustls`）；只带 `tls-rustls` 的构建仍拒绝 LAN。
- LAN token 默认写入 `config.toml` 的 `password`（与 `config set --password-stdin` 同级风险，FAT32 尤其注意）；需要更严的机密性时把该字段留空并用 `LINKSAVE_LAN_TOKEN`。
- `lan discover` 的 mDNS 广播/浏览是 P2 可选能力，当前构建尚未启用；可手动输入 `--addr/--code` 或使用 host 输出的配对 URI。
- `config.toml` / `storages.toml` 的内部结构不在机器接口的稳定承诺内；字段变化会更新本文档。
- `config set --url ""` 只把 URL 置空，不会删除其它凭据；重新启用前同步命令会一直报配置错误。
