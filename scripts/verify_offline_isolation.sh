#!/usr/bin/env bash
# Stage 8.6.1 Linux Zero-Egress Offline Network-Isolation Runner (`unshare -n`, REQ-SEC-001/002/008).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "[1/3] Compiling offline_network_isolation test binary with --offline..."
BIN_PATH="$(cargo test -p docintel-core --test offline_network_isolation --offline --no-run --message-format=json \
  | python3 -c 'import sys, json; bins = [json.loads(l).get("executable") for l in sys.stdin if l.startswith("{")]; print(next(b for b in reversed(bins) if b))')"

echo "[2/3] Executing full E2E pipeline inside zero-network unshare namespace..."
if ! command -v unshare >/dev/null 2>&1; then
  echo "error: unshare utility not found on host; refusing unverified offline claim" >&2
  exit 1
fi

if unshare -r -n true >/dev/null 2>&1; then
  DOCINTEL_EXPECT_UNSHARE_NET=1 unshare -r -n "$BIN_PATH"
elif command -v sudo >/dev/null 2>&1 && sudo -n unshare -n true >/dev/null 2>&1; then
  DOCINTEL_EXPECT_UNSHARE_NET=1 sudo -E unshare -n "$BIN_PATH"
else
  echo "error: unable to create CLONE_NEWNET namespace via unshare -r -n or sudo unshare -n" >&2
  exit 1
fi

echo "[3/3] Verifying compile-time zero-egress bans & licenses via cargo-deny (--offline)..."
cargo deny --offline check --hide-inclusion-graph
echo "OFFLINE ISOLATION AUDIT PASSED: 0 sockets inside unshare -n."
