# LinkSave 机器接口契约（protocol 1）

本文档是 LinkSave CLI 的机器接口契约；配置字段见 [CONFIG.md](CONFIG.md)，从零接入流程见 [QUICKSTART.md](QUICKSTART.md)。第三方前端不需要阅读源码。

- 二进制名：`linksave`
- 契约版本：`protocol: 1`（字段增删会在这里和 `output::PROTOCOL` 同步变更）
- 适用范围：`linksave` 0.0.x

---

## 1. 进程契约

- 通过 argv 数组调用，**不要拼 shell 字符串**（游戏名可能含中文和空格）。
- 一次调用只做一件事，进程退出即结束；没有常驻服务。
- 设备上 FAT32 卡没有执行位，需经 `/bin/sh System/linkSlot/shell/linkslot.sh` 启动；桌面直接执行（第三方前端可用自己的包装脚本）。
- 除 `remote batch`（读 NDJSON 操作）与 `config set --password-stdin`（读密码）外，不读 stdin。
- 下面所有"可注入项"**都是可选的**：一个都不传时使用中性默认值（`generic`、`linksave` app/UA、`linksave` 私有文件名）。

| 项 | 开关 | 环境变量（优先级从高到低） | 缺省 |
|---|---|---|---|
| 卡根目录 | `--root <DIR>` | `LINKSAVE_ROOT` → `SLOT_ROOT` | `/mnt/sdcard` |
| 私有数据目录 | `--data-dir <DIR>` | — | `<root>/linksave` |
| 配置文件 | `--config <FILE>` | — | `<data-dir>/Config/config.toml` |
| 日志文件 | `--log-file <FILE>` | `LINKSAVE_LOG_FILE` | `<data-dir>/Logs/linksave.log` |
| 日志级别 | `--log-level <LEVEL>` | `LINKSAVE_LOG_LEVEL` | `<data-dir>/Config/log_level.txt` → `info` |
| User-Agent | `--user-agent <STR>` | `LINKSAVE_USER_AGENT` | `linksave/<version>` |
| WebDAV 密码 | `config set --password-stdin` | `LINKSAVE_WEBDAV_PASSWORD` → `LINKSLOT_WEBDAV_PASSWORD` | 配置文件 |
| 机种/核心表 | `--models-file <FILE>` | `LINKSAVE_MODELS_FILE` | 内置表 |
| 本地布局 | `--layout <linkslot\|generic\|FILE>` | `LINKSAVE_LAYOUT` | 未设置；默认 profile 为 `generic` |
| 前端 profile | `--profile <name\|FILE>` | `LINKSAVE_PROFILE` | 内置 `generic`（见 §5.7） |
| 设备身份 | — | `LINKSAVE_DEVICE_TARGET`/`LINKSAVE_DEVICE_MODEL` → `LINKSLOT_DEVICE_*` | `/etc/baseos-release` |
| `meta.json` 构建标记 | — | `LINKSAVE_META_BUILD`/`LINKSAVE_META_FORK` → `LINKSLOT_SLOT_BUILD`/`LINKSLOT_SLOT_FORK` | 不写 |
| 私有即时存档调用方 | `--caller <ID>`（仅 unit 命令，见 §5） | `LINKSAVE_CALLER` → `LINKSLOT_CALLER` | `<profile>` |

- `--data-dir` 只搬私有书本账（配置、缓存、同步锁、电池工作区、设备号、默认日志）；公共存档目录由 profile 决定（`generic` 为 `states/`/`saves/`/`roms/`，`linkslot` 为 `States/`/`Saves/`/`Games/`）与云端布局**不受影响**。目录内的文件名与相对位置不变。
- `--data-dir`、`--log-file` 的相对路径都按 `<root>` 解析；`--log-file` 取 `none` / `off` / `-` 时关闭文件日志（stderr 不受影响）。
- `--user-agent` 拒绝空值与控制字符（CR/LF 会破坏 HTTP 头）；环境变量里的控制字符会被替换掉。
- 联网由前端/主机负责；LinkSave 不再执行 Wi-Fi 脚本。

> 换 `--data-dir` 等于换一份本地书本账：缓存、锁、设备号会重新生成。缓存缺失时 `push` 按 `no-cache` 拒绝覆盖云端，`pull` 先备份本地，都是既有安全语义。想保留旧书账就不要加这个参数。

### 退出码

| 码 | 含义 |
|---|---|
| 0 | 成功，或无事可做（`noop`） |
| 1 | 网络 / 远端错误 |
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
{"schema":"linksave/v1","protocol":1,"event":"stage","stage":"connect"}
{"schema":"linksave/v1","protocol":1,"event":"direction","direction":"upload"}
```

`stage` 取值：`connect` `upload` `download` `verify` `commit`；`net` 是旧版保留值，当前版本不再发出。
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
| `action` | 总是 | `sync` `push` `pull` `status` `resolve` `cache` `migrate` `config` `profile` `version`；`remote batch` 不套信封，见 §5 |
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
`core-required` `state-format` `remote-busy` `hub-changed`

前 10 个是环境/配置类，后 8 个是同步语义类：

| 分类 | 含义 | 前端建议 |
|---|---|---|
| `no-cache` | 云端有存档、本地有内容，但没有同步基线 | 让用户选覆盖方向 |
| `remote-newer` | 云端版本比上次同步后更高，push 被拒 | 提示先拉取 |
| `forked` | 两端都改过 | 冲突选择页 |
| `remote-rollback` | 云端版本回退 | 不自动覆盖，提示人工确认 |
| `busy` | 另一个同步正在进行（单元锁） | 稍后重试 |
| `changed-since` | `--expect` 的版本与云端不符 | 重新读取状态后再决定 |
| `core-required` | 状态单元没有任何身份（直接库调用；CLI 会自动分配私有默认 caller） | CLI 调用方通常不会遇到；库调用方需设置共享/私有身份；只同步电池存档可用 `--only sav` |
| `state-format` | 云端状态属于另一个核心构建/调用方 lane，或来自没有标识的旧路径 | 冲突选择页；用 `--resolve state=upload\|download` 选择方向（先备份） |
| `remote-busy` | LAN 主机正被另一台设备写入（租约占用/失效/缺少租约）；退出码 1 | 提示“主机正在与另一台设备同步，请稍后重试” |
| `hub-changed` | LAN 主机的 `hub_id` 与本地条目不一致（hub 被重置/替换）；退出码 1 | 提示重新执行 `lan join`（新 hub 有新基线，不复用旧缓存） |

---

## 5. 命令与命令专属 `data`

### `linksave version [--json]`

```json
{"action":"version","ok":true,"result":"ok","error":"none",
 "version":"0.0.11",
 "features":["sync","status","resolve","state","sav","conflict-resolve","remote-batch","custom-models","custom-layout","data-dir","log-control","user-agent","profile","storage-trait","config-owned","rom-sha256","hash-cache","http-backend","s3-backend","state-format"]}
