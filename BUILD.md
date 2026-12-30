# Build HulTV 1.0.62 from source

This source distribution contains Apple TV and Android TV together. Review
[the HulTV license](LICENSE) and [the separate TVEngine license](Vendor/TVEngine/LICENSE)
before redistributing either component.

`Vendor/TVEngine` contains the exact local TVEngine 0.1.31 release snapshot,
including the Rust sources and Android FFmpeg corresponding source. The
TVEngine source revision is recorded in [VERSION.json](VERSION.json).

## Apple TV

Use macOS with Xcode and the tvOS SDK. Install Rust with the native targets:

```sh
rustup toolchain install 1.95.0 --profile minimal
rustup +1.95.0 target add aarch64-apple-tvos aarch64-apple-tvos-sim
```

Open `IPTV.xcodeproj` and choose the **IPTV** scheme and a tvOS Simulator.
The build phases compile the Rust core and fetch the pinned native speech and
translation dependencies. The initial build needs Internet access, CMake,
Python 3 and the Xcode command-line tools. To install a developer build on an
Apple TV, configure your own signing team and bundle identifiers. If you
change the App Group, use the same identifier in both application
entitlements and the shared shelf code.

## Android TV

Use JDK 17 or newer, Kotlin 2.2.21, Android SDK Platform 35, Build Tools
35.0.0, Android NDK 27.2.12479018, Rust, Python 3, Ninja and CMake.
Set `JAVA_HOME`, `ANDROID_HOME`, `ANDROID_NDK_HOME` and `KOTLIN_HOME`.
Install the Rust Android targets:

```sh
rustup +1.95.0 target add aarch64-linux-android armv7-linux-androideabi
RUSTUP_TOOLCHAIN=1.95.0 bash Android/build.sh --all-abis
```

The local debug build writes the APKs to `.build/android/`. The arm64 APK
includes the on-device AI runtime. The optional armv7 APK supports playback
and LAN or cloud AI. Pass `--with-ffmpeg` to include the optional Android
decoder libraries. The [FFmpeg source instructions](Vendor/TVEngine/TVEngineAndroid/FFmpeg-SOURCE.md)
describe how to obtain and rebuild the exact libraries and meet the LGPL
distribution conditions.

For LAN speech recognition, enter your own server address in the app's
setup screen. See [the script index](scripts/README.md) for the LAN server
options.

## Verify the source checkout

```sh
python3 scripts/version.py check
python3 -m unittest discover -s Tests -p 'test_*.py'
cargo +1.95.0 test --locked --manifest-path Core/Cargo.toml
(cd Vendor/TVEngine && shasum -a 256 -c ARTIFACTS.sha256)
```
