# LinkSave 配置说明

面向调用方/前端。LinkSave 的配置是 TOML 文件；除 `config init` / `config set` 外只读。

配套文档：

- 机器接口（JSON/退出码/事件）：[PROTOCOL.md](PROTOCOL.md)
- 从零接入流程：[QUICKSTART.md](QUICKSTART.md)

---

## 1. 文件位置与加载顺序

| 项 | 规则 |
|---|---|
| 存档根目录 `<root>` | `--root <DIR>`，否则环境变量 `SLOT_ROOT`，否则 `/mnt/sdcard` |
| 主配置 | `--config <FILE>`，否则 `<root>/linkSlot/Config/config.toml` |
| 多存储 sidecar | 与主配置同目录的 `storages.toml`（可选） |
| 设备 ID 缓存 | `<root>/linkSlot/Config/device.txt`（由 LinkSave 生成） |

加载顺序：

1. 解析 `config.toml`；
2. 若同目录存在非空 `storages.toml`，用其中 `active` 条目覆盖 `[webdav]`；
3. 环境变量 `LINKSLOT_WEBDAV_PASSWORD` 覆盖当前 `[webdav].password`；
4. 校验并归一化字段。

配置文件缺失、TOML 非法或字段校验失败都会返回**退出码 3（配置错误）**，并提示
`linksave config init`。未知键会被忽略（没有 `deny_unknown_fields`），所以拼错的可选键不会报错，只会使用默认值。

哪些命令需要配置：

| 命令 | 是否需要 `config.toml` |
|---|---|
| `sync` / `push` / `pull` / `status` | 需要（`status --offline` 也需要，用于判断缓存属于哪个云端目标） |
| `net status\|test\|up` | 需要 |
| `config show` / `config set` / `cache query` / `migrate` | 需要 |
| `remote batch` | 需要（配置加载失败时退出 3） |
| `resolve` | 不强制；配置存在时只读取 `[device].id` |
| `version` / `help` / `config init` | 不需要 |

---

## 2. `config.toml` 字段

### `[webdav]`

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `url` | string | 无（必填） | 只支持 `http://` / `https://`；不能包含 query、fragment 或 `user:pass@`；base path 末尾的 `/` 会被去掉。默认构建不支持 HTTPS（需要 `tls-rustls`），否则退出码 3。 |
| `remote_root` | string | `"/linkSlot"` | 拼在 `url` 之后的云端根目录。允许为空（表示服务器根）；归一化成 `/a/b`；不能含 `\`、`?`、`#`、控制字符或 `.`/`..` 路径段。 |
| `username` | string | `""` | 允许匿名（用户名和密码都为空）；`password` 非空时不能为空。 |
| `password` | string | `""` | 明文写入 FAT32 卡；建议留空并用 `LINKSLOT_WEBDAV_PASSWORD`。 |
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
| `timeout_secs` | 整数 | `20` | 单次 HTTP 请求超时，`1..=600`。注意：命令行的 `--timeout` 是联网等待上限，不是这个值。 |
| `retries` | 整数 | `2` | 可重试错误（连接失败/超时/5xx）的重试次数，`0..=5`。 |
| `keep_remote` | bool | `false` | `false`：push 成功后 best-effort 清理云端已不在新 `meta.json` 里的旧数据文件；`true`：保留。 |

### `[wifi]`

| 字段 | 类型 | 默认值 | 规则 |
|---|---|---|---|
| `manage` | bool | `true` | `true`：网络不可用时由 LinkSave 执行 `wpa_supplicant` + `udhcpc`；`false`：只探测，由外部联网。 |
| `ssid` | string | `""` | Wi-Fi 名称。`manage=true` 且为空时，`net up` / `--net-up` 会报配置错误。 |
| `psk` | string | `""` | Wi-Fi 密码。 |
| `timeout_secs` | 整数 | `30` | 联网总超时，`1..=300`。 |

`[wifi]` 只被 `net` 命令和 `sync/push/pull --net-up` 使用；普通存档同步不需要它。

### 完整示例

```toml
[webdav]
url = "https://nas.example.com/dav"
remote_root = "/linkSlot"
username = "rg34xx"
password = ""          # 建议用 LINKSLOT_WEBDAV_PASSWORD
ca_cert = ""           # 私有 CA / 自签证书的 PEM 路径
insecure = false       # 仅调试

[device]
id = ""                # 留空则自动生成

[sync]
timeout_secs = 20
retries = 2
keep_remote = false

[wifi]
manage = true
ssid = ""
psk = ""
timeout_secs = 30
```

`linksave config init` 会生成带注释的同结构模板；它不会覆盖已有文件，除非加 `--force`。

---

## 3. `storages.toml`（可选，多套同步方式）

