#!/bin/sh
# Cross-build `linksave` for the handheld (aarch64, glibc) from a machine that
# has no native toolchain.
#
# Requirements:
#   - a Docker image that already contains rustc + the aarch64 GNU toolchain,
#     e.g. the `linkslot-brick-build` image used by the linkSlot device build.
#     The image sets CARGO_TARGET_DIR=/src/target-brick.
#   - the crates are vendored on the host, so the container needs no network:
#     the script runs `cargo vendor`, writes a temporary `.cargo/config.toml`,
#     builds, and removes both again.
#
# Usage:  build/cross-aarch64.sh [image]
# Output: target-brick/aarch64-unknown-linux-gnu/linkslot/linksave
set -eu

cd "$(dirname "$0")/.."
IMAGE=${1:-${IMAGE:-linkslot-brick-build:latest}}
TARGET=aarch64-unknown-linux-gnu
PROFILE=linkslot

command -v docker >/dev/null 2>&1 || {
	echo "需要 docker" >&2
	exit 1
}

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }

say "vendor 依赖（离线构建用）"
cargo vendor vendor --versioned-dirs >/dev/null
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF
cleanup() { rm -rf .cargo vendor; }
trap cleanup EXIT

say "在 $IMAGE 里交叉编译（$TARGET / $PROFILE）"
docker run --rm -v "$(pwd):/src" -w /src \
	-e CARGO_NET_OFFLINE=true \
	-e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
	-e CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
	-e AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar \
	"$IMAGE" sh -lc \
	"export PATH=/opt/aarch64-linux-gnu-7.5.0-linaro/bin:/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin; \
	 cargo build --profile $PROFILE --features tls-rustls --target $TARGET"

say "完成：target-brick/$TARGET/$PROFILE/linksave"
