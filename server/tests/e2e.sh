#!/bin/sh
# Cross-language smoke test: real Go server + real LinkSave binary.
#
# Usage:
#   LINKSAVE_BIN=../target/debug/linksave ./tests/e2e.sh
#
# The script expects curl. It uses a temporary root and a fixed test port; set
# PORT to avoid a conflict.
set -eu

SERVER_BIN=${SERVER_BIN:-./bin/linksave-server}
LINKSAVE_BIN=${LINKSAVE_BIN:-../target/debug/linksave}
PORT=${PORT:-18788}
ROOT=$(mktemp -d "${TMPDIR:-/tmp}/linksave-http-e2e.XXXXXX")
SERVER_LOG="$ROOT/server.log"
SERVER_PID=

cleanup() {
	if [ -n "$SERVER_PID" ]; then
		kill "$SERVER_PID" 2>/dev/null || true
		wait "$SERVER_PID" 2>/dev/null || true
	fi
	rm -rf "$ROOT"
}
trap cleanup EXIT INT TERM

[ -x "$SERVER_BIN" ] || { echo "missing server binary: $SERVER_BIN" >&2; exit 1; }
[ -x "$LINKSAVE_BIN" ] || { echo "missing linksave binary: $LINKSAVE_BIN" >&2; exit 1; }

mkdir -p "$ROOT/data" "$ROOT/sd/linksave/Config"
LINKSAVE_SERVER_INDEX="$ROOT/index.sqlite" \
	"$SERVER_BIN" -listen "127.0.0.1:$PORT" -root "$ROOT/data" \
	-username alice -password secret >"$SERVER_LOG" 2>&1 &
SERVER_PID=$!

i=0
while [ "$i" -lt 50 ]; do
	if curl -fsS -u alice:secret "http://127.0.0.1:$PORT/v1/health" >/dev/null 2>&1; then
		break
	fi
	i=$((i + 1))
	sleep 0.1
done
curl -fsS -u alice:secret "http://127.0.0.1:$PORT/v1/health" >/dev/null || {
	cat "$SERVER_LOG" >&2
	exit 1
}

cat >"$ROOT/sd/linksave/Config/config.toml" <<EOF
active = "http"

[[storage]]
id = "http"
name = "HTTP"
kind = "http"
app = "linksave"
url = "http://127.0.0.1:$PORT/v1"
remote_root = "/ns"
username = "alice"
password = "secret"

[profile]
default = "generic"

[log]
level = "debug"
EOF

OPS=$(cat <<'EOF'
{"op":"mkdir","path":"GBA/abc"}
{"op":"put","path":"GBA/abc/hello.txt","body":"aGVsbG8="}
{"op":"stat","path":"GBA/abc/hello.txt"}
{"op":"get","path":"GBA/abc/hello.txt"}
{"op":"list","path":"GBA/abc"}
{"op":"move","from":"GBA/abc/hello.txt","to":"GBA/abc/world.txt"}
{"op":"delete","path":"GBA/abc/world.txt"}
{"op":"get","path":"GBA/abc/world.txt"}
EOF
)
OUT=$(printf '%s\n' "$OPS" | "$LINKSAVE_BIN" remote batch --root "$ROOT/sd")
printf '%s\n' "$OUT" | grep -q '"ok":true,"op":"mkdir"' || { echo "$OUT"; exit 1; }
printf '%s\n' "$OUT" | grep -q '"ok":true,"op":"put"' || { echo "$OUT"; exit 1; }
printf '%s\n' "$OUT" | grep -q '"ok":true,"op":"move"' || { echo "$OUT"; exit 1; }
printf '%s\n' "$OUT" | grep -q '"missing":true,"ok":true,"op":"get"' || { echo "$OUT"; exit 1; }

mkdir -p "$ROOT/sd/roms/GBA" "$ROOT/sd/states/GBA"
printf 'DEMO-ROM' >"$ROOT/sd/roms/GBA/demo.gba"
printf 'STATE-BYTES' >"$ROOT/sd/states/GBA/Demo.state"
"$LINKSAVE_BIN" sync --root "$ROOT/sd" --platform GBA --game Demo \
	--rom "$ROOT/sd/roms/GBA/demo.gba" --json >"$ROOT/sync1.out"
grep -q '"result":"ok"' "$ROOT/sync1.out" || { cat "$ROOT/sync1.out"; exit 1; }

rm -f "$ROOT/sd/states/GBA/Demo.state"
rm -rf "$ROOT/sd/linksave/Config/cache"
"$LINKSAVE_BIN" sync --root "$ROOT/sd" --platform GBA --game Demo \
	--rom "$ROOT/sd/roms/GBA/demo.gba" --json >"$ROOT/sync2.out"
grep -q '"result":"ok"' "$ROOT/sync2.out" || { cat "$ROOT/sync2.out"; exit 1; }
[ "$(cat "$ROOT/sd/states/GBA/Demo.state")" = "STATE-BYTES" ] || {
	echo "state was not restored" >&2
	exit 1
}

# Embedded web console + its read-only API (same Basic auth as the object API).
curl -fsS -u alice:secret "http://127.0.0.1:$PORT/" | grep -q "LinkSave" || {
	echo "web console is not served" >&2
	exit 1
}
curl -fsS -u alice:secret "http://127.0.0.1:$PORT/assets/app.js" | grep -q "fetch" || {
	echo "embedded app.js is not served" >&2
	exit 1
}
OVERVIEW=$(curl -fsS -u alice:secret "http://127.0.0.1:$PORT/v1/web/overview")
printf '%s' "$OVERVIEW" | grep -q '"games":1' || { echo "$OVERVIEW"; exit 1; }
printf '%s' "$OVERVIEW" | grep -q '"units":' || { echo "$OVERVIEW"; exit 1; }
GAMES=$(curl -fsS -u alice:secret "http://127.0.0.1:$PORT/v1/web/games")
printf '%s' "$GAMES" | grep -q '"count":1' || { echo "$GAMES"; exit 1; }
[ -f "$ROOT/index.sqlite" ] || {
	echo "sqlite index was not created" >&2
	exit 1
}

echo "http backend e2e: ok"
