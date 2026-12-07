#!/bin/sh
# Turnkey reviewer replay: serve the built app on 127.0.0.1:$1, run the
# runner against it, always release the port afterwards.
#   ./review/splash-browser-replay/run.sh <port> <label> <out.json> [dev]
# Ports: 4173 preview build, 5173 dev server, 4174 negative origin control.
set -eu
cd "$(dirname "$0")/../.."
PORT="${1:?port required (4173 preview / 5173 dev / 4174 origin-gate)}"
LABEL="${2:?label required}"
OUT="${3:?output json required}"
MODE="${4:-preview}"

DISTARG="dist"
if [ "$MODE" = "dev" ]; then
  DISTARG="."
  npx vite --host 127.0.0.1 --port "$PORT" --strictPort > /tmp/vestrum-replay-vite.log 2>&1 &
else
  npx vite preview --host 127.0.0.1 --port "$PORT" --strictPort > /tmp/vestrum-replay-vite.log 2>&1 &
fi
SRV=$!
trap 'kill $SRV 2>/dev/null || true; wait $SRV 2>/dev/null || true' EXIT INT TERM

i=0
while ! curl -sf -o /dev/null "http://127.0.0.1:$PORT/"; do
  kill -0 $SRV 2>/dev/null || { echo "our server on $PORT died (port taken by another process?) - aborting" >&2; exit 1; }
  i=$((i + 1)); [ "$i" -gt 100 ] && { echo "server on $PORT never became ready" >&2; exit 1; }
  sleep 0.3
done
kill -0 $SRV 2>/dev/null || { echo "our server on $PORT died (port taken by another process?) - aborting" >&2; exit 1; }

node review/splash-browser-replay/runner.mjs \
  --app "http://127.0.0.1:$PORT" --label "$LABEL" --out "$OUT" --dist "$DISTARG"
