# 接入快速开始

面向第三方前端/调用方：从拿到二进制到完成一次同步的最短路径。
完整字段见 [CONFIG.md](CONFIG.md)，完整机器契约见 [PROTOCOL.md](PROTOCOL.md)。

---

## 0. 调用方式

- 通过 **argv 数组**启动 `linksave`，一次调用做一件事；不要把参数拼成 shell 字符串（游戏名可能含中文/空格）。
- 设备上 FAT32 卡没有执行位，经 `/bin/sh System/linkSlot/shell/linkslot.sh` 启动；桌面直接执行。
- 存档根目录：`--root <DIR>`，否则 `LINKSAVE_ROOT`，否则 `SLOT_ROOT`，否则 `/mnt/sdcard`。
- 私有数据目录：`--data-dir <DIR>`，默认 `<root>/linksave`（配置/缓存/锁/设备号/日志）；公共存档目录由 profile 决定（`generic` 为 `states/`/`saves/`/`roms/`，`linkslot` 为 `States/`/`Saves/`/`Games/`）。
- 日志：`--log-file <FILE>`（默认 `<data-dir>/Logs/linksave.log`，`none` 关闭）、`--log-level error|warn|info|debug`；也可用 `LINKSAVE_LOG_FILE` / `LINKSAVE_LOG_LEVEL`。
- 设备侧联网与身份：联网由前端/主机负责；`--user-agent <STR>`（默认 `linksave/<版本>`）可用 `LINKSAVE_USER_AGENT` 覆盖。
- 前端档案：`--profile generic|linkslot|<JSON 文件>`（也可用 `LINKSAVE_PROFILE`）；缺省 `generic`，linkSlot 卡显式传 `linkslot`。`profile show --json` 看当前生效档案，`profile validate <文件>` 只校验不安装。
- stdout 只放机器输出；人类可读文本走 stderr。
- 不想自己解析行协议就始终加 `--json`，按 NDJSON 解析。

---

## 1. 探测版本与能力

```bash
linksave version --json
```

```json
{"schema":"linksave/v1","protocol":1,"event":"result","action":"version","ok":true,
 "result":"ok","error":"none","version":"0.0.9",
 "features":["sync","status","resolve","state","sav","conflict-resolve","remote-batch","custom-models","custom-layout","data-dir","log-control","user-agent","profile","storage-trait","config-owned","rom-sha256","hash-cache","http-backend","state-format"]}
```

- 用 `features` 判断能力，**不要比较版本号**。
- `protocol` 是机器契约版本；不兼容变化才会递增。
- 这一步不需要配置文件。

---

## 2. 准备配置

首次部署：

```bash
linksave config init --root /mnt/sdcard
```

然后编辑 `<data-dir>/Config/config.toml`（默认 `<root>/linksave/Config/config.toml`），或逐项写入：

```bash
printf '%s' "$WEBDAV_PASSWORD" | linksave config set \
  --root /mnt/sdcard \
  --url "https://nas.example.com/dav" \
  --user "rg34xx" \
  --password-stdin \
  --remote-root "/linkSlot" \
  --json
```

检查当前生效值（不会输出密码）：

```bash
linksave config show --json
```

- 密码也可以只放在环境变量 `LINKSLOT_WEBDAV_PASSWORD` 里，不写进配置文件。
- 完整字段、默认值、校验、`storages.toml` 多存储配置见 [CONFIG.md](CONFIG.md)。
- HTTPS 需要带 `tls-rustls` 的构建；默认构建遇到 `https://` 会以退出码 3 拒绝。

### 可选 HTTP 后端

默认仍是 WebDAV。如果要自建 `linksave-server`：

```bash
cd server
go build -o bin/linksave-server ./cmd/linksave-server
./bin/linksave-server -listen 127.0.0.1:8788 -root ./data -username alice
```

在配置里增加 `kind = "http"` 的 `[[storage]]`，`url` 用 `http://127.0.0.1:8788/v1`；同步时用 `--storage <id>` 选择。服务端 API 与部署见 [server/README.md](../server/README.md)。

### S3 兼容对象存储

