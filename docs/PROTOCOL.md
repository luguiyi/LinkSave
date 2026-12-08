# LinkSave 机器接口契约（protocol 1）

本文档是 LinkSave CLI 的机器接口契约；配置字段见 [CONFIG.md](CONFIG.md)，从零接入流程见 [QUICKSTART.md](QUICKSTART.md)。第三方前端不需要阅读源码。

- 二进制名：`linksave`
- 契约版本：`protocol: 1`（字段增删会在这里和 `output::PROTOCOL` 同步变更）
- 适用范围：`linksave` 0.0.x

---

## 1. 进程契约

- 通过 argv 数组调用，**不要拼 shell 字符串**（游戏名可能含中文和空格）。
- 一次调用只做一件事，进程退出即结束；没有常驻服务。
- 设备上 FAT32 卡没有执行位，需经 `/bin/sh System/linkSlot/shell/linkslot.sh` 启动；桌面直接执行。
- 根目录：`--root <DIR>`，否则环境变量 `SLOT_ROOT`，否则 `/mnt/sdcard`。
- 配置文件：`--config <FILE>`，默认 `<root>/linkSlot/Config/config.toml`。
- WebDAV 密码可用环境变量 `LINKSLOT_WEBDAV_PASSWORD` 覆盖，避免写进明文配置。
- 除 `remote batch`（读 NDJSON 操作）与 `config set --password-stdin`（读密码）外，不读 stdin。

### 退出码

| 码 | 含义 |
|---|---|
| 0 | 成功，或无事可做（`noop`） |
| 1 | 网络 / WebDAV 错误 |
| 2 | 冲突（`sync` 未带 `--resolve`） |
| 3 | 配置错误 |
| 4 | 本地文件 / 校验错误，或同步锁被占用（`busy`） |

---

## 2. 输出模式

| 模式 | stdout | stderr |
|---|---|---|
| 默认（行协议） | `LINKSLOT_*` 行，固定的 `KEY=VALUE` | 人类可读文本 |
| `--json` | NDJSON：零条或更多 `event`，最后恰好一条 `result` | 人类可读文本 |

**`--json` 下 stdout 不会出现任何 `LINKSLOT_` 行。** 两种模式的退出码和语义完全一致。

行协议是历史格式，LinkSave 继续支持；新接入方应使用 `--json`。

---

## 3. JSON 契约

### 3.1 信封

每一行都是独立 JSON 对象，至少包含：

```json
{"schema":"linksave/v1","protocol":1,"event":"<类型>"}
```

- `schema`：固定字符串 `linksave/v1`
- `protocol`：整数，本版为 `1`。**只在稳定字段发生不兼容变化时递增**
- `event`：`stage` | `direction` | `result`

### 3.2 进度事件（可丢失、可重复）

```json
{"schema":"linksave/v1","protocol":1,"event":"stage","stage":"net"}
{"schema":"linksave/v1","protocol":1,"event":"direction","direction":"upload"}
```

`stage` 取值：`net` `connect` `upload` `download` `verify` `commit`
`direction` 取值：`upload` `download`

进度事件是**尽力而为**的：前端必须允许一条都不出现，也必须允许重复。只有 `result` 有保证。

### 3.3 结果对象（恰好一条，且必定是最后一行）

```json
{
  "schema": "linksave/v1",
  "protocol": 1,
  "event": "result",
  "action": "sync",
  "ok": false,
  "result": "conflict",
  "error": "forked",
  "direction": "upload",
  "version": 8,
  "detail": "即时存档已同步，电池存档存在冲突",
  "conflict_units": ["sav"],
  "conflict_path": "linkSlot/…/conflicts/2026-10-21_09-30-00",
  "cloud": {"version": 7, "device": "rg34xx-other", "updated_at": "2026-10-20T10:00:00Z"},
  "local": {"version": 6, "device": "rg34xx-a1b2c3d4", "updated_at": "2026-10-19T09:00:00Z"},
  "units": [
    {"unit": "state", "result": "ok", "error": "none", "direction": "upload", "version": 8},
    {"unit": "sav", "result": "conflict", "error": "forked",
     "cloud": {"version": 4, "files": 3}, "local": {"version": 2, "files": 3}}
  ],
  "data": {}
}
```

