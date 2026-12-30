#!/bin/bash
# Stage the Android audio classifier separately from the Apple speech assets.
set -euo pipefail
cd "$(dirname "$0")/.."
url="https://huggingface.co/mydubber-org/yamnet-onnx/resolve/fc1697c7001385c7aead5a7411cf0474a4812a5d/yamnet.onnx"
sha=844ee869ca5426d12c6aa1876280c40099487bda74827da1ccbeeaffbe7143dd
model=.build/speech/yamnet.onnx
mkdir -p .build/speech
if [[ ! -f "$model" ]]; then
    tmp=$(mktemp "$model.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    curl -fLsS --retry 2 "$url" -o "$tmp"
    echo "$sha  $tmp" | shasum -a 256 -c -
    mv "$tmp" "$model"
fi
echo "$sha  $model" | shasum -a 256 -c -
