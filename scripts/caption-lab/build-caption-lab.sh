#!/bin/bash
# Host-only QA library. Reuse the local GGUF runtime; never fetch model assets.
set -euo pipefail
cd "$(dirname "$0")/.."
ll="${LLAMA_SRC:-.build/speech/llama.cpp-b12521}"
lib="${LLAMA_LIB:-$PWD/.build/newsQA/mtlib/bin}"
out=.build/caption-lab
mkdir -p "$out"
lib="$(cd "$lib" && pwd)"
export CARGO_TARGET_DIR="$PWD/Core/target"
"${CARGO:-$HOME/.cargo/bin/cargo}" build --locked --offline --lib --manifest-path Core/Cargo.toml
clang++ -std=c++17 -O2 -dynamiclib -I"$ll/include" -I"$ll/ggml/include" Speech/Offline.cpp \
    -Wl,-u,_iptv_open -Wl,-u,_iptv_request -Wl,-u,_iptv_free_reply -Wl,-u,_iptv_close \
    "$CARGO_TARGET_DIR/debug/libiptv_core.a" -L"$lib" -lllama -Wl,-rpath,"$lib" \
    -lsqlite3 -framework Security -framework CoreFoundation -o "$out/libcaption_lab.dylib"
shasum -a 256 "$out/libcaption_lab.dylib"
