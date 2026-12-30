# TVEngine Project Structure

Quick map of the standalone **TVEngine (TVE)** playback engine repository (MIT License — commercial use permitted).

```text
TVEngine/
├── LICENSE                          # MIT License (+ Android FFmpeg LGPL-2.1 notice)
├── README.md                        # Product introduction (English)
├── README.zh-CN.md                  # Product introduction (简体中文)
├── README.ja.md                     # Product introduction (日本語)
├── README.es.md                     # Product introduction (Español)
├── PROJECT-STRUCTURE.md             # This directory map
├── CHANGELOG-TVE.md                 # Engine version history
├── BUILD.md                         # Standalone SDK and native builds
├── ARTIFACTS.sha256                 # Released native slice and source hashes
├── THIRD-PARTY-NOTICES.txt          # Dependency attributions and licenses
├── Rust/OwnedCore/                  # Shared playback core and pinned Cargo build
├── scripts/                         # Rust and FFmpeg rebuilds
│
├── TVEngineKit/                     # Apple TV (tvOS 18.0+) Swift Package
│   ├── Package.swift                # Swift Package manifest
│   ├── App/
│   │   ├── Core/                    # Swift playback session, transport, renderer, audio preroll
│   │   └── Bridge/                  # C/Swift FFI bridge headers
│   └── Vendor/
│       └── TVERustCore.xcframework  # Prebuilt Rust streaming & demuxing core for tvOS
│
└── TVEngineAndroid/                 # Android TV (Android 5.0 / API 21+)
    ├── FFmpeg-LGPL-2.1-LICENSE.txt  # LGPL-2.1 compliance notice for dynamically linked FFmpeg
    ├── kotlin/
    │   └── tve/
    │       ├── engine/              # Android playback renderer, transport, audio tap, session API
    │       └── rust/                # JNI bindings to the Rust streaming core
    ├── jni/                         # Native JNI & FFmpeg decoder wrapper sources
    └── jniLibs/                     # Prebuilt native libraries (arm64-v8a & armeabi-v7a)
```
