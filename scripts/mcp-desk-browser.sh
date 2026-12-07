#!/bin/sh
# Launcher for the desk_browser MCP server (chrome-devtools-mcp).
#
# .vibe/config.toml starts this wrapper instead of ./node_modules/.bin/chrome-devtools-mcp
# directly, so the server starts even when:
#   - the checkout has no node_modules yet (a fresh worktree),
#   - Vibe was launched from another directory (e.g. `vibe --workdir <wt>` from
#     outside the repo, which does not change the process cwd used to resolve a
#     relative command),
#   - Vibe runs with a minimal GUI/service PATH that has no node.
#
# The locked chrome-devtools-mcp version from package-lock.json is used
# everywhere; when a checkout has no node_modules, the wrapper provisions that
# one locked version into a shared per-machine cache ($HOME/.cache/vestrum/mcp)
# instead of duplicating it into every worktree. The server is exec'd with the
# args it was given (--isolated --headless --no-usage-statistics
# --no-performance-crux ...), so Chromium stays local and isolated, telemetry
# stays off, and no personal browser profile is attached.

set -eu

# Repo root of the checkout this wrapper lives in (independent of the cwd).
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
CACHE=${VESTRUM_MCP_CACHE:-$HOME/.cache/vestrum/mcp}
PKG=chrome-devtools-mcp

# 1) Make node resolvable even under a minimal service/GUI PATH.
if ! command -v node >/dev/null 2>&1; then
  for d in /opt/homebrew/opt/node@24/bin /opt/homebrew/opt/node/bin \
           /opt/homebrew/bin /usr/local/bin /opt/local/bin \
           "$HOME/.local/bin" /usr/bin; do
    if [ -x "$d/node" ]; then
      PATH="$d:$PATH"
      export PATH
      break
    fi
  done
fi
if ! command -v node >/dev/null 2>&1; then
  echo "mcp-desk-browser: node not found on PATH or in standard locations" >&2
  exit 127
fi

# 2) Locked version: this checkout's package-lock.json, or — when this script
# is the shared cache launcher — the pin recorded in the cache's package.json.
LOCKED=$(node -e '
  const fs = require("fs");
  const lockPath = process.argv[1] + "/package-lock.json";
  const pkg = process.argv[2];
  let v = null;
  if (fs.existsSync(lockPath)) {
    const lock = require(lockPath);
    v = lock.packages && lock.packages["node_modules/" + pkg] && lock.packages["node_modules/" + pkg].version;
  }
  if (!v && fs.existsSync(process.argv[1] + "/package.json")) {
    const p = require(process.argv[1] + "/package.json");
    v = (p.dependencies && p.dependencies[pkg]) || null;
  }
  if (!v) process.exit(1);
  process.stdout.write(v);
' "$ROOT" "$PKG") || {
  echo "mcp-desk-browser: no locked $PKG version found under $ROOT" >&2
  exit 1
}

# 3) Server binary: this checkout's node_modules first, then the shared cache.
BIN="$ROOT/node_modules/.bin/$PKG"
[ -x "$BIN" ] || BIN="$CACHE/node_modules/.bin/$PKG"

# 4) Provision the locked version into the shared cache once (no per-worktree copies).
if [ ! -x "$BIN" ]; then
  echo "mcp-desk-browser: provisioning $PKG@$LOCKED into $CACHE" >&2
  mkdir -p "$CACHE"
  printf '{ "name": "vestrum-mcp-cache", "private": true, "dependencies": { "%s": "%s" } }\n' \
    "$PKG" "$LOCKED" > "$CACHE/package.json"
  npm install --prefix "$CACHE" --no-audit --no-fund --ignore-scripts --no-save >&2 || {
    echo "mcp-desk-browser: npm install of $PKG@$LOCKED into $CACHE failed" >&2
    exit 1
  }
  BIN="$CACHE/node_modules/.bin/$PKG"
  [ -x "$BIN" ] || {
    echo "mcp-desk-browser: $BIN missing after provisioning" >&2
    exit 1
  }
fi

# 5) Refuse to start anything that is not the locked version.
GOT=$("$BIN" --version 2>/dev/null | tail -n 1) || GOT=""
if [ "$GOT" != "$LOCKED" ]; then
  echo "mcp-desk-browser: version mismatch at $BIN (want $LOCKED, got '${GOT:-none}')" >&2
  exit 1
fi

exec "$BIN" "$@"
