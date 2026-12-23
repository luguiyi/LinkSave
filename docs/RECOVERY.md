# 存档恢复、灾备与兼容矩阵

本文说明 LinkSave 各类备份/历史数据的适用范围、恢复步骤和当前边界。它既是运维手册，也是功能验收时的兼容性基线。

## 1. 先选对恢复来源

| 数据位置 | 何时产生 | 能解决什么 | 不能解决什么 |
|---|---|---|---|
| 当前活动存档 | 正常同步/上传 | 日常读写 | 被覆盖前未留历史时无法回到旧进度 |
| 服务端 `.linksave-server/history/` | 通过 LinkSave Server 成功替换旧版前 | 恢复到新版本、撤销恢复、固定重要版本、按策略清理 | 整库磁盘丢失（同在服务端存储库内） |
| 直连 `.linksave-history.<stamp>-<id>/` | CLI 直连 WebDAV/S3 正常同步且内容变化时 | 查看历史、恢复到新版本（保留恢复前当前档） | 跨客户端并发条件写；自动清理/固定 |
| `.conflict.*` 冲突备份 | `--force`、`--resolve upload/download`、本地有未上传修改时 | 强制覆盖后的旧档找回；本地冲突副本可人工/后续工具恢复 | 不完整备份不能恢复；本地 `.conflict.*` 目前尚未自动恢复 |
| 服务端 `.linksave-trash/` | 网页删除或覆盖替换 | 删除单个单元/整游戏后的恢复，覆盖旧版找回 | 清理后不可恢复；不传播跨设备删除 |
| 整库导出 ZIP | `GET /.../export` 或 Web“导出备份” | 整存储库或独立磁盘灾备、空库迁移 | 不含回收站及事务/临时/审计目录；不是自动定时任务 |

回收站、历史、冲突副本可能和当前存档在同一个存储库/磁盘/账号中，**不能替代异地备份**。

## 2. 服务端恢复

### 2.1 游戏详情“历史与恢复”

1. 打开对应存储库 → 管理存档库 → 选择游戏 → 在目标单元点击“历史与恢复”。
2. 历史快照行显示版本、时间、大小、设备、固定状态与核心/格式兼容性。
3. 可执行：
   - **恢复为新版本**：把所选内容发布为新当前版本，保留恢复前当前版本；不兼容即时存档按钮禁用。
   - **固定/取消固定**：固定版本不会被清理。
   - **清理未固定旧快照**：保留最新已验证版本与固定版本。
   - **恢复云端冲突备份**：仅当清单完整且实际字节复验通过时可点。
4. 若目标期间发生变化，接口返回 `409 stale_confirmation`，页面刷新后需重新确认。

### 2.2 HTTP API

- 列出历史：`GET /v1/web/libraries/{id}/history?platform=GBA&sha=<sha>&unit=sav`
- 恢复历史：`POST /v1/web/libraries/{id}/history/restore`
- 固定：`POST /v1/web/libraries/{id}/history/pin`
- 清理：`POST /v1/web/libraries/{id}/history/prune`（支持 `dry_run`）
- 列出/恢复云端冲突备份：`GET /conflicts`、`POST /conflicts/restore`
- 回收站恢复：`POST /v1/web/libraries/{id}/trash/restore`
- 校验：`GET /v1/web/libraries/{id}/verify`
- 审计：`GET /v1/web/libraries/{id}/audit?limit=100`

写接口均需 `X-LinkSave-Web: 1`，只读库拒绝写入。具体字段以 [HTTP-BACKEND.md](../server/docs/HTTP-BACKEND.md) 为准。

## 3. CLI 恢复与校验

```bash
# 只读校验云端活动单元（逐文件实际大小/SHA-256）
linksave verify --platform GBA --emulator mgba --game "合金弹头" --json

# 查看云端历史/冲突备份与本机冲突副本
linksave history --platform GBA --emulator mgba --game "合金弹头" --json

# 从云端历史或冲突备份恢复为新版本（恢复前另存当前版）
linksave restore --platform GBA --emulator mgba --game "合金弹头" \
  --snapshot .linksave-history.<stamp>-<id> --json
```

- `history` 中 `source=local` 表示本机冲突副本；查看 `restore_supported` 与 `unit` 字段：本机 `sav` 可用下述 `--local` 流程恢复，本机 `state` 目录副本仍为 `restore_supported=false`。
- `restore` 只接受 `.linksave-history.*` 或 `.conflict.*`；先校验 manifest `complete=true`、旧 `meta.json` 与全部文件字节，再上传载荷、最后提交新 `meta.json`。
- 恢复前当前版本会先写为新的 `.linksave-history.*`，因此可以再次恢复该版本撤销。
- 本机冲突副本可用 `linksave restore --local` 恢复：先校验隐藏清单与实际字节，把当前本地档/单元另存为新冲突副本，再写回选中内容（电池档原子写回；即时存档先同卷暂存回读校验，再逐文件替换并清理快照外的新增文件）。`history` 会把本机 sav/state 条目标为可恢复。
- 若已升级到 LinkSave Server 的 Web 恢复弹窗，可在设备执行 `linksave conflicts export --out local-conflicts.tar`，在游戏“历史与恢复”中“选择本机恢复包（.tar）”。服务端会校验 TAR 清单与每个文件字节，列出与当前单元匹配的冲突副本；选择“恢复为云端新版本”后会保留当前云端版本、生成新版本并更新历史，之后设备通过正常同步拉取。Web 不会也不能直接读写设备本地文件；恢复包只包含完整且校验通过的本机冲突副本。