```

HTTP backend 与 S3 兼容对象存储（`kind = "s3"`，新增 `s3-backend` feature）都是可选存储适配器，不改变 CLI 的 `schema`/`protocol`、事件/结果字段、退出码或云端 `layout: 2`。服务端 API 版本独立为 `v1`（见 [server/api/openapi.yaml](../server/api/openapi.yaml)）；不指定 `kind` 时仍为 WebDAV。`version --json` 的 `features` 只做增量追加，客户端应继续用 `features` 判断能力。

启用可选 Cargo feature `lan-sync` 的构建额外声明 `lan-sync`；只启用 `tls-rustls` 的 HTTP/HTTPS 构建不声明它。未启用 `lan-sync` 的构建遇到任何 `lan` 命令或 `kind = "lan"` 配置都会以 `error:"config"`、退出码 3 拒绝。`protocol` 仍为 1，LAN 协议版本独立为 `lan_api: 1`。

**用 `features` 判断能力，不要比较版本号。** 行协议下输出 `linksave <version>`。

### `linksave resolve --platform <P> [--emulator <E>] --game <G> [--rom <FILE> | --rom-sha256 <HEX>] [--core-build <TOKEN> | --caller <ID>] [--profile <name|FILE>] [--json]`

把游戏解析成存档单元身份。**不联网、不写盘**，可以对每个列表项调用；配置存在时只读它的 `[device] id`。

即时存档有两种身份（详见 §8）：

- **共享模式**：传 `--core-build <TOKEN>`。`TOKEN` 是调用方的核心构建/版本兼容标记；相同 token 的调用方共用一条云端 lane。
- **私有模式**：不传 `--core-build`。lane 由调用方标识决定：`--caller <ID>`，或环境变量 `LINKSAVE_CALLER`/`LINKSLOT_CALLER`，否则默认 `<profile>`。同一个 caller 的多次同步共用一条 lane；不同 caller 互不覆盖。同一 profile 的前端默认共享一条私有 lane；`--caller` 可进一步细分（例如按设备）。私有模式**不校验核心构建**：同一 caller 的设备必须自行保证核心构建兼容，否则请用不同的 caller（可带构建/设备后缀）或改用 `--core-build`。

`--core-build` 与 `--caller` 互斥。`scope=none/label` 的 profile 可以省略 `--emulator`；此时私有 lane 也允许没有 core，共享模式仍需要 core。

`data`：

```json
{
  "unit": {"platform":"GBA","emulator":"mgba","scope":null,"game":"合金弹头",
           "rom_sha256":"a06b…","core_build":"build-a","caller":null},
  "state_format": {"core":"mgba","build":"build-a","mode":"shared"},
  "state_mode": "shared",
  "models_source": "builtin",
  "profile": "linkslot",
  "device_id": "rg34xx-a1b2c3d4",
  "local": {"state_dir":"/mnt/sdcard/States/GBA/mgba/合金弹头","sav_path":"/mnt/sdcard/Saves/GBA/合金弹头.sav"},
  "remote": {"game_dir":"GBA/a06b…",
             "state_dir":"GBA/a06b…/state/mgba@build-a-1a2b3c4d",
             "state_legacy_dir":"GBA/a06b…/state/mgba",
             "state_scope":"mgba@build-a-1a2b3c4d",
             "sav_dir":"GBA/a06b…/sav"},
  "units": [
    {"kind":"state","local":"/mnt/sdcard/States/GBA/mgba/合金弹头",
     "remote":"GBA/a06b…/state/mgba@build-a-1a2b3c4d","cloud_scope":"mgba@build-a-1a2b3c4d"},
    {"kind":"sav","local":"/mnt/sdcard/Saves/GBA/合金弹头.sav","remote":"GBA/a06b…/sav","cloud_scope":null}
  ]
}
```

私有模式下 `state_format` 例如：

```json
{"core":"mgba","caller":"linkslot","mode":"private"}
```

云端路径相应为 `.../state/mgba@private-linkslot-1a2b3c4d`；`scope=none` 时没有 core 前缀，只有 `.../state/private-…`。`state_legacy_dir` 是旧版（没有身份信息）的 `state/<core>/` 路径，只用于显式导入。

`rom_sha256` 是云端身份；改名的 ROM 仍指向同一云端单元。省略 `--rom` 时在 `<root>/<games-root>/<platform>/` 下按游戏名自动查找唯一 ROM（`generic` 默认 `roms/`，`linkslot` 为 `Games/`）；前端已有 identity 时可用 `--rom-sha256 <64 位十六进制>` 直接给出，跳过全文哈希（信任边界与 `--rom` 相同，两者互斥）。未给 `--rom-sha256` 时，ROM 摘要缓存在 `<data-dir>/Config/cache/rom-hashes.json`，按路径+大小+mtime 复用；刚写入/改写的文件（FAT mtime 2 秒窗口内）会重新哈希；缓存损坏会被忽略。`device_id` 供扩展（如游戏时长按设备合并）复用，和同步使用的标识一致。`profile` 是当前生效的 profile id（缺省为 `generic`；示例中的 `linkslot` 路径需要显式 `--profile linkslot`）；`models_source` 仍报 `builtin`/`custom`，与 profile 互不影响。

`units.state.scope = "none"` 的 profile 下：`--emulator` 可省略，`data.unit.emulator` 为空字符串；私有 lane 为 `<platform>/<sha>/state/private-…`，共享 lane 为 `<platform>/<sha>/state/<slug>-…`。`scope = "label"` 时用 `--scope <槽位>` 指定槽位，`data.unit.scope` 是槽位名，云端路径为 `<platform>/<sha>/state/<槽位>@<lane>`，`meta.core` 记录该复合 scope。

`units` 是当前 profile 的全部 unit（`state`/`sav` 以及附加 unit），每项给出本地路径、云端目录与 `cloud_scope`，扩展可以直接按 `kind` 渲染。

### `linksave status --platform <P> [--emulator <E>] --game <G> [--core-build <TOKEN> | --caller <ID>] [--offline] [--json]`

只读对比。行协议输出 `LINKSLOT_STATE_*` / `LINKSLOT_SAV_*`；JSON 下 `units` 携带每侧信息。

在线模式额外给出即时存档的身份/兼容信息，前端可在同步前据此提示：

```json
{"action":"status","ok":true,"result":"ok",
 "data":{"state":{
   "syncable":true,
   "legacy_cloud":false,
   "compatible":true,
   "state_format":{"core":"mgba","build":"build-a","mode":"shared"},
   "cloud_state_format":{"core":"mgba","build":"build-a","mode":"shared"}
 }}}