| 字段 | 出现条件 | 说明 |
|---|---|---|
| `action` | 总是 | `sync` `push` `pull` `status` `resolve` `cache` `migrate` `net` `config` `version`；`remote batch` 不套信封，见 §5 |
| `ok` | 总是 | `result` 为 `ok`/`noop` 时为 true |
| `result` | 总是 | `ok` `noop` `partial` `conflict` `error` |
| `error` | 总是 | 错误分类，见 §4 |
| `direction` | 发生传输时 | `upload` `download` |
| `version` | 已知时 | 传输完成后的版本号 |
| `detail` | 总是 | **人类文本，不保证稳定**；可能随版本变化 |
| `conflict_units` | 有冲突时 | 冲突的单元名数组 |
| `conflict_path` | 产生备份时 | 本地或云端备份路径 |
| `cloud` / `local` | 有冲突信息时 | 版本、设备、时间（未知字段省略，**不会出现 null**） |
| `units` | `status`/`sync` | 每个单元一条结果 |
| `data` | 部分命令 | 命令专属负载，见 §5 |

**未知字段必须被忽略**：新增字段不算破坏性变更。

`partial` 只出现在 `sync`：至少一个单元成功、至少一个失败；成功单元的数据已经提交，顶层 `error` 是失败单元的类别，退出码按该类别计算。

### 3.4 单元结果对象

| 字段 | 说明 |
|---|---|
| `unit` | `state`（即时存档）或 `sav`（电池存档） |
| `result` / `error` | 同结果对象 |
| `direction` | 该单元的传输方向（没有传输则省略） |
| `version` | 该单元完成后的版本 |
| `cloud` / `local` | `{version, device, updated_at, files}`，未知字段省略 |

---

## 4. 错误分类（`error` 字段）

`none` `net` `auth` `cert` `clock` `server` `config` `fs` `verify` `timeout`
`no-cache` `remote-newer` `forked` `remote-rollback` `busy` `changed-since`

前 10 个是环境/配置类，后 6 个是同步语义类：

| 分类 | 含义 | 前端建议 |
|---|---|---|
| `no-cache` | 云端有存档、本地有内容，但没有同步基线 | 让用户选覆盖方向 |
| `remote-newer` | 云端版本比上次同步后更高，push 被拒 | 提示先拉取 |
| `forked` | 两端都改过 | 冲突选择页 |
| `remote-rollback` | 云端版本回退 | 不自动覆盖，提示人工确认 |
| `busy` | 另一个同步正在进行（单元锁） | 稍后重试 |
| `changed-since` | `--expect` 的版本与云端不符 | 重新读取状态后再决定 |

---

## 5. 命令与命令专属 `data`

### `linksave version [--json]`

```json
{"action":"version","ok":true,"result":"ok","error":"none",
 "version":"0.0.2",
 "features":["sync","status","resolve","state","sav","conflict-resolve","remote-batch","custom-models","custom-layout"]}
```

**用 `features` 判断能力，不要比较版本号。** 行协议下输出 `linksave <version>`。

### `linksave resolve --platform <P> --emulator <E> --game <G> [--rom <FILE>] [--json]`

把游戏解析成存档单元身份。**不联网、不写盘**，可以对每个列表项调用；配置存在时只读它的 `[device] id`。

`data`：

```json
{
  "unit": {"platform":"GBA","emulator":"mgba","game":"合金弹头","rom_sha256":"a06b…"},
  "models_source": "builtin",
  "device_id": "rg34xx-a1b2c3d4",
  "local": {"state_dir":"/mnt/sdcard/States/GBA/mgba/合金弹头","sav_path":"/mnt/sdcard/Saves/GBA/合金弹头.sav"},
  "remote": {"game_dir":"GBA/a06b…","state_dir":"GBA/a06b…/state/mgba","sav_dir":"GBA/a06b…/sav"}
}
```

