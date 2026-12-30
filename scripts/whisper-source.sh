#!/bin/bash
# Separate source copies for speech scoring and the Android cache fix.
set -euo pipefail
cd "$(dirname "$0")/.."
base="$PWD/.build/speech/whisper.cpp-1.8.3"
patches=(Speech/whisper-1.8.3-nospeech.patch Speech/whisper-1.8.3-autodetect-ctx.patch)
case "$1" in
    appletvos|appletvsimulator|host) variant=apple ;;
    android) variant=android; patches+=(Speech/whisper-1.8.3-context.patch) ;;
    *) exit 1 ;;
esac
out="$base-$variant-scored"
test -s "$base/src/whisper.cpp" || exit 1
if [[ ! -d "$out" ]]; then
    temp=$(mktemp -d "$base.staging.XXXXXX")
    cp -R "$base" "$temp/source"
    mv "$temp/source" "$out"
    rmdir "$temp"
fi
if ! cat "${patches[@]}" | cmp -s - "$out/applied.patch"; then
    temp=$(mktemp -d "$out/patch.XXXXXX")
    cp "$base/src/whisper.cpp" "$temp/whisper.cpp"
    for fix in "${patches[@]}"; do
        patch -s -f -F 0 -o "$temp/next.cpp" "$temp/whisper.cpp" < "$fix" >&2
        mv "$temp/next.cpp" "$temp/whisper.cpp"
    done
    cat "${patches[@]}" > "$temp/applied.patch"
    mv "$temp/whisper.cpp" "$out/src/whisper.cpp"
    mv "$temp/applied.patch" "$out/applied.patch"
    rmdir "$temp"
fi
echo "$out"
