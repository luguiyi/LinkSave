#!/bin/sh
# build/fnos/build-fnos.sh — build the fnOS (飞牛) application package (.fpk).
#
# Mirrors SaveContinue's fnOS packaging:
#   1) copy build/fnos/template into dist/fnos/linksave
#   2) stamp build/version.txt into the manifest
#   3) cross-compile linux/amd64 and linux/arm64 binaries into app/server/
#   4) run fnpack to produce linksave.fpk
#
# One package carries both architectures (manifest platform=all); cmd/main
# selects the binary at startup with `uname -m`.
#
# Usage (from any directory):
#   sh build/fnos/build-fnos.sh
#
# fnpack lookup order: FNPACK_BIN > build/fnos/fnpack-* > fnpack on PATH.
# Get fnpack from https://developer.fnnas.com/ (Windows and Linux builds exist).

set -eu

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$HERE/../.." && pwd)"
OUT_DIR="$ROOT_DIR/dist/fnos"
SRC_DIR="$OUT_DIR/linksave"
TPL="$HERE/template"
APP_NAME=linksave

VERSION="$(sed -n '1p' "$ROOT_DIR/build/version.txt" | tr -d '[:space:]' | sed 's/^v//')"
if [ -z "$VERSION" ]; then
    echo "build/version.txt 是空的" >&2
    exit 1
fi
case "$VERSION" in
    [0-9]*) ;;
    *)
        echo "build/version.txt 的版本号必须以数字开头：$VERSION" >&2
        exit 1
        ;;
esac

echo "==> 打包飞牛应用 $APP_NAME（x86 + arm 同一个包）"
echo "    版本: $VERSION"
echo

if [ -d "$SRC_DIR" ]; then
    rm -rf "$SRC_DIR"
fi
mkdir -p "$SRC_DIR"
echo "  [1/4] 复制模板 $TPL -> $SRC_DIR"
cp -R "$TPL/." "$SRC_DIR/"

echo "  [2/4] 写入 manifest 版本号"
(
    cd "$ROOT_DIR"
    go run build/fnos/stamp-manifest.go "dist/fnos/linksave/manifest"
)

echo "  [3/4] 交叉编译 linux/amd64 与 linux/arm64"
(
    cd "$ROOT_DIR"
    CGO_ENABLED=0 GOOS=linux GOARCH=amd64 \
        go build -trimpath \
        -ldflags "-s -w -X github.com/luguiyi/linksave-server/internal/httpapi.Version=$VERSION" \
        -o "dist/fnos/linksave/app/server/linksave-server-amd64" \
        ./cmd/linksave-server
    CGO_ENABLED=0 GOOS=linux GOARCH=arm64 \
        go build -trimpath \
        -ldflags "-s -w -X github.com/luguiyi/linksave-server/internal/httpapi.Version=$VERSION" \
        -o "dist/fnos/linksave/app/server/linksave-server-arm64" \
        ./cmd/linksave-server
)
chmod 0755 "$SRC_DIR/app/server/"* "$SRC_DIR/cmd/"* 2>/dev/null || true

# End-user install instructions live next to the .fpk, not inside it.
cp "$HERE/README.md" "$OUT_DIR/INSTALL.md"
cp "$ROOT_DIR/build/version.txt" "$OUT_DIR/VERSION.txt"
echo "    安装说明: $OUT_DIR/INSTALL.md"

FNPACK="${FNPACK_BIN:-}"
if [ -z "$FNPACK" ]; then
    for candidate in "$HERE"/fnpack-*; do
        [ -f "$candidate" ] || continue
        FNPACK="$candidate"
        break
    done
fi
if [ -z "$FNPACK" ]; then
    FNPACK="$(command -v fnpack 2>/dev/null || true)"
fi
if [ -z "$FNPACK" ]; then
    echo
    echo "找不到 fnpack，无法产出 .fpk。" >&2
    echo "源码树已经组装在 $SRC_DIR" >&2
    echo "拿到 fnpack 后运行：fnpack build --directory $SRC_DIR" >&2
    echo "下载：https://developer.fnnas.com/" >&2
    echo "或指定：FNPACK_BIN=<fnpack 路径> sh build/fnos/build-fnos.sh" >&2
    exit 1
fi

echo "  [4/4] 打包（$FNPACK）"
case "$FNPACK" in
    */*) FNPACK="$(cd "$(dirname "$FNPACK")" && pwd)/$(basename "$FNPACK")" ;;
esac
(
    cd "$ROOT_DIR"
    "$FNPACK" build --directory "$SRC_DIR"
)
if [ -f "$ROOT_DIR/linksave.fpk" ]; then
    mv -f "$ROOT_DIR/linksave.fpk" "$OUT_DIR/"
fi
if [ ! -f "$OUT_DIR/linksave.fpk" ] && [ -f "$SRC_DIR/linksave.fpk" ]; then
    mv -f "$SRC_DIR/linksave.fpk" "$OUT_DIR/"
fi
if [ ! -f "$OUT_DIR/linksave.fpk" ]; then
    echo "没有在 $OUT_DIR 看到 linksave.fpk —— 请检查 fnpack 输出。" >&2
    exit 1
fi

echo
echo "========================================"
echo " 飞牛应用包已就绪"
echo "========================================"
ls -lh "$OUT_DIR/linksave.fpk"
echo
echo "安装：飞牛桌面 - 应用中心 - 手动安装 - 选择 linksave.fpk。"
echo "首次启动会在应用数据目录生成 server.env 与 credentials.txt；"
echo "浏览器打开应用入口后，用 credentials.txt 里的 admin/密码登录。"
echo "========================================"