`rom_sha256` 是云端身份；改名的 ROM 仍指向同一云端单元。省略 `--rom` 时在 `<root>/Games/<platform>/` 下按游戏名自动查找唯一 ROM。`device_id` 供扩展（如游戏时长按设备合并）复用，和同步使用的标识一致。

### `linksave status --platform <P> --emulator <E> --game <G> [--offline] [--json]`

只读对比。行协议输出 `LINKSLOT_STATE_*` / `LINKSLOT_SAV_*`；JSON 下 `units` 携带每侧信息。

`--offline`：**完全不访问网络**，只读本地缓存：

```json
{"action":"status","ok":true,"result":"ok",
 "data":{"offline":true,
   "state":{"cached_version":12,"synced_at":"2026-10-21T09:30:00Z","local_files":4,"dirty":true},
   "sav":{"cached_version":9,"synced_at":"2026-10-21T09:30:00Z","local_present":true}}}
```

`cached_version` 是**上次成功同步时**的云端版本，不是实时云端版本。

`--offline` 不访问网络，但仍会加载配置文件（用于判断缓存属于哪个云端目标）；配置缺失同样退出 3。

### `linksave sync|push|pull --platform <P> --emulator <E> --game <G> … [--json]`

| 参数 | 作用 |
|---|---|
| `--only state\|sav` | 只处理一个单元（仅 `sync`） |
| `--resolve upload\|download` | 冲突时强制方向 |
| `--resolve state=upload,sav=download` | 按单元指定方向 |
| `--expect state=12,sav=7` | 提交前校验云端版本，变化则 `changed-since` 中止 |
| `--full` | 忽略差量，整单元重传/重下（修复外部损坏） |
| `--force` | `push`/`pull` 强制覆盖，先备份被覆盖方 |
| `--net-up` | 网络不可用时按需联网 |
| `--timeout <秒>` | 联网等待上限 |

冲突且未给 `--resolve` 时：**退出码 2，本地与云端都不写入任何字节。**

### `linksave net status|test|up [--json]`

设备侧 Wi-Fi 探测/拉起。`test` 会实际访问 WebDAV 根。非设备环境可能不支持。

### `linksave config init [--force] [--json]`

生成配置模板。**不覆盖已有配置**，除非 `--force`。

### `linksave config show [--json]`

只读地返回扩展需要的配置，**永不包含密码**（只给 `password_set`）：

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

`storages` 的顺序与 `storages.toml` 一致；没有任何 sidecar 时只有一条合成的 `default`。

### `linksave remote batch`

给扩展二进制（例如 `linksave-ext`）的**存档存储层接口**：扩展不应自己实现存储协议，TLS、重试、CA、凭据与编解码都留在这里。

定位：`path` 是**存储内的相对 key**，不是"WebDAV 路径"。目前后端只有 WebDAV；将来支持 HTTP/S3 等后端时，本协议**不变**，只换 LinkSave 内部的适配器。不同后端能力可能不同（例如朴素 HTTP 后端可能没有 `mkdir`），所以后续会以 `caps` 或 `error:"unsupported"` 表达"这个后端不支持该操作"；v1 尚未实现能力协商。

- **输入**：stdin，一行一个 JSON 操作；
- **输出**：stdout，一行一个 JSON 结果，**顺序与输入严格一致**；
- **退出码**：`0` = 批量已处理（单条可失败）；`3` = 输入非法或配置无法加载（遇到非法行会立即停止）。

请求：

```json
{"op":"get","path":"GBA/<sha>/achievements.json","storage":"default","max_bytes":4194304}
{"op":"put","path":"GBA/<sha>/achievements.json","body":"<base64>","storage":"default"}
{"op":"mkdir","path":"GBA"}
{"op":"list","path":"GBA/<sha>","storage":"default"}
{"op":"stat","path":"GBA/<sha>/meta.json"}
{"op":"move","from":"GBA/<sha>/achievements.json.tmp","to":"GBA/<sha>/achievements.json"}
{"op":"delete","path":"GBA/<sha>/achievements.json.tmp"}
```

结果：