```

- `syncable`：本次调用是否具备即时存档身份（共享 token 或私有 caller）。CLI 不传参数时会自动分配私有默认 caller，因此通常为 `true`；只有直接库调用（未设置身份）才为 `false`。
- `legacy_cloud`：本构建的 lane 为空，但云端仍有旧版 `state/<core>/`（无身份）即时存档。此时 `sync` 会返回 `state-format` 冲突，需显式 `--resolve state=download` 导入。
- `compatible`：本机身份与云端 `state_format` 是否可共用同一 lane。私有模式只比较 caller；共享模式比较 core+build。

`--offline`：**完全不访问网络**，只读本地缓存：

```json
{"action":"status","ok":true,"result":"ok",
 "data":{"offline":true,
   "state":{"cached_version":12,"synced_at":"2026-10-21T09:30:00Z","local_files":4,"dirty":true,
            "syncable":true,
            "state_format":{"core":"mgba","caller":"linkslot","mode":"private"},
            "cached_state_format":{"core":"mgba","caller":"linkslot","mode":"private"}},
   "sav":{"cached_version":9,"synced_at":"2026-10-21T09:30:00Z","local_present":true}}}
```

`cached_version` 是**上次成功同步时**的云端版本，不是实时云端版本。

`--offline` 不访问网络，但仍会加载配置文件（用于判断缓存属于哪个云端目标）；配置缺失同样退出 3。

### `linksave sync|push|pull --platform <P> [--emulator <E>] --game <G> [--core-build <TOKEN> | --caller <ID>] … [--json]`

| 参数 | 作用 |
|---|---|
| `--core-build <TOKEN>` | **共享模式**：核心构建/版本兼容标记。同 token 的调用方共用一条云端即时存档 lane；不同 token 各自一条 lane，不会互相覆盖。`linkSlot` 建议用 `cores/*/build.sh stamp` 的 commit+patch+cflags 构建戳 |
| `--caller <ID>` | **私有模式**（不传 `--core-build` 时）：调用方标识。不传时默认 `<profile>`；也可用 `LINKSAVE_CALLER`/`LINKSLOT_CALLER`。同一 caller 的多次同步共用一条私有 lane；同一 caller 的设备默认共享；显式改 caller 可拆分 |
| `--storage <id>` | 临时使用配置中的指定同步方式；缺省用 `active`（默认 WebDAV） |
| `--only <unit>` | 只处理一个单元（`sync`/`push`/`pull`）：`state`/`sav` 或 profile 声明的附加 unit；`push`/`pull` 缺省只处理 state。`--only sav` 完全不需要即时存档身份 |
| `--resolve upload\|download` | 冲突时强制方向 |
| `--resolve state=upload,sav=download` | 按单元指定方向 |
| `--expect state=12,sav=7` | 提交前校验云端版本，变化则 `changed-since` 中止 |
| `--full` | 忽略差量，整单元重传/重下（修复外部损坏） |
| `--force` | `push`/`pull` 强制覆盖，先备份被覆盖方 |

- `--core-build` 与 `--caller` 互斥；都不传 = 默认私有 caller，**即时存档仍然会同步**，只是进自己的 lane。
- 不同身份之间的 `state-format` 冲突不是错误数据：`--resolve state=upload|download` 会先备份再按选择方向处理。旧版 `state/<core>/`（无身份）同样按冲突处理，必须显式导入。
- 冲突且未给 `--resolve` 时：**退出码 2，本地与云端都不写入任何字节。**
- 拉取即时存档（`pull`、`pull --force/--full`、`sync` 的 download 方向，含 `--resolve download` 覆盖本地）时，候选环是云端 `meta.json` 中的时间戳档与本机独有档（本机存在、但云端 `meta.json` 和上次同步缓存都不认识的合法 `<stamp>.state`）的并集，按时间戳从新到旧合计最多保留 10 条。进入该窗口的本机独有档及其配对 `<stamp>.png` 会保留在活动环中，被挤出的云端条目只从本地环移除，云端暂不动；窗口之外的本机独有档不会进入活动环（本机因有未同步改动仍会先按既有规则生成冲突副本）。下次同步会把合并后的环上传为新版本；缓存里见过、云端已删除的档仍按云端镜像删除。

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
   "profile":{"default":"generic","path":"","effective":"generic"},
   "identity":{"user_agent":"MyApp/1.0","user_agent_effective":"MyApp/1.0"},
   "log":{"file":"Logs/x.log","level":"debug"},
   "sync":{"timeout_secs":20,"retries":2}}}
```

`storages` 的顺序与主配置 `[[storage]]`（或旧 `storages.toml`）一致；两者都没有时只有一条合成的 `default`。主配置的 `[[storage]]` 优先于旧 sidecar。`profile.effective` 是本次进程实际生效的 profile（可能来自 `--profile`/环境/`[profile]`）；`identity.user_agent_effective` 是 CLI/env/config 合并后的最终值。`kind="lan"` 条目（以及 active 镜像的 `webdav` 对象）额外包含 `lan_host_id`/`lan_hub_id`/`lan_spki_sha256`，仍只以 `password_set` 表示 token 是否存在。

### `linksave remote batch`

给扩展二进制（例如 `linksave-ext`）的**存档存储层接口**：扩展不应自己实现存储协议，TLS、重试、CA、凭据与编解码都留在这里。

定位：`path` 是**存储内的相对 key**，不是"WebDAV 路径"。内置 WebDAV、可选 HTTP 后端（`kind = "http"`，服务端 API v1 见 [server/README.md](../server/README.md)）、S3 兼容对象存储（`kind = "s3"`）以及局域网同步（`kind = "lan"`，`--storage <id>` 选择已配对条目）；本协议**不变**，只换 LinkSave 内部的适配器。不同后端能力可能不同，用 `{"op":"caps"}` 查询后端支持的操作，不支持的操作用 `error:"unsupported"` 表达（`move` 已如此）。S3 的 `caps` 与 WebDAV/HTTP 相同（`rename: true`，内部由 CopyObject + DeleteObject 实现）；`location` 形式为 `s3://<bucket>/<prefix>/<path>`（只出现在冲突/备份说明文字中，不含凭据）。

`list` 的 `path: ""` 表示列出 `remote_root` 本身；其他操作仍要求非空相对路径。`/`、`.`、`..` 和绝对路径始终被拒绝。

- **输入**：stdin，一行一个 JSON 操作；
- **输出**：stdout，一行一个 JSON 结果，**顺序与输入严格一致**；
- **退出码**：`0` = 批量已处理（单条可失败）；`3` = 输入非法或配置无法加载（遇到非法行会立即停止）。

请求：

```json
{"op":"get","path":"GBA/<sha>/achievements.json","storage":"default","max_bytes":4194304}
{"op":"put","path":"GBA/<sha>/achievements.json","body":"<base64>","storage":"default"}
{"op":"mkdir","path":"GBA"}
{"op":"list","path":"GBA/<sha>","storage":"default"}
{"op":"list","path":"","storage":"default"}
{"op":"stat","path":"GBA/<sha>/meta.json"}
{"op":"move","from":"GBA/<sha>/achievements.json.tmp","to":"GBA/<sha>/achievements.json"}
{"op":"delete","path":"GBA/<sha>/achievements.json.tmp"}
{"op":"caps","storage":"default"}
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
{"op":"caps","ok":true,"caps":{"get":true,"put":true,"mkdir":true,"list":true,"stat":true,"delete":true,"rename":true}}
```

请求字段：

| `op` | 必填字段 | 可选字段 |
|---|---|---|
| `get` | `path`（文件） | `storage`、`max_bytes` |
| `put` | `path`（文件）、`body`（base64） | `storage` |
| `mkdir` | `path`（目录） | `storage` |
| `list` | `path`（目录；空字符串表示 `remote_root` 根目录） | `storage` |
| `stat` | `path`（文件或目录） | `storage` |
| `move` | `from`、`to` | `storage` |
| `delete` | `path`（文件） | `storage` |
| `caps` | 无 | `storage` |

规则：

| 规则 | 说明 |
|---|---|
| 操作集 | `get` `put` `mkdir` `list` `stat` `move` `delete` `caps`；未知 `op` 是该条错误（`config`），不中断整批 |
| 路径 | **相对 `remote_root`**；拒绝绝对路径、`..`/`.`、空段、反斜杠、控制字符、超长段（200 字节） |
| 父目录 | `put` 不会自动创建父目录；需要先 `mkdir`（与 WebDAV 服务器行为一致） |
| 大小 | `get`/`put` 默认上限 4 MiB，`max_bytes` 可调但硬上限 16 MiB |
| 编码 | `body` 一律 base64（标准字母表，带 padding） |
| 存储 | `storage` 省略时用当前 `active` 同步方式；未知 id 是该条错误 |
| 凭据 | 只由 LinkSave 读取；`remote batch` 不接受 URL、账号或密码字段 |
| 写入 | `put` 内部走临时文件 + MOVE（服务端不支持 MOVE 时回退直写），与同步一致 |

`remote batch` 的 stdout **只有结果行**，不会出现 `LINKSLOT_*` 块。

对 `kind = "lan"` 条目：写操作（`put`/`mkdir`/`move`/`delete`）在批内**第一条写操作前惰性申请** host 写租约，同一批写操作共享并在进程退出时 best-effort 释放；只读批（只含 `get`/`list`/`stat`/`caps`）不申请租约。被其他设备占用时对应结果行给出 `error:"remote-busy"`，不会写 host。

### `linksave cache query [--json]`

读取 `<root>/linksave/Config/cache/*.json`，给前端渲染库视图用；需要可加载的配置（用于计算 `remote_match`）：

```json
{"action":"cache","ok":true,"result":"ok","error":"none",
 "data":{"units":[
   {"platform":"GBA","game":"合金弹头","rom_sha256":"a06b…","kind":"state",
    "core":"mgba","core_build":"build-a","caller":null,"state_mode":"shared",
    "scope":"mgba@build-a-1a2b3c4d",
    "state_format":{"core":"mgba","build":"build-a","mode":"shared"},
    "version":7,"synced_at":"2026-12-08T10:00:00Z","remote_match":true}
 ]}}
```

| 字段 | 含义 |
|---|---|
| `remote_match` | 该缓存的目标是否与当前配置一致；`false` 表示这是另一台服务器/另一个 `remote_root`/另一个 LAN hub 的旧缓存 |
| `synced_at` | 最近一次成功同步的时间（ISO 8601） |
| `version` | 该 unit 的云端版本号 |
| `kind` / `core` | `state`（带核心作用域）或 `sav`（`core` 为 `null`）；私有模式没有核心时 `core` 为 `null` |
| `scope` | 缓存对应的云端 scope（即时存档为 `<core>@<lane>`、`<label>@<lane>` 或裸 lane；旧缓存为 `<core>` / `-`） |
| `state_mode` / `state_format` | 即时存档的身份：`shared`（`build`）或 `private`（`caller`）；电池存档为 `null` |
| `core_build` / `caller` | 共享模式的构建标记 / 私有模式的调用方标识（另一项为 `null`） |

损坏/无法解析的缓存文件会被跳过，不会让命令失败；按 `synced_at` 倒序。

云目标（`webdav`/`http`/`s3`）的缓存仍在 `<data-dir>/Config/cache/<sha256(unit key)>.json`；LAN 目标按逻辑身份 `lan:v1:<host_id>:<hub_id>` 隔离到 `<data-dir>/Config/cache/targets/<sha256(target_id)>/<sha256(unit key)>.json`。因此更换主机 IP/端口仍命中同一 LAN 基线，LAN 与云同步也不会互相覆盖缓存。`units[]` 额外带 `target_id` 字段（云目标为空串）。

### `linksave config set [--url U] [--user U] [--password-stdin] [--remote-root R] [--kind webdav|http|s3] [--bucket B] [--region R] [--access-key K] [--secret-key-stdin] [--session-token-stdin] [--path-style auto|on|off] [--app A] [--ca-cert F] [--insecure] [--active ID] [--timeout-secs N] [--retries N]`

逐行修改 `config.toml`（有 `[[storage]]` 时改当前 active 条目；没有时改旧 `[webdav]`，`--active` 则改旧 sidecar），**保留注释与未涉及的键**。至少指定一项。

> 旧 `storages.toml` 兼容限制：当主配置没有 `[[storage]]`、仍使用 sidecar 时，除 `--active` 外的 URL/用户/密码/remote_root/kind/app 改动写的是 `[webdav]`，而实际同步优先读 sidecar；应直接编辑 sidecar，或迁移到主配置 `[[storage]]`。

| 参数 | 作用 |
|---|---|
| `--url` | 当前同步方式的 `url`；空串表示禁用 |
| `--user` | 当前同步方式的 `username` |
| `--password-stdin` | 从 stdin 读密码写入当前同步方式的 `password`（不接受 argv，避免出现在进程列表里） |
| `--remote-root` | 当前同步方式的 `remote_root`，归一化为 `/a/b` |
| `--kind` | 当前同步方式的 `kind`：`webdav`、`http` 或 `s3` |
| `--bucket` / `--region` / `--access-key` / `--path-style` | 当前 S3 同步方式的 `s3_bucket` / `s3_region` / `s3_access_key` / `s3_path_style` |
| `--secret-key-stdin` / `--session-token-stdin` | 从 stdin 读 S3 密钥 / 临时凭据 token 写入 `s3_secret_key` / `s3_session_token`（不接受 argv，避免出现在进程列表里）；与 `--password-stdin` 一次只能用一个 |
| `--app` | 当前同步方式的 `app`（`layout.json` 应用名；空 = `linksave`） |
| `--ca-cert` | 当前同步方式的私有 CA PEM 路径 |
| `--insecure` | 当前同步方式设 `insecure = true`（仅调试；置 false 需编辑文件） |
| `--timeout-secs` | `[sync] timeout_secs`，1..=600 |
| `--retries` | `[sync] retries`，0..=5 |
| `--active` | 主配置顶层 `active`（有 `[[storage]]` 时）或旧 `storages.toml` 的 `active` |
| `--default-profile` | `[profile] default`（内置名或 profile 文件） |
| `--profile-path` | `[profile] path`（默认 profile 文件，优先于 `default`） |
| `--device-id` | `[device] id`（空串表示自动生成） |
| `--identity-user-agent` | `[identity] user_agent` |
| `--config-log-file` | `[log] file`（相对 `<data-dir>`） |
| `--config-log-level` | `[log] level`（`error`/`warn`/`info`/`debug` 或空串） |

成功时 `data` 为 `{"changed":["url",…],"config":"…/config.toml"}`。值先校验再落盘（URL 走 `Endpoint::parse`，`remote_root` 走同一归一化函数，`log.level` 走 `LogLevel::parse`），不会写出把配置弄坏的文件。

### 局域网同步命令（`linksave lan …`）

需要带 `lan-sync` 的构建；不需要安装 `linksave-server`。所有事件仍是 `schema:"linksave/v1"`、`protocol:1`。

#### `linksave lan host [选项]`

长驻命令：初始化/加载 `<data-dir>/Lan/` 的主机身份、hub、设备注册表，监听 HTTPS 并提供 LAN 对象服务，直到 Ctrl+C/SIGTERM 或 `--idle-exit` 到期。`--json` 下先输出 `ready`，配对窗口开放时再输出 `pairing`，配对成功时输出 `paired`，退出时最后输出唯一一条 `result`：

```json
{"schema":"linksave/v1","protocol":1,"event":"lan","type":"ready","action":"lan.host",
 "data":{"host_id":"lh_3f9a1c2d4e5f6071","hub_id":"hub_7c21a9b0c1d2e3f4a5b6c7d8e9f0a1b2",
         "hub_name":"A的掌机","app":"linksave","remote_root":"","self_storage_id":"lan-self",
         "listen":"0.0.0.0:47800","addresses":[{"addr":"192.168.1.23","port":47800,
         "url":"https://192.168.1.23:47800/v1"}],"spki_sha256":"<64 hex>","lan_api":1}}
{"schema":"linksave/v1","protocol":1,"event":"lan","type":"pairing",
 "data":{"expires_at":"2026-12-21T22:30:00Z","max_devices":16,"code":"ABCD-EFGH",
         "uris":["linksave-lan://v1/pair?addr=192.168.1.23&port=47800&code=ABCD-EFGH"]}}
{"schema":"linksave/v1","protocol":1,"event":"lan","type":"paired",
 "data":{"device_id":"dev_9b2c8f10a1b2c3d4","name":"B的掌机","paired_at":"2026-12-21T22:25:10Z"}}
{"schema":"linksave/v1","protocol":1,"event":"result","action":"lan.host","ok":true,"result":"ok","error":"none",
 "data":{"reason":"signal"}}
```

- `pairing` 事件只在配对窗口开启时输出一次；`data.code` 是展示用配对码（带 `-`），`data.uris` 每个可用地址一条。配对码/URI **只出现在 stdout（以及人类模式 stderr），不写日志文件**。
- `--pair-window 0` 不生成配对码也不输出 `pairing`；`--pair-once` 首个设备成功后立即关闭窗口；默认窗口 300 秒、最多 16 台设备、同一窗口可配多台。5 次错误/确认失败立即关闭窗口。
- `--no-self-enroll` 时 `self_storage_id` 为 `null`，不创建 `lan-self` 条目/本机设备记录。默认会登记本机 self 设备并维护 `lan-self` 或冲突时的 `lan-self-<hub 后 8 位>`，`url = https://127.0.0.1:<实际端口>/v1`。
- `result.data.reason` 为 `"signal"` 或 `"idle"`；正常停止 `result:"ok"`、退出码 0。已有 host 运行时 `host.lock` 被占用，返回 `error:"busy"`、退出码 4。
- 其他选项：`--listen IP:PORT` / `--port PORT`（互斥，仅 IPv4 字面量，允许 `--port 0` 自动分配并在 `ready.listen`/`addresses[].port` 报告实际端口）、`--name`、`--app`、`--max-body BYTES`（1 MiB..=1 GiB）、`--timeout SECS`（单连接空闲超时）、`--no-mdns`、`--allow-public-source`、`--idle-exit SECS`。默认只监听 `0.0.0.0:47800` 并拒绝非回环/非 RFC1918/非链路本地来源。
- 只有 CLI 与 host 都支持 `lan-sync` 时才有上述协议；`linksave-server` 不参与，也没有 `/v1/web/*`、多用户、多库端点。

#### `linksave lan join`

`--uri <linksave-lan://v1/pair?addr=…&port=…&code=…>`，或 `--addr IPv4:PORT --code CODE`（两者互斥）。可选 `--storage-id ID`（缺省 `lan-<hub_id 后 8 位>`）、`--name NAME`、`--device-name NAME`、`--activate`、`--replace`、`--json`。

两轮 SPAKE2 配对（`POST /v1/lan/pair` 的 `hello` → `challenge`、`confirm` → `paired`，配对码不落盘、不写日志）；成功后用本次 TLS 连接的叶证书 SPKI SHA-256 固定主机公钥，并原子写 `config.toml`。失败不写配置；`id` 已存在时退出码 3，`--replace` 只允许覆盖旧的 `kind="lan"` 条目；`--activate` 才会改顶层 `active`。成功 `result.action:"lan.join"`，`data`：

```json
{"storage_id":"lan-1a2b3c4d","name":"A的掌机","kind":"lan","host_id":"lh_…","hub_id":"hub_…",
 "url":"https://192.168.1.23:47800/v1","app":"linksave","remote_root":"","active_changed":false}
```

不返回 token。

#### 管理与发现命令

- `linksave lan discover [--timeout N] [--json]`：P2 可选能力。当前实现返回 `action:"lan.discover"` 与 `data.hosts: []`（不虚构地址、不建立信任）；mDNS 广播/浏览留待 P2，手动地址 + 配对码始终是主路径。
- `linksave lan devices [--json]`：列出本机数据目录的已配对设备（`device_id`/`name`/`created_at`/`last_seen_at`/`revoked`/`is_self`），不包含 `token_sha256` 或 token。`is_self:true` 是 host 自动登记的本机回环客户端（`lan-self`），不占用 16 台 guest 配对名额。
- `linksave lan revoke <DEVICE_ID> [--json]`：原子更新 `devices.json` 将该设备标记为 `revoked:true`；运行中的 host 在下一次鉴权时按文件 mtime/长度重载，无需重启。未知 id 退出码 3。
- `linksave lan reset --force [--json]`：要求显式 `--force`；host 运行中（`host.lock` 被占）返回 `error:"busy"`、退出码 4；停止后清空 `<data-dir>/Lan/`（身份、hub、设备记录）。成功 `data` 含 `removed` 与 `lan_dir`。

#### LAN 错误映射

配对码错误/过期/窗口关闭/未认证/设备被撤销 → `auth`（退出码 1）；SPKI pin 不匹配或 TLS 握手失败 → `cert`（1，未发送 token）；不可达/超时 → `net`/`timeout`（1）；host 正忙/租约无效 → `remote-busy`（1）；hub 不一致 → `hub-changed`（1）；缺字段、`http://`、`remote_root` 非空、`insecure`/`ca_cert` 非法、无 `lan-sync` 构建 → `config`（3）；本地文件/写配置失败 → `fs`（4）；与云同步完全相同的版本/内容冲突仍走既有冲突错误值和退出码 2。客户端不会因 `cert` 自动跳过证书校验；`LINKSAVE_LAN_TOKEN` 独立于 WebDAV 密码环境变量。

### `linksave profile show|validate [文件] [--json]`

前端 profile：把「平台/核心/ROM 扩展名 + 本地目录与存档形态」从 LinkSave 内置表里拿出来，交给前端声明。加载顺序：`--profile` ＞ `LINKSAVE_PROFILE` ＞ `[profile] default` ＞ 内置 `generic`。内置名：`linkslot`（卡布局 + 环形即时存档）、`generic`（单文件即时存档）；也可以给一个 `linksave/profile/1` JSON 文件。若 profile 的 `units.state.scope` 是 `none`，state 单元没有核心维度，`--emulator` 可省略。

- `profile show`：打印**当前生效**的 profile（无 `--profile` 时是内置 `linkslot`）。`data`：

```json
{"id":"demo","source":"/path/profile.json","schema":"linksave/profile/1",
 "platforms":[{"dir":"XYZ","cloud":null,"rom_ext":["xyz"],"cores":["mycore"]}],
 "roots":{"games":"roms","states":"states","saves":"saves"},
 "units":{"state":{"scope":"core","local":"{states}/{platform}/{core}/{game}/","layout":"ring"},
          "sav":{"scope":"none","local":"{saves}/{platform}/{game}.srm"}},
 "state_layout":"ring"}
```

- `profile validate [文件]`：解析并校验，不安装、不读配置；文件参数优先，其次 `--profile` / `LINKSAVE_PROFILE` / 内置默认。成功返回 `result:"ok"`，失败是 `error:"config"`（退出码 3）。

`linksave/profile/1` 的字段：

| 字段 | 必填 | 说明 |
|---|---|---|
| `schema` | 是 | 固定 `linksave/profile/1` |
| `id` | 是 | `[a-z0-9][a-z0-9_-]*`，写入 `resolve` 的 `data.profile` |
| `platforms[]` | 是 | `dir`（本地目录名）、`cloud`（云端段，缺省等于 `dir`，可不同）、`rom_ext`、`cores`（有 `scope:core` 单元时必填；全部 unit 都是 `none` 时可为空） |
| `roots` | 否 | `games`/`states`/`saves`，相对 `<root>`；缺省 `roms`/`states`/`saves` |
| `units.state` | 是 | `scope:"core"\|"none"\|"label"`、`layout:"ring"\|"plain"`、`local`（目录模板以 `/` 结尾） |
| `units.sav` | 是 | `scope:"none"`、`local` 文件模板 |
| `units.<extra>` | 否 | 附加单元（如 `cheats`/`notes`）：`layout:"plain"` = 单文件，`layout:"ring"` = 目录内按 `files.match` 收集多文件；`scope:"core"\|"none"\|"label"`；云目录固定为 `{platform}/{sha}/<unit>[/{scope}]` |
| `units.*.cloud` | 是 | state：`core`/`label` 为 `{platform}/{sha}/state/{scope}`，`none` 为 `{platform}/{sha}/state`；sav：`{platform}/{sha}/sav`；附加单元：`{platform}/{sha}/<unit>[/{scope}]` |
| `units.*.files` / `ring.max` | 否 | `files.match` 是 state 的本地/云端文件名白名单（glob `*`/`?`，必须覆盖 `resume.state`）；附加单元的 `files.match` 必填；`thumbnail` 只用于把缩略图排除出 ring 计数；`files.primary` 目前固定 `resume.state`。sav 仍按单文件路径处理。`ring.max` 固定 10 |

当前边界（V2）：`units` 至少包含 `state`+`sav`，可以声明额外的 unit（`layout:"plain"` 单文件或 `layout:"ring"` 目录多文件）；state 的 scope 支持 `core`/`none`/`label`；sav 固定单文件（云端主文件 `<game>.sav`）；附加 unit 的 `layout:"ring"` 按 `files.match` 收集多文件；`platforms[].cloud` 与 `dir` 可以不同；后端支持 WebDAV（默认）、可选 HTTP（`linksave-server`）与 S3 兼容对象存储（`kind = "s3"`）。`sav` 多文件属于后续候选；超出边界的字段会返回 `config` 错误。

安装 profile 时同时生效的部分：

| profile 字段 | 生效方式 |
|---|---|
| `platforms[].dir` / `cores` / `rom_ext` | 替代内置机种/核心表，用于 `--platform`/`--emulator` 校验与 ROM 自动发现 |
| `platforms[].cloud` | 云端平台段；缺省等于 `dir`。两个前端本地目录可以不同（`gba` / `GBA`），只要 `cloud` 一致就是同一个云端单元 |
| `roots` | 本地 `states/saves/games` 根目录 |
| `units.state.scope` | `core`：云端 `state/<core>/`、`--emulator` 必填；`none`：云端 `state/`、`--emulator` 可省略；`label`：云端 `state/<label>/`、`--scope <label>` 必填 |
| `units.state.layout` | `ring`（目录 + 时间戳环）或 `plain`（单文件 `<game>.state`） |
| `units.state.local` / `units.sav.local` | 本地路径模板，变量 `{states}` `{saves}` `{games}` `{platform}` `{core}` `{label}` `{scope}` `{game}`；`scope:none` 的 state 模板不能含 scope 变量，`scope:label` 必须含 `{label}` 或 `{scope}` |
| `units.state.files.match` / `thumbnail` | 覆盖 state 的本地扫描与 pull 可替换文件集合；不匹配的文件不会被上传/删除 |
| `units.<extra>` | 进入 `layout.json` 的 `units` 与 `sync` 循环；`sync --only <unit>` 可单独同步；`layout:"plain"` 按本地文件名上传单文件，`layout:"ring"` 上传 `files.match` 匹配的多文件到 `<platform>/<sha>/<unit>[/<scope>]/` |

`--profile` 与 `--models-file`/`--layout` 同时出现时 profile 优先；未给 `--profile` 时，显式 `--models-file`/`--layout` 保留 legacy 布局并优先于配置默认 profile，而配置默认 profile 又优先于内置 `generic`。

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

`resolve --json` 的 `data.models_source` 会报 `"builtin"` 或 `"custom"`，方便调用方判断当前生效的是哪套表。若当前生效的是 profile（§5.7），平台/核心以 profile 为准，`models_source` 仍按 `--models-file` 是否激活报告；profile 优先于 `--models-file`。

---

## 7. 本地布局（`--layout`，legacy）

`--layout` 是旧版本地布局选择器，不是默认 profile；新代码优先使用 `--profile`。可用值：`linkslot`（`default` 同义）、`generic`，或一个布局 JSON 文件。

- 不传 `--profile` / `--layout`：使用内置 `generic` profile —— 小写根目录 `states/`/`saves/`/`roms/`，单文件 state。
- `--layout linkslot`：linkSlot 卡布局，`States/<platform>/<core>/<game>/`、`Saves/<platform>/<game>.sav`、`Games/<platform>/`，state 为 ring。
- `--layout generic`：legacy 单文件布局，根目录仍为 `States`/`Saves`/`Games`，只是 state 变成 `<game>.state`；它和内置 `generic` profile 的**小写根目录不同**。
- `--layout <JSON 文件>`：由文件覆盖 roots 与 `state_layout`。

优先级：显式 `--profile` ＞ 显式 `--layout`/`--models-file` ＞ 配置 `[profile]` ＞ 内置 `generic`。

只给 `--models-file`（没有 `--layout`/`--profile`）时仍是 legacy linkSlot 本地布局；需要中性布局请显式 `--profile generic`，或用 `--layout generic`（注意后者根目录仍是大写）。

内置预设：

| 来源 | 即时存档 | 电池存档 |
|---|---|---|
| `--layout linkslot` / `default` | `States/<platform>/<core>/<game>/`（`resume.state` + 时间戳环） | `Saves/<platform>/<game>.sav` |
| `--layout generic` | `States/<platform>/<game>.state`（单文件，无环） | `Saves/<platform>/<game>.sav` |
| 默认 profile `generic` | `states/<platform>/<game>.state`（单文件，无环） | `saves/<platform>/<game>.sav` |

布局文件示例：

```json
{"states_root":"emu/states","saves_root":"emu/saves","games_root":"emu/roms",
 "state_layout":"ring"}
```

`state_layout` 取 `ring`（默认）或 `single`。`single` 只改变本地即时存档形态；云端的 state 文件名仍为 `resume.state`，电池存档仍为 `<game>.sav`，云端布局不随本地布局变化。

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
{"layout": 2, "app": "linksave", "units": ["state", "sav", "cheats"]}
```

| 单元 | 云端目录 | 数据文件 |
|---|---|---|
| 即时存档 | `<platform>/<rom sha256>/state/[<scope>@<lane>/]` | `resume.state` + 时间戳环（`<stamp>.state`/`.png`），外加 `meta.json` |
| 电池存档 | `<platform>/<rom sha256>/sav/` | **layout 2+：`<game>.sav`**；layout 1：`battery.sav`；外加 `meta.json` |
| 附加单元 | `<platform>/<rom sha256>/<unit>[/<scope>/]` | 单文件：本地文件名原样上传；多文件：`files.match` 匹配的文件全部上传；外加 `meta.json` |

即时存档的 `<scope>` 是 core id / label；`scope=none` 时没有 scope。`<lane>` 是由 §5 身份（共享的 core+build，或私有的 caller）派生的短哈希：

- **相同身份**（同 core+build，或同 caller）→ 相同 lane，正常版本/哈希仲裁；
- **不同身份** → 不同 lane，各自一套 `meta.json`/版本/环，互不覆盖；
- 旧版无 lane 的 `<platform>/<sha>/state/[<core-or-label>/]` 视为**未验证的旧数据**：新客户端不会自动信任或自动拉取，只在冲突后用 `--resolve state=download` 显式导入；`state/<core>/` 里的旧 `meta.json` 没有 `state_format`，不会被当作任何身份校验通过。
- `meta.state_format` 记录 `{core, build}`（共享）或 `{core, caller}`（私有）；`resolve`/`status`/`cache query` 输出里的 `mode`（`shared`/`private`）是派生的。`meta.core` 记录 lane 本身；没有 `state_format` 的旧 `meta.json` 只可能是 legacy lane。
- 这套 lane 是 layout 2 的 scope 取值扩展，**不引入 layout 3**；`layout.json` 仍是 2。

`units` 取当前 profile 的 unit 名集合；读取时要求本 profile 的每个 unit 都在，额外 unit 被容忍（新前端加 unit 不会让老读者报错）。`app` 取当前配置的 `[storage].app` / `[webdav].app`（缺省为构建默认 `linksave`；linkSlot 部署写 `app = "linkSlot"`）；同一云端的部署必须写同一个值。

规则：

- **单元身份是 ROM 的 SHA-256**（目录名），游戏名只影响本地目录名与电池数据文件名；
- `meta.json` 的 `files` 里记录数据文件名，`unit.game` 记录推送时的游戏名；拉取时**以 meta 里的文件名为准**，落地成本地 `<game>.sav`；
- 电池文件名随游戏改名：同一 ROM 换名后 push 会上传新名字，并删除该目录里其它 `*.sav` 旧文件；
- **layout 1 只读兼容**：新客户端照常同步旧云端的 `battery.sav`；旧 `state/<core>/` 按 legacy lane 处理（显式导入）。旧客户端遇到 layout 2 会明确报「版本不支持」，不会写坏数据；
- 从 layout 1 迁移到 2 可用 `linksave migrate [--dry-run]` 批量改名并升级 `layout.json`；迁移前旧云端继续按 v1 命名工作。

---

## 9. 兼容性承诺

| 档 | 内容 |
|---|---|
| **稳定** | `schema`、`protocol`、事件名、命令名、参数名（含 `--models-file`、`--layout`、`--data-dir`、`--log-file`、`--log-level`、`--user-agent`、`--scope`、`--rom-sha256`、`--storage`、`--core-build`、`--caller`）、退出码、`result`/`units` 字段与取值、`error` 取值集合（只增不减）、`remote batch` 的 `op` 名与请求/结果字段 |
| **实验** | `stage` 的取值集合、进度事件的有无/频率、`detail` 文本、`data` 中新增字段 |
| **不承诺** | 人类可读文本、日志格式、`config.toml` / 缓存 / `meta.json` / `layout.json` 的内部结构 |

---

## 10. 行协议（旧格式，仍支持）

```
LINKSLOT_STAGE=connect                ← 进度，可多行（旧版可能为 net）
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
