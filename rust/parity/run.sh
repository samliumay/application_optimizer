#!/bin/sh
# Runs the parity harness (docs/rust-port/architecture.md, "Parity harness").
#
#   rust/parity/run.sh                 # both servers, every case
#   rust/parity/run.sh --python-only   # only the Python side (checks the fixture and the harness)
#
# The Python app is no longer in the tree: unless GIGA_PYTHON_REPO names a folder with it, the last
# Python commit is put into a temporary folder first (python-checkout.sh) and removed afterwards.
# The page (static/) both servers serve is this tree's.
#
# It builds first, then runs the harness in a private network namespace when the kernel allows it
# (`unshare -rn`): the servers can then reach nothing but each other's loopback, so no case can touch a
# job site, the AI engines' servers, or a browser you have open (the CDP probe on port 9333).
set -eu
cd "$(dirname "$0")/.."
# test-guard: the Rust side may start no real program (giga_engine::process::refuse_real_program).
cargo build -q -p giga-parity -p giga-cli --features giga-engine/test-guard
BIN=target/debug/giga-parity
if ! unshare -rn true 2>/dev/null; then
  echo "giga-parity: no private network namespace (unshare -rn) available; refusing to run, because the" >&2
  echo "servers would probe this computer's browser port (127.0.0.1:9333)." >&2
  exit 2
fi
tmp=""
if [ -z "${GIGA_PYTHON_REPO:-}" ]; then
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/giga-python-XXXXXX")"
  trap 'rm -rf -- "$tmp"' EXIT INT TERM
  GIGA_PYTHON_REPO="$(parity/python-checkout.sh "$tmp/py")"
fi
export GIGA_PYTHON_REPO
status=0
unshare -rn sh -c 'ip link set lo up 2>/dev/null || true; GIGA_PARITY_SANDBOXED=1 exec "$0" "$@"' "$BIN" "$@" || status=$?
exit "$status"