```json
{"op":"get","ok":true,"status":200,"bytes":1234,"body":"<base64>"}
{"op":"get","ok":true,"status":404,"missing":true}
{"op":"put","ok":true}
{"op":"mkdir","ok":true}
{"op":"get","ok":false,"error":"net","detail":"TCP 连接失败"}
```

`list` / `stat` / `move` / `delete` 的结果：

```json
{"op":"list","ok":true,"entries":[{"name":"a.json","is_dir":false,"size":12,"modified":"…"}]}
{"op":"list","ok":true,"missing":true}
{"op":"stat","ok":true,"entry":{"name":"a.json","is_dir":false,"size":12}}
{"op":"stat","ok":true,"missing":true}
{"op":"move","ok":true,"outcome":"moved|unsupported|conflict"}
{"op":"delete","ok":true,"deleted":true}
```

请求字段：

| `op` | 必填字段 | 可选字段 |
|---|---|---|
| `get` | `path`（文件） | `storage`、`max_bytes` |
| `put` | `path`（文件）、`body`（base64） | `storage` |
| `mkdir` | `path`（目录） | `storage` |
| `list` | `path`（目录） | `storage` |
| `stat` | `path`（文件或目录） | `storage` |
| `move` | `from`、`to` | `storage` |
| `delete` | `path`（文件） | `storage` |

规则：

| 规则 | 说明 |
|---|---|
| 操作集 | `get` `put` `mkdir` `list` `stat` `move` `delete`；未知 `op` 是该条错误（`config`），不中断整批 |
| 路径 | **相对 `remote_root`**；拒绝绝对路径、`..`/`.`、空段、反斜杠、控制字符、超长段（200 字节） |
| 父目录 | `put` 不会自动创建父目录；需要先 `mkdir`（与 WebDAV 服务器行为一致） |
| 大小 | `get`/`put` 默认上限 4 MiB，`max_bytes` 可调但硬上限 16 MiB |
| 编码 | `body` 一律 base64（标准字母表，带 padding） |
| 存储 | `storage` 省略时用当前 `active` 同步方式；未知 id 是该条错误 |
| 凭据 | 只由 LinkSave 读取；`remote batch` 不接受 URL、账号或密码字段 |
| 写入 | `put` 内部走临时文件 + MOVE（服务端不支持 MOVE 时回退直写），与同步一致 |

`remote batch` 的 stdout **只有结果行**，不会出现 `LINKSLOT_*` 块。

### `linksave cache query [--json]`

读取 `<root>/linkSlot/Config/cache/*.json`，给前端渲染库视图用；需要可加载的配置（用于计算 `remote_match`）：

```json
{"action":"cache","ok":true,"result":"ok","error":"none",
 "data":{"units":[
   {"platform":"GBA","game":"合金弹头","rom_sha256":"a06b…","kind":"state",
    "core":"mgba","version":7,"synced_at":"2026-12-08T10:00:00Z","remote_match":true}
 ]}}
```

| 字段 | 含义 |
|---|---|
| `remote_match` | 该缓存的云端目标是否与当前配置一致；`false` 表示这是另一台服务器/另一个 `remote_root` 的旧缓存 |
| `synced_at` | 最近一次成功同步的时间（ISO 8601） |
| `version` | 该 unit 的云端版本号 |
| `kind` / `core` | `state`（带核心作用域）或 `sav`（`core` 为 `null`） |

损坏/无法解析的缓存文件会被跳过，不会让命令失败；按 `synced_at` 倒序。

### `linksave config set [--url U] [--user U] [--password-stdin] [--remote-root R] [--active ID] [--timeout-secs N] [--retries N]`

逐行修改 `config.toml`（以及 `storages.toml` 的 `active`），**保留注释与未涉及的键**。至少指定一项。

| 参数 | 作用 |
|---|---|
| `--url` | `[webdav] url`；空串表示禁用 |
| `--user` | `[webdav] username` |
| `--password-stdin` | 从 stdin 读密码写入 `[webdav] password`（不接受 argv，避免出现在进程列表里） |
| `--remote-root` | `[webdav] remote_root`，归一化为 `/a/b` |
| `--timeout-secs` | `[sync] timeout_secs`，1..=600 |
| `--retries` | `[sync] retries`，0..=5 |
| `--active` | `storages.toml` 的 `active`；没有 sidecar 时报 `config` 错误 |

