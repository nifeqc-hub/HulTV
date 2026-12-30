#!/usr/bin/env bash
# Rebuild the FFmpeg libraries from the pinned TVEngine release source.
set -euo pipefail
cd "$(dirname "$0")/.."
exec bash Vendor/TVEngine/scripts/build-ffmpeg.sh "$@"