支持 AWS S3、Cloudflare R2、Backblaze B2（S3 API）、MinIO 等。在 `config.toml` 里增加一个 `kind = "s3"` 的 `[[storage]]`（完整字段见 [CONFIG.md](CONFIG.md) §3.1）：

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
export LINKSAVE_S3_SECRET_KEY='your-secret-access-key'
linksave config show --json                       # 只显示 s3_secret_key_set，不输出密钥
linksave sync --storage r2 --platform GBA --game "合金弹头" --json
```

不传 `--storage` 时使用 `active` 指向的同步方式；命令、JSON 契约和云端布局与 WebDAV 完全一致，无需迁移。MinIO 常用 `s3_path_style = "on"`，R2 用 `s3_region = "auto"`。

---

## 3. 解析存档单元

```bash
linksave resolve --platform GBA --game "合金弹头" --json
```

```json
{"schema":"linksave/v1","protocol":1,"event":"result","action":"resolve","ok":true,
 "data":{
   "unit":{"platform":"GBA","emulator":"","scope":null,"game":"合金弹头","rom_sha256":"a06b…",
           "caller":"generic"},
   "state_format":{"core":"","caller":"generic","mode":"private"},
   "state_mode":"private",
   "models_source":"builtin",
   "profile":"generic",
   "device_id":"rg34xx-a1b2c3d4",
   "local":{"state_dir":"…/states/GBA/合金弹头.state","sav_path":"…/saves/GBA/合金弹头.sav"},
   "remote":{"game_dir":"GBA/a06b…","state_dir":"GBA/a06b…/state/private-generic-1a2b3c4d",
             "state_legacy_dir":"GBA/a06b…/state","sav_dir":"GBA/a06b…/sav"},
   "units":[
     {"kind":"state","local":"…/states/GBA/合金弹头.state","remote":"GBA/a06b…/state/private-…"},
     {"kind":"sav","local":"…/saves/GBA/合金弹头.sav","remote":"GBA/a06b…/sav"}
   ]}}
```

- **不联网、不写盘**，可以对列表里的每个游戏调用。
- `rom_sha256` 是云端身份；改名不改单元。
- 即时存档默认按前端 profile 走**私有 lane**（同一前端跨设备共享）；传 `--core-build <构建戳>` 切到**共享 lane**（同构建直接同步），`--caller <ID>` 可进一步细分私有 lane。只同步电池存档用 `--only sav`。
- 旧版 `state/<core>/` 是没有身份的 legacy lane，新客户端只在冲突后用 `--resolve state=download` 导入。
- 省略 `--rom` 时会在 `<root>/roms/<platform>/` 下按游戏名找唯一 ROM；找不到或找到多个会以退出码 3 报错，这时传 `--rom`。
- 配置存在时只读取 `[device].id`，不会因为配置缺失而失败。
- 以上是默认 `generic` profile；linkSlot 卡需加 `--profile linkslot --data-dir linkSlot`，`units.state.scope=core` 的 profile 还要加 `--emulator <core>`。

---

## 4. 查看状态

```bash
# 联网对比
linksave status --platform GBA --game "合金弹头" --json

# 完全不访问网络，只看本地缓存
linksave status --platform GBA --game "合金弹头" --offline --json
```

- 联网时看结果里的 `units` 数组：每个单元（`state`/`sav`）的 `result`、`version`、`cloud`/`local`。
- `--offline` 时看 `data.state` / `data.sav`：`cached_version` 是**上次成功同步**的云端版本，不是实时版本。
- `--offline` 不联网，但仍要求配置文件存在（用于判断缓存属于哪个云端目标）。

---

## 5. 同步

```bash
linksave sync --platform GBA --game "合金弹头" --json
```

一次 `sync` 会：

1. 输出零或多条 `stage` / `direction` 进度事件（可丢失、可重复）；
2. 最后输出**恰好一条** `result`，一定是最后一行；
3. 退出码与 `result`/`error` 语义一致。

常用参数：

| 参数 | 用途 |
|---|---|
| `--only <unit>` | 只处理一个单元（state/sav 或附加 unit） |
| `--resolve upload\|download` | 冲突时覆盖云端 / 覆盖本地 |
| `--resolve state=upload,sav=download` | 按单元指定方向 |
| `--expect state=12,sav=7` | 提交前校验云端版本，变化则 `changed-since` 中止 |
| `--full` | 忽略差量，整单元重传/重下 |

单方向命令：`push`（本地→云端）、`pull`（云端→本地）；`--force` 强制覆盖并先备份被覆盖方。

---

## 6. 冲突处理

带 `--resolve` 的冲突由调用方决定方向；不带时：

- 退出码 **2**；
- `result` 为 `conflict`；
- `conflict_units` 列出冲突单元；
- 顶层 `cloud` / `local` 带版本、设备、时间；`units[]` 里也有每侧信息；
- **本地与云端都不会被写入一个字节**。

推荐流程：

1. 解析 `result == "conflict"`；
2. 弹出选择页，展示 `cloud`/`local` 的 `version`、`device`、`updated_at`、`files`；
3. 用户选择后重新执行，带上 `--resolve`（可只指定冲突单元）；
4. 如果用户决策期间可能过时，先用 `status` 再读版本，并用 `--expect` 让云端变化时以 `changed-since` 中止。

```bash
# 即时存档用本地覆盖云端，电池存档用云端覆盖本地
linksave sync --platform GBA --game "合金弹头" \
  --resolve state=upload,sav=download --json