成功时 `data` 为 `{"changed":["url",…],"config":"…/config.toml"}`。值先校验再落盘（URL 走 `Endpoint::parse`，`remote_root` 走同一归一化函数），不会写出把配置弄坏的文件。

### `linksave migrate [--dry-run] [--json]`

把 layout 1 云端升级到 layout 2：每个电池单元的 `battery.sav` 改名为 `<game>.sav`，
更新 `meta.json` 的文件名与聚合哈希，**最后**才把 `layout.json` 写成 2。

```json
{"action":"migrate","ok":true,"result":"ok","error":"none",
 "data":{"dry_run":false,"from":1,"to":2,
         "renamed":[{"platform":"GBA","rom_sha256":"a06b…","game":"合金弹头",
                     "from":"battery.sav","to":"合金弹头.sav"}],
         "skipped":[]}}
```

| 情况 | 行为 |
|---|---|
| 云端已是 layout 2 | `noop`，退出码 0 |
| 云端没有 `layout.json` | `verify` 错误（退出码 4），不猜布局 |
| 目标 `<game>.sav` 已存在 | 跳过该单元并保留 layout 1，退出码 4（不覆盖） |
| 部分单元失败 | 已迁移的单元保持已完成，`layout.json` 不升级，可重跑 |
| `--dry-run` | 只报告会做什么，不写任何东西 |

服务器不支持 MOVE 时自动回退为「下载 + 重新上传 + 校验 + 删除旧文件」。

---

## 6. 自定义机种/核心表（`--models-file`）

所有命令都接受 `--models-file <FILE>`：用一个 JSON 表**覆盖**内置的机种/核心清单，只对文件里定义的条目生效，其余仍走内置表。

```json
{
  "platforms": [
    {"dir": "GBA", "rom_ext": [".gba", "zip"], "cores": ["mgba", "gbsp"]},
    {"dir": "XYZ", "rom_ext": ["xyz"], "cores": ["mycore"]}
  ],
  "cores": [
    {"id": "gbsp", "machines": ["GBA"]},
    {"id": "mycore", "machines": ["XYZ"]}
  ]
}
```

规则：

| 项 | 约定 |
|---|---|
| 生效范围 | 平台目录名（`Games/<dir>/`）、核心 id（`state/<core>/`）、ROM 自动发现的扩展名 |
| 合并语义 | 文件里定义的条目优先；未定义的回落到内置表 |
| 配对校验 | 平台在文件里定义时以其 `cores` 为准；核心在文件里定义时以其 `machines` 为准 |
| 路径安全 | `dir`/`id` 不能含 `/`、`\`、控制字符，不能是 `.`/`..`；核心 id 只允许 ASCII 字母数字和 `-_` |
| 扩展名 | 带不带前导 `.` 均可，统一按小写比较 |
| 报错 | 文件缺失、JSON 非法、条目重复或非法 → `config`（退出码 3） |

`resolve --json` 的 `data.models_source` 会报 `"builtin"` 或 `"custom"`，方便调用方判断当前生效的是哪套表。

---

## 7. 本地布局（`--layout`）

所有命令都接受 `--layout <linkslot|文件>`。默认 `linkslot` 就是卡上布局：

```
States/<platform>/<core>/<game>/     # 存档状态（resume.state + 时间戳环）
Saves/<platform>/<game>.sav          # 电池存档（回退 .srm）
Games/<platform>/                    # ROM 自动发现
```

内置预设：

| 预设 | 即时存档 | 电池存档 |
|---|---|---|
| `linkslot`（默认） | `States/<platform>/<core>/<game>/`（`resume.state` + 时间戳环） | `Saves/<platform>/<game>.sav` |
| `generic` | `States/<platform>/<game>.state`（单文件，无环） | `Saves/<platform>/<game>.sav`（不变） |

第三方前端若目录不同，给一个 JSON 文件覆盖这些项：

```json
{"states_root":"emu/states","saves_root":"emu/saves","games_root":"emu/roms",
 "state_layout":"ring"}
