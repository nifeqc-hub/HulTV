# TVEngine (TVE)

**English** | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | [Español](README.es.md)

**TVEngine (TVE)** (`v0.1.34`) is a cross-platform live TV playback engine for **Apple TV (tvOS)** and **Android TV**.

TVEngine is released under the **[MIT License](LICENSE)** and **permits commercial use**. (The companion HulTV IPTV app is published separately under a non-commercial license.)

[Build and integration](BUILD.md) · [Third-party notices](THIRD-PARTY-NOTICES.txt)

---

## Features

- **Fast Live Playback & Channel Switching**: Built specifically for live television streams with fast startup, multi-audio track switching, and low-latency zapping.
- **Resilient Live Recovery**: Automatically recovers from temporary network errors, stream interruptions, and ad/programme transitions without freezing playback or corrupting the active buffer.
- **Hardware-First Playback with Broad Compatibility**: Uses each platform's native hardware decoding by default, with automatic software fallback on Android TV for broadcast audio and video formats that some TVs do not decode natively.
- **Synced Audio Output for Live Subtitles**: Provides time-aligned audio ahead of video display so apps can run real-time speech recognition and live subtitle translation while staying closely in sync with the broadcast.
- **Live Playback Status & Diagnostics**: Exposes real-time resolution, frame rate, bitrate, buffer health, and interruption metrics for playback overlays and troubleshooting.

---

## Minimum Supported Devices

| Platform | Minimum OS | Supported Devices |
| :--- | :--- | :--- |
| **Apple TV (tvOS)** | **tvOS 18.0+** | Apple TV HD (4th gen) or Apple TV 4K (1st gen or newer) |
| **Android TV / Google TV** | **Android 5.0+** | 64-bit (`arm64-v8a`) and 32-bit (`armeabi-v7a`) TVs and TV boxes with 1 GB+ RAM |

---

## License

- **TVEngine**: [MIT License](LICENSE) — free for personal, open-source, and **commercial use**.
- **FFmpeg (Android TV optional software fallback)**: [LGPL-2.1](TVEngineAndroid/FFmpeg-LGPL-2.1-LICENSE.txt).
