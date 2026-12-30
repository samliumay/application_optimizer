#!/bin/sh
# Puts the Python app (app.py, cli.py, desktop_auth.py, core/) as of the last commit that had it into
# DIR, and prints DIR. The Python code is no longer in the tree; the parity harness, the golden-file
# generators and the Python cross-checks in the Rust tests read it from there (GIGA_PYTHON_REPO).
#
#   rust/parity/python-checkout.sh DIR
set -eu
PYTHON_COMMIT=47d1bc0dd4c19fb35ca1dca91718c74e07acb96c
dir="${1:?usage: python-checkout.sh DIR}"
top="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
git -C "$top" cat-file -e "$PYTHON_COMMIT^{commit}" || { echo "python-checkout.sh: commit $PYTHON_COMMIT is not in this clone (git fetch)" >&2; exit 1; }
mkdir -p -- "$dir"
archive="$(mktemp)"
trap 'rm -f -- "$archive"' EXIT
git -C "$top" archive --format=tar -o "$archive" "$PYTHON_COMMIT" app.py cli.py desktop_auth.py core
tar -x -f "$archive" -C "$dir"
printf '%s\n' "$dir"