```

`state_layout` 取 `ring`（默认）或 `single`；`generic` 等价于 `state_layout: "single"` 加默认根目录。
单文件状态的云端名始终是 `resume.state`，云端布局不随本地布局变化。

| 项 | 约定 |
|---|---|
| 路径 | 必须是相对路径；不能以 `/` 开头，不能含 `.`/`..`/空段/控制字符 |
| 唯一性 | `states_root` 不能与 `saves_root`/`games_root` 相同 |
| 文件命名 | **仍沿用 linkSlot 语义**：云端状态文件名始终是 `resume.state`，电池存档是 `<game>.sav`；`generic` / `state_layout: "single"` 只改变本地即时存档的存放形态 |
| 范围 | 只影响本地路径；云端布局（`<platform>/<sha>/<kind>[/<core>]`）不变 |

---

## 8. 云端布局与文件命名

云端是**所有前端共享的格式**，由根目录的 `layout.json` 声明版本：

```json
{"layout": 2, "app": "linkSlot", "units": ["state", "sav"]}
```

| 单元 | 云端目录 | 数据文件 |
|---|---|---|
| 即时存档 | `<platform>/<rom sha256>/state/<core>/` | `resume.state` + 时间戳环（`<stamp>.state`/`.png`），外加 `meta.json` |
| 电池存档 | `<platform>/<rom sha256>/sav/` | **layout 2+：`<game>.sav`**；layout 1：`battery.sav`；外加 `meta.json` |

规则：

- **单元身份是 ROM 的 SHA-256**（目录名），游戏名只影响本地目录名与电池数据文件名；
- `meta.json` 的 `files` 里记录数据文件名，`unit.game` 记录推送时的游戏名；拉取时**以 meta 里的文件名为准**，落地成本地 `<game>.sav`；
- 电池文件名随游戏改名：同一 ROM 换名后 push 会上传新名字，并删除该目录里其它 `*.sav` 旧文件；
- **layout 1 只读兼容**：新客户端照常同步旧云端的 `state/`（格式未变）和 `battery.sav`；旧客户端遇到 layout 2 会明确报「版本不支持」，不会写坏数据；
- 从 layout 1 迁移到 2 可用 `linksave migrate [--dry-run]` 批量改名并升级 `layout.json`；迁移前旧云端继续按 v1 命名工作。

---

## 9. 兼容性承诺

| 档 | 内容 |
|---|---|
| **稳定** | `schema`、`protocol`、事件名、命令名、参数名（含 `--models-file`）、退出码、`result`/`units` 字段与取值、`error` 取值集合（只增不减）、`remote batch` 的 `op` 名与请求/结果字段 |
| **实验** | `stage` 的取值集合、进度事件的有无/频率、`detail` 文本、`data` 中新增字段 |
| **不承诺** | 人类可读文本、日志格式、`config.toml` / 缓存 / `meta.json` / `layout.json` 的内部结构 |

---

## 10. 行协议（旧格式，仍支持）

```
LINKSLOT_STAGE=net                    ← 进度，可多行
LINKSLOT_DIRECTION=upload             ← 早于传输
...
LINKSLOT_ACTION=sync                  ← 最终块，固定顺序
LINKSLOT_RESULT=ok|noop|partial|conflict|error
LINKSLOT_DIRECTION=upload|download
LINKSLOT_VERSION=<n>
LINKSLOT_ERROR=none|net|…
LINKSLOT_DETAIL=<单行中文>
LINKSLOT_CLOUD_VERSION|CLOUD_DEVICE|CLOUD_UPDATED
LINKSLOT_LOCAL_VERSION|LOCAL_DEVICE|LOCAL_UPDATED
LINKSLOT_CONFLICT=<路径>
LINKSLOT_DATA=<JSON>                  ← resolve/status 的机器负载
LINKSLOT_STATE_* / LINKSLOT_SAV_*     ← 每单元结果
LINKSLOT_CONFLICT_UNIT=state|sav
```

新接入方请用 `--json`；行协议只为兼容 linkSlot 前端而保留。
