# HulTV Project Structure

Quick map of where each part of **HulTV** lives so you can find any feature or module immediately.

## Top-Level Layout

```text
HulTV/
├── Apple/                     # Apple TV (tvOS) application
├── Android/                   # Android TV application
├── Core/                      # Shared Rust core (channels, EPG, rules, subtitles, translation, LAN pages)
├── Speech/                    # Native speech recognition runtime & model catalog (SpeechModels.json)
├── Rules/                     # Built-in channel & programme rule packs + schemas
├── Vendor/
│   ├── TVEngineKit/           # TVEngine for tvOS (Swift Package, MIT)
│   ├── TVEngineAndroid/       # TVEngine for Android TV (Kotlin + JNI, MIT + FFmpeg LGPL-2.1)
│   ├── TVEngine-OpenSource/   # Standalone TVEngine open-source release docs & MIT license
│   └── FluidAudio/            # Apple Neural Engine (ANE) speech model runtime
├── Tests/                     # Cross-platform regression & localization tests
├── Docs/                      # Organized guides, architecture notes, TVE docs, and test reports
├── scripts/                   # Build, release, LAN AI server, and offline caption-lab scripts
├── Licenses/                  # Third-party open-source notices
├── LICENSE                    # PolyForm Noncommercial License 1.0.0
├── VERSION.json               # Single source of truth for TVL & TVE versions
└── README*.md                 # 4-language product introductions (EN / ZH / JA / ES)
```

---

## Finding Features Quickly

| Feature | tvOS (`Apple/`) | Android TV (`Android/src/local/beck/iptv/`) | Shared Core (`Core/src/`) |
| :--- | :--- | :--- | :--- |
| **App entry & live player** | `App/`, `Playback/` | `app/`, `playback/` | `runtime.rs` |
| **Channel directory & search** | `Channels/` | `channels/` | `channels/` |
| **Subscriptions & QR upload** | `Sources/` | `sources/` | `sources/`, `transfer.rs`, `transfer_pages/` |
| **Channel & programme rules** | `Rules/`, `Programmes/` | `rules/`, `programmes/` | `rules/`, `programmes/` |
| **TV Guide (EPG)** | `Guide/` | `guide/` | `guide/` |
| **Live subtitles & ASR** | `Playback/SpeechCaptions.swift`, `CoreMlAsrClient.swift`, `RemoteAsrClient.swift` | `playback/SpeechCaptions.java`, `RemoteAsrClient.java` | `subtitles/`, `Speech/SpeechModels.json` |
| **Live translation** | `Playback/CaptionTranslation.swift`, `TranslationSupport.swift` | `playback/CaptionTranslation.java`, `TranslationSettings.java`, `TranslationVault.java` | `translation/` |
| **Backup & restore** | `Backup/` | `backup/` | `backup.rs` |
| **Diagnostic log export** | `SharedUI/DiagnosticLogExport.swift` | `shared_ui/AppLogStore.java`, `DiagnosticLogDialog.java` | — |
| **Localization (9 languages)** | `Localizable.xcstrings` | `Android/res/values*/strings.xml` | `transfer_pages/`, `translation/phone/` |
