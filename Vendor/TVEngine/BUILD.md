# Build the bundled TVEngine 0.1.34

The SDK contains a Swift package for tvOS 18 or newer, a Kotlin Android
library for API 21 or newer, and the shared Rust playback core. The native
slices target tvOS arm64, tvOS Simulator arm64, Android arm64-v8a and Android
armeabi-v7a. [The release manifest](ARTIFACTS.sha256) covers the supplied
native binaries and FFmpeg source archive.

## Build the SDK

On macOS, use Xcode 16 or later with the tvOS SDK. Add `TVEngineKit` as a local
Swift package and link the `TVEngineKit` product to a tvOS target. To compile
it independently, run this from the repository root:

```sh
cd TVEngineKit
xcodebuild -scheme TVEngineKit -destination 'generic/platform=tvOS Simulator' build
```

For Android, use JDK 17 or 21, Android SDK 35 and Gradle 8.11.1. Run
`gradle -p TVEngineAndroid assembleRelease`. The AAR is under
`TVEngineAndroid/build/outputs/aar/`. When importing that AAR directly,
also add `net.java.dev.jna:jna:5.17.0@aar` to the consuming app.

## Rebuild the native libraries

Install rustup and the Android NDK (27.2.12479018 was used for this release).
The checked-in Rust toolchain file pins Rust 1.95.0 and the target list.
For an Android-only rebuild, add `aarch64-linux-android` and
`armv7-linux-androideabi` to that toolchain. The Apple targets require macOS
and the tvOS SDK. From the repository root:

```sh
export ANDROID_NDK_HOME=/path/to/android-ndk
shasum -a 256 -c ARTIFACTS.sha256
bash scripts/build-rust.sh
bash scripts/build-ffmpeg.sh
```

Pass `tvos` or `android` to `build-rust.sh` to rebuild one platform.
The script replaces the native files in the SDK directories. The checksum
command verifies the original release files. Toolchain or SDK changes can
change binary hashes. The checked-in Swift and Kotlin bindings use UniFFI
0.32.2 and contract 30.

Run `cargo test --locked -- --test-threads=1` from `Rust/OwnedCore` to exercise the Rust core.
Install the `ffmpeg` command with H.264 encoding support to run the generated media tests.
The tests use local fixtures under `TestStreams`. The Android decoder
source and license are documented in
[FFmpeg source and license](TVEngineAndroid/FFmpeg-SOURCE.md).

Public tests run serially because the native contract tests share process-wide
state. Tests marked with an ignore reason require private QA inputs. The
original fixtures are excluded from this release. Those tests can be run
separately by authorized users with the original pinned files and the
`TVE_QA_CANONICAL_ROOT` and `TVE_QA_UNIT_001_ROOT` paths set.