放在 `config.toml` 同目录。存在且非空时，文件里的 `active` 条目成为当前 WebDAV 配置的来源，覆盖 `config.toml` 的 `[webdav]`；`config.toml` 本身仍必须存在且能解析。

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
```

规则：

| 项 | 约定 |
|---|---|
| `id` | 1–32 字符，仅 `a-z` `0-9` `-`，首字符必须是字母或数字；不能重复。 |
| `name` | 1–64 字符；不能重复。 |
| `active` | 必须指向存在的条目；当前只支持 `kind = "webdav"`，其它 kind 报配置错误。 |
| 条目字段 | `url`、`remote_root`、`username`、`password`、`ca_cert`、`insecure`，语义同 `[webdav]`。 |
| 其它条目 | 会出现在 `config show` 的 `storages` 里；同步只用 active。`remote batch` 的 `storage` 字段可以按 id 选择非 active 条目。 |
| 缺省 | 没有 sidecar 或文件为空时，`config show` 只返回一条合成的 `default`（来自 `[webdav]`）。 |
| 密码环境变量 | `LINKSLOT_WEBDAV_PASSWORD` 只覆盖 active 条目；其它条目的密码保持文件里的值。 |

`remote_root` 留空时回落到 `/linkSlot`。

---

## 4. 环境变量

| 变量 | 作用 |
|---|---|
| `SLOT_ROOT` | 缺省存档根目录；被 `--root` 覆盖。 |
| `LINKSLOT_WEBDAV_PASSWORD` | 覆盖当前 `[webdav].password`。**只要设置就覆盖，即使设成空字符串**。 |

---

## 5. 设备 ID（`device_id`）

`device_id` 用于云端 `meta.json` 的 `device_id` 字段（多设备版本仲裁、冲突展示、扩展按设备合并）。

生成顺序：

1. `[device].id` 显式值（非空即用，原样接受）；
2. `<root>/linkSlot/Config/device.txt` 中与当前机型前缀匹配的 ID；
3. `/etc/machine-id`（或 `/var/lib/dbus/machine-id`）派生；
4. 进程/时间随机种子派生。

自动格式：`<BASEOS_TARGET>-<8 位小写 hex>`，例如 `rg34xxsp-a1b2c3d4`。自动生成后会写入 `device.txt`。

`resolve --json` 和 `config show --json` 使用**只读**版本：不写 `device.txt`，但在有 `/etc/machine-id` 的设备上与下一次同步得到的 ID 一致。

`device_id` 是**设备**标识，不是用户/账号身份；它由本机配置决定，不能作为权限或计费依据。

---

## 6. 配置命令

### `linksave config init [--force]`

在 `<root>/linkSlot/Config/` 下生成 `config.toml` 模板。已存在时返回 `noop`；`--force` 才覆盖。`<root>` 必须存在且是目录。

### `linksave config show [--json]`

只读返回当前生效配置，**永不包含密码**（只给 `password_set`）：

```json
{"action":"config","ok":true,"result":"ok","error":"none",
 "data":{
   "device_id":"rg34xx-a1b2c3d4",
   "webdav":{"url":"https://dav…","remote_root":"/linkSlot","username":"me",
             "password_set":true,"ca_cert":"","insecure":false},
   "storages":[{"id":"default","name":"默认","kind":"webdav","url":"https://dav…",
                "remote_root":"/linkSlot","username":"me","password_set":true,"active":true}],
   "active":"default",
   "sync":{"timeout_secs":20,"retries":2}}}
```

### `linksave config set`

逐行修改 `config.toml`，保留注释与未涉及的键，至少指定一项：

| 参数 | 修改的字段 |
|---|---|
| `--url U` | `[webdav] url`（空串表示禁用，后续同步会因配置错误失败直到重新设置） |
| `--user U` | `[webdav] username` |
| `--password-stdin` | 从 stdin 读密码写入 `[webdav] password`（不接受 argv；去掉末尾换行；空密码报错） |
| `--remote-root R` | `[webdav] remote_root`，按 §2 的规则归一化 |
| `--timeout-secs N` | `[sync] timeout_secs`，`1..=600` |
| `--retries N` | `[sync] retries`，`0..=5` |
| `--active ID` | `storages.toml` 的 `active`；没有 sidecar 时报配置错误 |

`config set` 只覆盖上表字段；`ca_cert`、`insecure`、`[device]`、`[wifi]` 需要直接编辑文件或使用 `config init` 模板。
值会先校验再落盘，写失败不会留下半截文件。成功时 `data` 为 `{"changed":[…],"config":"…/config.toml"}`。

---

## 7. 已知限制

- FAT32 卡无法设置 `600` 权限；密码建议只放环境变量，`config show` 也不会输出密码。
- 默认构建是 HTTP-only；`https://` 需要带 `tls-rustls` 的发行版，否则退出码 3。
- `config.toml` / `storages.toml` 的内部结构不在机器接口的稳定承诺内；字段变化会更新本文档。
- `config set --url ""` 只把 URL 置空，不会删除其它凭据；重新启用前同步命令会一直报配置错误。
