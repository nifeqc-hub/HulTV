# Scripts Index (`scripts/`)

Scripts are organized by role:

## Build & Dependency Scripts (top-level — invoked by Xcode / Android build scripts)
- `version.py` — Version management (`show`, `sync`, `check`, `bump tvl|tve`, `engine-metadata`)
- `speech.sh`, `whisper-source.sh`, `ort-android.sh`, `yamnet.sh` — Native speech & VAD library builders
- `nmt-apple.sh`, `nmt-android.sh` — Offline neural translation library builders
- `prune-build-cache.sh` — Keeps incremental build caches bounded
- `tve/` — TVEngine build & preview helper scripts

## Release & Local Network Services
- `android-delta-serve.py` — LAN incremental APK patch server (`HVD1` delta updates)
- `lan-ai-server.sh` — Local network AI (speech recognition & translation) server manager
- `cohere-asr.sh`, `cohere-asr-server.py` — Optional LAN Cohere ASR server

## Asset Generation Helpers
- `retro-signal.swift` — Generates cold-start retro signal artwork
- `startup-sound.py` — Generates startup chime audio
- `gtcrn_weights.py` — Speech enhancement weight helper

## Offline Caption & ASR Lab (`caption-lab/`)
- `caption-lab/` — Offline subtitle calibration, startup timing, replay scoring, and deadline analysis tools