## 4. 整库灾备与演练

1. **导出**：存储库卡片“导出备份”或：
   ```bash
   curl -f -H 'Authorization: Basic ...' \
     http://127.0.0.1:8788/v1/web/libraries/local/export \
     -o linksave-library.zip
   ```
   归档包含活动存档、历史快照、云端冲突备份、`layout.json`；排除回收站、事务、临时和审计目录。
2. **保存**：把 ZIP 放到与存储库不同的磁盘、NAS 目录或云账号；建议至少保留两份、按容量规划轮换，并记录校验和。
3. **导入**：目标必须是空存储库，通过 Web“导入备份”或 `POST /v1/web/libraries/{id}/import`（≤1 GiB）。服务端会：
   - 拒绝路径穿越、重复路径和禁止导入的瞬态目录；
   - 写入后逐个复验活动单元与每份历史快照；
   - 任一步失败则回滚已写文件，不覆盖已有游戏。
4. **演练验收**：
   - 在另一个空目录/新 Server 实例导入；
   - `GET /verify` 返回 `healthy=true`；
   - 游戏列表、活动版本、历史版本、已固定版本数量与源库一致；
   - 从历史恢复一次并确认生成新版本、旧当前版本仍可找回；
   - 删除源存储库后仍可从独立备份完成上述步骤。

## 5. 兼容矩阵与已知限制

| 组合/能力 | 现状 | 说明 |
|---|---|---|
| LinkSave CLI 0.0.10 + Server 0.3.10 布局 `layout:2` | 兼容 | 服务端新增字段/隐藏目录不影响旧客户端读取；旧客户端直接对象写入受活动单元保护，须走临时文件+MOVE |
| HTTP 后端对象上传统一临时 PUT/MOVE | 兼容并增强 | 服务端隐藏暂存临时对象，数据 MOVE 不触碰活动区，`meta.json` MOVE 才提交整单元；陈旧基线返回 `409 stale_base` |
| 旧客户端直接 PUT 覆盖活动单元文件 | 被拒绝 | 返回 `409 use_atomic_move`；需升级或改用临时文件+MOVE/网页接口 |
| 直连 WebDAV/S3 普通同步 | 有历史，无跨客户端 CAS | 内容变化前写 `.linksave-history.*` 并校验；两个客户端并发同步仍可能后写者覆盖先写者（协议无远端锁/条件写），应在同一单元避免并发强写 |
| 直连 WebDAV/S3 恢复中途断电 | 无服务端整单元事务 | CLI 先校验备份，再逐个上传；HTTP 后端可利用整单元暂存；直连后端仍受既有上传顺序窗口影响 |
| 即时存档 + 电池存档 | 独立单元 | 历史/恢复不承诺跨单元成对快照；即时存档额外观测 core/state_format 兼容性 |
| 本地 `.conflict.*` 副本 | 可查、可自动恢复、可导入 Web | 写入校验清单，CLI history 可列出；`restore --local` 校验并先备份当前本地档/单元后恢复；`conflicts export --out` 打包后在 Web“历史与恢复”上传，可恢复为云端新版本（不直接写回设备） |
| 跨设备删除 | 仅删云端副本 | 没有墓碑/删除世代；离线设备保留本地存档时下次普通同步可能重传；所有设备删除需另行清理各设备 |
| 自动周期清理/定时备份 | 手动 | 服务端提供 `history/prune`（支持固定保护与 dry_run）与导出接口；未内置定时任务，需由运维计划任务/备份系统触发 |
| 第三方 WebDAV 实现差异 | 未全量实测 | 当前测试使用内置 WebDAV mock 与 Server 自身；Nutstore 等第三方条件请求/原子 MOVE 差异需发布前专项验收 |
| 真实模拟器读档/断电 | 未在本次自动化覆盖 | 恢复前后建议先导出备份并在目标机实机确认；发布验收须包含实机读档与至少一次异地还原演练 |

## 6. 每次发布前最小验收

- 服务端：`go test ./...`、`go vet ./...`、JS syntax check。
- 客户端：`cargo test --lib --tests`、`cargo fmt --check`。
- 新设备 / 空环境：导出→空库导入→`/verify` 健康→历史恢复新版本→撤销恢复。
- 并发：两个独立客户端/会话基于同一旧版提交，只允许一个成功，另一个收到冲突/过期且数据与清单一致。
- 故障注入：清单写失败、发布移动失败、重启恢复均保留完整旧版或新版。
- 真机：恢复后的存档由对应模拟器成功读取。