```

---

## 7. 结果与错误处理

退出码：

| 码 | 含义 |
|---|---|
| 0 | 成功，或无事可做（`ok` / `noop`） |
| 1 | 网络 / 远端（`net` `auth` `cert` `clock` `server` `timeout`） |
| 2 | 冲突或需要用户决策（`no-cache` `remote-newer` `forked` `remote-rollback` `changed-since`） |
| 3 | 配置错误 |
| 4 | 本地文件/校验错误，或同步锁被占用（`fs` `verify` `busy`） |

`result` 取值：`ok` `noop` `partial` `conflict` `error`。

| `result` / `error` | 前端建议 |
|---|---|
| `ok` | 正常完成 |
| `noop` | 已是最新，无需展示错误 |
| `partial` | 部分单元成功、至少一个失败；**成功单元已提交**，展示失败单元并可重试；退出码按失败单元的 `error` 类别 |
| `no-cache` | 云端有、本地有内容但没有基线：让用户选覆盖方向（`--resolve`） |
| `remote-newer` | 云端有更新版本：提示先 `pull`，确认覆盖才 `--force` |
| `forked` | 两端都改过：冲突选择页 |
| `remote-rollback` | 云端版本回退：不要自动覆盖，提示人工确认 |
| `changed-since` | `--expect` 已过时：重新 `status` 后再让用户选 |
| `busy` | 另一个 LinkSave 正在同步：稍后重试，不要并行跑 |
| `net` / `timeout` | 检查前端/主机的联网状态；LinkSave 不再管理 Wi-Fi |
| `auth` / `cert` / `clock` | 检查账号/证书/设备时间 |
| `server` | 服务端 4xx/5xx；可重试，持续失败查远端/服务端 |
| `fs` / `verify` | 本地存储或校验失败；`verify` 建议重新 `pull` |
| `config` | 配置缺失或非法；指向 `config init` / 配置文件 |

---

## 8. 解析约定

- `--json` 下 stdout 是 NDJSON：零或多条 `stage`/`direction` 事件，最后恰好一条 `result`；**不会有 `LINKSLOT_*` 行**。
- 进度事件是尽力而为的：允许一条都没有，也允许重复；只依赖 `result`。
- 未知字段必须忽略：新增字段不算破坏性变更。
- `detail` 是人类可读文本，不要拿它做逻辑判断；逻辑判断只用 `result` / `error` / `action` / `units` / `data`。
- 行协议（`LINKSLOT_*`）仍支持，但新接入方请用 `--json`。
- 退出码与 `result` 的类别一致；遇到未识别的 `error` 按“错误”处理并展示 `detail`。

---

## 9. 扩展与高级入口

| 场景 | 文档 |
|---|---|
| 扩展二进制通过 LinkSave 读写云端（NDJSON，`get/put/mkdir/list/stat/move/delete`） | [PROTOCOL.md](PROTOCOL.md) 的 `remote batch` 一节 |
| 自定义机种/核心表、ROM 扩展名 | [PROTOCOL.md](PROTOCOL.md) 的 `--models-file` 一节 |
| 自定义本地目录布局（`generic` / JSON） | [PROTOCOL.md](PROTOCOL.md) 的 `--layout` 一节 |
| 从 layout 1 迁移云端到 2 | [PROTOCOL.md](PROTOCOL.md) 的 `linksave migrate` 一节 |
| 本地缓存列表（库视图） | [PROTOCOL.md](PROTOCOL.md) 的 `linksave cache query` 一节 |

---

## 10. 最小验证序列

```bash
linksave version --json
linksave config show --json
linksave resolve --platform GBA --game "合金弹头" --json
linksave status  --platform GBA --game "合金弹头" --json
linksave sync    --platform GBA --game "合金弹头" --json
```

每一步都检查最后一条 `result` 和进程退出码；失败时优先看 `error`，`detail` 只用于展示。
