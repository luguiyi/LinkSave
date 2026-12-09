# LinkSave

WebDAV 存档同步 CLI。把一个游戏的一组存档文件在**本地目录**与**远端 WebDAV** 之间做带版本仲裁的双向同步；冲突时把决定权交回调用方。

它从 linkSlot 的云存档 CLI 中拆分而来，只保留云存档相关能力。

- 快速接入：[docs/QUICKSTART.md](docs/QUICKSTART.md)
- 机器接口：[docs/PROTOCOL.md](docs/PROTOCOL.md)
- 配置说明：[docs/CONFIG.md](docs/CONFIG.md)

```bash
cargo build --release
./target/release/linksave version --json
```

## 能力

- 单元身份：`platform` + `emulator` + `game` + ROM 全文 SHA-256
- 两个同步单元：`state`（即时存档，多文件）与 `sav`（电池存档，单文件）
- 三方版本仲裁：本地 / 云端 / 上次同步缓存 → 推送、拉取、无操作或冲突
- 传输一致性：临时文件 + 原子替换、journal、覆盖前备份、残留恢复、单元锁
- 冲突呈现：云端/本地版本、设备、时间、文件数、备份路径
- 机器接口：`--json`（NDJSON：事件流 + 一条结果）

不包含：mods（Lua 运行时）、成就同步、游戏时长合并。

## 命令

| 命令 | 说明 |
|---|---|
| `linksave version [--json]` | 版本与能力探测 |
| `linksave resolve --platform … --emulator … --game … [--rom FILE] [--json]` | 解析单元身份（不联网、不写盘） |
| `linksave status --platform … --emulator … --game … [--offline] [--json]` | 只读对比；`--offline` 只读缓存 |
| `linksave sync … [--json]` | 智能双向同步 |
| `linksave push` / `linksave pull … [--json]` | 单方向 |
| `linksave config init\|show\|set …` | 生成/查看/修改配置 |
| `linksave cache query [--json]` | 本地缓存列表（库视图） |
| `linksave migrate [--dry-run] [--json]` | layout 1 → 2 云端迁移 |
| `linksave remote batch` | 扩展用 NDJSON 远程读写 |

高级参数：`--profile`（前端档案：平台/核心/本地存档形态；缺省 `generic`，linkSlot 卡用 `linkslot`）、`--models-file`（自定义机种/核心表）、`--layout`（本地目录布局）、`--data-dir`（私有数据目录，默认 `<root>/linksave`）、`--log-file` / `--log-level`（日志路径与级别）、`--user-agent`（WebDAV 身份）；对应的 `LINKSAVE_*` 环境变量见 [docs/PROTOCOL.md](docs/PROTOCOL.md) 与 [docs/CONFIG.md](docs/CONFIG.md)。

完整参数见 `linksave --help`。

## 用法示例

拿到单元身份与路径（linkSlot 卡需 `--profile linkslot`；不带 profile 时使用中性 `generic`）：

```bash
linksave resolve --profile linkslot --platform GBA --emulator mgba --game "合金弹头" --rom run.gba --json
```

```json
{"schema":"linksave/v1","protocol":1,"event":"result","action":"resolve","ok":true,
 "data":{"unit":{"platform":"GBA","emulator":"mgba","game":"合金弹头","rom_sha256":"a06b…"},
         "local":{"state_dir":"…/States/GBA/mgba/合金弹头","sav_path":"…/Saves/GBA/合金弹头.sav"},
         "remote":{"game_dir":"GBA/a06b…","state_dir":"GBA/a06b…/state/mgba","sav_dir":"GBA/a06b…/sav"}}}
```

同步并读取结果：

```bash
linksave sync --profile linkslot --platform GBA --emulator mgba --game "合金弹头" --json
```

```json
{"schema":"linksave/v1","protocol":1,"event":"stage","stage":"net"}
{"schema":"linksave/v1","protocol":1,"event":"direction","direction":"upload"}
{"schema":"linksave/v1","protocol":1,"event":"result","action":"sync","ok":true,
 "result":"ok","error":"none","direction":"upload","version":8}
```

冲突时退出码为 `2`，`result` 为 `conflict`，`conflict_units` 列出冲突单元；**未给 `--resolve` 时本地与云端都不会被写入一个字节**。

```bash
# 用户选择"覆盖云端"后
linksave sync … --resolve upload --json
```

## 构建

```bash
# 默认：HTTP only，无 C 工具链即可编译（Windows/macOS/Linux）
cargo build --release

# 发行版：必须启用 TLS
cargo build --release --features tls-rustls

# 掌机（aarch64, glibc）：
cargo build --release --features tls-rustls --profile linkslot --target aarch64-unknown-linux-gnu
```

离线交叉编译（aarch64，本机 Docker，镜像里需带 aarch64 GNU 工具链）：

```bash
build/cross-aarch64.sh linkslot-brick-build:latest
# 产物：target-brick/aarch64-unknown-linux-gnu/linkslot/linksave
```

可选 feature：

| feature | 作用 |
|---|---|
| `tls-rustls` | HTTPS（rustls + webpki-roots，可选 `ca_cert`） |


> 默认构建遇到 `https://` 会明确报配置错误（退出码 3），不会静默降级。

## 设备部署

FAT32 卡没有可执行位，必须经 `/bin/sh` 启动。卡内结构：

```
System/linkSlot/bin/linkslot_sync      ← linksave 二进制
System/linkSlot/shell/linkslot.sh      ← 启动包装（exec /lib/ld-linux-aarch64.so.1 …）
linksave/Config/config.toml            ← 配置（linkSlot 卡用 --data-dir linkSlot）
```

`linkslot.sh` 只做一件事：设置 `SLOT_ROOT` 并 exec 二进制；linkSlot 卡还需传 `--data-dir linkSlot`。宿主调用时把每个参数作为独立 argv 传入，不要拼 shell 字符串。

## 配置

`linksave/Config/config.toml`（`linksave config init` 生成；`--data-dir` 可换整个私有目录，完整字段、默认值、校验与 `storages.toml` 见 [docs/CONFIG.md](docs/CONFIG.md)）：

```toml
[webdav]
url = "https://dav.example.com/dav"
remote_root = "/linkSlot"
username = "user"
password = ""

[device]
id = ""          # 留空则按设备型号自动生成

[sync]
timeout_secs = 20
retries = 2
keep_remote = false
```

密码也可以用环境变量 `LINKSLOT_WEBDAV_PASSWORD` 提供，避免明文落卡。

云端根必须属于同一 `app`（默认 `"linksave"`；linkSlot 部署显式写 `app = "linkSlot"`）。多人共用一台 WebDAV 服务器时，各自配置不同的 `remote_root`。

## 测试

```bash
cargo test
```

`tests/support/` 里是一个进程内 mock WebDAV 服务器，覆盖推送、拉取、冲突、断电恢复、JSON 契约等场景。

## 许可

GPL-3.0-or-later，见 [LICENSE](LICENSE)。
