# LinkSave 飞牛（fnOS）应用包

本目录把 `linksave-server` 打包成飞牛应用中心的 `.fpk`，方式参考
`D:\workspace\go\SaveContinue\build\fnos`：

- 一个包同时带 **linux/amd64** 与 **linux/arm64** 两份二进制（manifest `platform=all`），
  启动时按 `uname -m` 选择；
- 服务端是纯 Go（含 `modernc.org/sqlite`），交叉编译不需要 CGO / 交叉工具链；
- 程序目录只读，存档、SQLite 索引、日志都放在飞牛提供的持久化目录 `TRIM_PKGVAR`。

## 构建

在 `server/` 下：

```bash
# Linux / macOS / Git Bash
sh build/fnos/build-fnos.sh

# Windows
build\fnos\build-fnos.bat
```

产物：

```text
server/dist/fnos/linksave.fpk
server/dist/fnos/linksave/            # 打包源码树，可手工检查
server/dist/fnos/INSTALL.md
server/dist/fnos/VERSION.txt
```

脚本按以下顺序查找 `fnpack`：

1. `FNPACK_BIN` 环境变量；
2. `build/fnos/fnpack-*`（本目录带了 Windows 版 `fnpack 1.2.3`）；
3. `PATH` 上的 `fnpack`。

`fnpack` 来自 <https://developer.fnnas.com/>。如果用 Linux 打包，请把
`FNPACK_BIN` 指到 Linux 版 `fnpack`；仓库里的是 Windows 可执行文件。

## 安装与首次启动

1. 飞牛桌面 → 应用中心 → 手动安装 → 选择 `linksave.fpk`。
2. 打开应用入口（HTTP，端口 `8788`）。
3. 首次启动会在应用持久化目录生成：
   - `server.env`：HTTP Basic 账号配置；
   - `credentials.txt`：初始 `admin` 密码；
   - `data/`：LinkSave 云端对象存储（`-root`）；
   - `linksave-server.sqlite`：Web 查询索引；
   - `service.log`：服务日志。
4. 浏览器会弹出 HTTP Basic 登录框，使用 `credentials.txt` 里的
   `admin` / 密码登录。

飞牛的应用数据目录通常是：

```text
/var/apps/linksave/var/
```

（以实际 fnOS 版本为准；脚本使用 `TRIM_PKGVAR`，不硬编码路径。）

## LinkSave 客户端配置

在掌机/PC 的 `linksave/Config/config.toml` 中增加一个 HTTP 存储：

```toml
[[storage]]
id = "fnos"
name = "飞牛 LinkSave"
kind = "http"
app = "linksave"
url = "http://<NAS-IP>:8788/v1"
remote_root = "/linksave"
username = "admin"
password = "<credentials.txt 里的密码>"
```

然后用 `--storage fnos` 同步。存档实际落在飞牛应用数据目录的
`data/linksave/...` 下。

## WebDAV 存储库

本地 HTTP 库始终存在，使用应用数据目录下的存储根。管理员登录后可以直接在
Web“WebDAV”页添加/编辑/删除连接：

- 网页添加的连接保存在服务端配置文件中；启用多用户时默认是 users DB 同目录的
  `linksave-server-libraries.json`，无 users DB 时在管理员存储根父目录；
- 也可以用 `LINKSAVE_SERVER_LIBRARIES` 预置 `libraries.json`，格式见
  `server/configs/libraries.example.json`；
- 网页新增密码保存在该配置文件（服务端本地，权限应限制为仅服务账号可读），
  不会下发浏览器；
- 删除连接只删除配置，不删除 WebDAV 上的存档；
- 旧的 `LINKSAVE_SERVER_BACKENDS`/`-backends` 仍兼容。WebDAV 凭据只保存在服务端。

## 多用户模式

默认是单管理员模式。要启用多用户 Web 登录，在 `server.env` 增加：

```sh
LINKSAVE_SERVER_USERS_DB=/path/to/linksave-server/users.sqlite
LINKSAVE_SERVER_USERS_ROOT=/path/to/linksave-server/users
```

首次启动且 users 数据库为空时，`LINKSAVE_SERVER_USERNAME` /
`LINKSAVE_SERVER_PASSWORD` 只用于创建管理员；之后普通用户由管理员在
Web“用户”页创建。`USERS_ROOT` 与管理员存储根（应用数据目录 `data/`）不能重叠。
LinkSave CLI 仍使用 HTTP Basic；普通用户只能访问自己的本地 HTTP 库。

## 认证与安全

- 首次启动自动生成随机密码，默认**不是匿名服务**；
- 修改账号/密码：编辑 `server.env`，重启应用；
- 想关闭认证：清空 `LINKSAVE_SERVER_USERNAME`（不建议暴露到局域网）；
- `.fpk` 默认用 HTTP（Basic 凭据明文传输）。公网/不可信网络请：
  - 在 `server.env` 加入 `LINKSAVE_SERVER_CERT` / `LINKSAVE_SERVER_KEY` 指向证书（服务端支持 HTTPS），或
  - 放在飞牛反向代理/TLS 终止之后；
- 应用以 `package` 用户运行，数据目录由应用自己持有，不需要额外授权外部文件夹；
- 卸载默认保留 `TRIM_PKGVAR` 数据，重装后可继续使用；删除数据请自行处理。
