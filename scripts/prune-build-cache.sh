#!/bin/bash
# Keep only the newest N subdirectories matching a prefix inside a cache directory.
# Usage: scripts/prune-build-cache.sh <dir> <glob_prefix> <keep_count>
set -euo pipefail

dir="${1:-}"
prefix="${2:-}"
keep="${3:-2}"

[[ -d "$dir" ]] || exit 0

python3 - "$dir" "$prefix" "$keep" <<'PY'
import pathlib, shutil, sys

root = pathlib.Path(sys.argv[1])
prefix = sys.argv[2]
keep = max(1, int(sys.argv[3]))

dirs = [
    p for p in root.iterdir()
    if p.is_dir() and not p.is_symlink() and (not prefix or p.name.startswith(prefix))
]
dirs.sort(key=lambda p: p.stat().st_mtime, reverse=True)
for old in dirs[keep:]:
    shutil.rmtree(old, ignore_errors=True)
PY
