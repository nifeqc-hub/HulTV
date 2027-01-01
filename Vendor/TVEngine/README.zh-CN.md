# TVEngine (TVE)

[English](README.md) | **简体中文** | [日本語](README.ja.md) | [Español](README.es.md)

**TVEngine (TVE)**（`v0.1.34`）是一款面向 **Apple TV（tvOS）** 与 **Android TV** 的跨平台电视直播播放引擎。

TVEngine 采用 **[MIT 许可证](LICENSE)** 开源，**允许商业使用**。（配套的 HulTV IPTV 应用在独立仓库中以非商用协议发布。）

[构建与集成](BUILD.md) · [Third-party notices](THIRD-PARTY-NOTICES.txt)

---

## 核心功能

- **快速起播与流畅切台**：专为电视直播流打造，支持低延迟起播、快速切台与多音轨切换。
- **高韧性断流与弱网恢复**：在网络短暂波动、流中断或广告/节目切换时自动平滑恢复，不卡死播放画面，也不影响已有缓冲内容。
- **硬件优先播放与广泛格式兼容**：默认优先调用电视原生硬件解码；在 Android TV 上提供自动软解兜底，兼容各类广播音视频格式。
- **支持实时字幕的同步音频输出**：可在画面显示前提供时间同步的音频输出，方便应用接入实时语音字幕与翻译功能且不破坏音画同步。
- **实时播放状态与诊断信息**：提供分辨率、帧率、码率、缓冲状态及断流统计，便于播放器界面展示与问题排查。

---

## 支持的最低设备

| 平台 | 最低系统版本 | 支持设备 |
| :--- | :--- | :--- |
| **Apple TV（tvOS）** | **tvOS 18.0+** | Apple TV HD（第 4 代）或 Apple TV 4K（第 1 代及以上） |
| **Android TV / Google TV** | **Android 5.0+** | 1 GB 及以上内存的 64 位（`arm64-v8a`）与 32 位（`armeabi-v7a`）电视及机顶盒 |

---

## 许可证

- **TVEngine**：[MIT 许可证](LICENSE) — 允许个人、开源及**商业使用**。
- **FFmpeg（Android TV 可选软解兜底组件）**：[LGPL-2.1](TVEngineAndroid/FFmpeg-LGPL-2.1-LICENSE.txt)。
