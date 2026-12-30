# HulTV — IPTV Player for Apple TV & Android TV

**English** | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | [Español](README.es.md)

**HulTV** (`v1.0.61`) is a clean, ad-free IPTV player designed for **Apple TV (tvOS)** and **Android TV**. Both platforms are released together in this repository.

> **License Notice**  
> - **HulTV App**: Licensed under the **[PolyForm Noncommercial License 1.0.0](LICENSE)** — free for personal use, learning, and non-commercial sharing. **Commercial use is strictly prohibited.**  
> - **TVEngine (Playback Engine)**: Released separately under the **[MIT License](Vendor/TVEngine/README.md)**, which **permits commercial use**.  
> - **Disclaimer**: HulTV is strictly a local media player and subtitle tool. It does **not** provide, bundle, host, or endorse any live TV channels, playlists, or media content.

[Build from source](BUILD.md)

---

## Features

### 1. Smooth Live TV Playback
- **Smart Route Selection**: Automatically chooses the fastest and most stable stream when a channel has multiple sources, with quick manual switching right from the playback overlay.
- **Resilient Live Viewing**: Smoothly handles brief network hiccups and broadcast transitions. Short pauses keep the picture softly blurred with a subtle corner status indicator instead of flashing a full-screen loading page.
- **Playback Controls & Info**: View live channel details, current and upcoming programmes, audio/subtitle tracks, and playback status directly from your TV remote.

### 2. Multi-Source Subscriptions & Custom Channel Organization
- **Flexible Import**: Add playlists via subscription links, upload local playlist files from your phone by scanning a QR code, or sign in with Xtream Codes accounts.
- **Automatic Channel Merging**: Combines duplicate channels across multiple playlists into a single channel with multiple selectable lines.
- **Custom 2-Level or 3-Level Menus**: Organize channels however you like (for example, by region, category, and network) using customizable channel rules.
- **AI-Assisted Custom Menu Export**: Export only your channel names to your phone via QR code (never exporting stream links or subscription URLs), bundled with a ready-to-use prompt in your interface language so any AI can generate a personalized 2-level or 3-level channel menu for you to import right back.

### 3. Programme Guide (EPG) & Personal Schedule
- **Full TV Guide**: Browse what is playing now and coming up next from standalone programme guides or playlist-linked guides.
- **Curated Highlights & Followed Shows**: Automatically highlights live sports, news, and documentaries, and lets you follow favourite keywords or shows in your personal schedule.

### 4. Real-Time Subtitles & Live Translation
- **Live Speech-to-Text Subtitles**: Automatically generate synchronized subtitles for live channels that have no built-in captions, using on-device offline models, a computer on your home network, or cloud speech services.
- **On-Demand Model Management**: Download only the offline models you want, hide unused options to keep menus tidy, free up storage anytime, or add custom models.
- **Live Subtitle Translation**: Translate live captions into your preferred language in real time—offline on your TV, via a home-network computer, or through cloud translation services—kept closely in sync with the broadcast.
- **On-Screen Caption Reading & Snapshot Translation**: Recognize burned-in captions on screen and translate what is currently shown with a single click.

### 5. TV-First Experience & 9-Language Interface
- **9 Languages Built In**: Full interface support for `English`, `简体中文`, `繁體中文`, `日本語`, `한국어`, `Deutsch`, `Español`, `Français`, and `Italiano` across Apple TV, Android TV, and all phone QR-code setup pages.
- **Tailored TV Navigation**: Choose between automatic, 1-column, 2-column, or 3-column channel directories, switch to one-click Minimal Mode anytime, and back up or restore your settings over your local network.

---

## Minimum Supported Devices

Both **Apple TV** and **Android TV** are released together in this repository (32-bit Android is not published as a separate release).

### Apple TV (tvOS)

| Experience Tier | Minimum Device & OS | What You Can Use |
| :--- | :--- | :--- |
| **Standard (Live TV + Cloud / Home-Network AI)** | **Apple TV HD** or **Apple TV 4K**, **tvOS 18.0+** | Full live TV, TV guide (EPG), channel & programme rules, channel subtitles, cloud & home-network speech recognition and translation |
| **Recommended (On-Device AI)** | **Apple TV 4K (4 GB RAM)**, **tvOS 18.0+** | Everything above + on-device offline speech recognition, offline translation, and on-screen caption reading |
| **Best (High-Accuracy On-Device AI)** | **Apple TV 4K (8 GB RAM)**, **tvOS 18.0+** | Everything above + larger high-accuracy offline speech models running alongside offline translation |

### Android TV / TV Boxes

| Experience Tier | Minimum Device & OS | What You Can Use |
| :--- | :--- | :--- |
| **Standard 64-Bit (Recommended)** | **Android 5.0+**, **64-bit**, **2 GB+ RAM** *(Android 7.0+ for on-screen caption reading)* | Full live TV, TV guide (EPG), rules, subtitles, cloud & home-network speech recognition and translation; **4 GB+ RAM** recommended for on-device offline speech and translation (**6–8 GB+ RAM** for the largest offline models) |
| **Entry / Older Devices** | **Android 5.0+**, **1–2 GB RAM** | Full live TV, TV guide (EPG), channel rules, channel subtitles, plus **cloud & home-network live speech subtitles and translation** (without on-device offline models) |

---

## License

- **HulTV Application**: [PolyForm Noncommercial License 1.0.0](LICENSE) (**Non-Commercial Only**).
- **TVEngine Playback Engine**: [MIT License](Vendor/TVEngine/LICENSE) (**Commercial Use Permitted**).
- **Third-Party Notices**: [Licenses/THIRD-PARTY-NOTICES.txt](Licenses/THIRD-PARTY-NOTICES.txt).
