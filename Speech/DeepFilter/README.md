# DeepFilterNet3 CPU runtime

One handle belongs to one serial decoder. Include [DeepFilter.h](DeepFilter.h) from native code. The opaque handle owns its three tract networks, recurrent state, overlap buffers and spectral normalization. No audio is written to disk or sent over the network. The model is compiled into the library.

## Audio contract

- Each input and output consists of 480 mono float samples at 48 kHz, nominally in [-1, 1]. An in-place buffer is supported. No pointer to caller memory is retained.
- Start each independent window with a fresh handle or a successful reset. Input must be contiguous within a window. Reset after cancellation or before using the handle for a different channel.
- Round up the last input to a whole hop with zeros. Feed three additional zero hops, remove the first 1440 samples and keep the original length. The STFT delay is 960 − 480 samples, and the model lookahead is two more hops. Any resampler delay is separate.
- Creation returns null on failure. Reset and frame return 1 on success. On failure the caller should discard the entire enhanced window and keep its original PCM.

## Build and verify

Use a Rust toolchain with the appropriate target installed. The project build invokes this helper only for local speech-capable targets.

    bash Speech/DeepFilter/build.sh host
    bash Speech/DeepFilter/build.sh appletvos
    bash Speech/DeepFilter/build.sh appletvsimulator
    bash Speech/DeepFilter/build.sh android

Android needs ANDROID_NDK_HOME. Apple builds use the selected platform SDK. A scoped assembly macro supplies the Mach-O global symbol prefix on tvOS for the pinned tract-linalg version. The default output is .build/speech/deepfilter/PLATFORM/libtv_df.a. TV_DF_OUTPUT_ROOT, CARGO_TARGET_DIR, CARGO_BUILD_JOBS and CARGO_HOME can be set by the caller. The initial dependency fetch uses the checksums in Cargo.lock. Subsequent builds work with CARGO_NET_OFFLINE=true when the dependency cache is complete.

Run the isolated stream test from the project root with

    CARGO_TARGET_DIR="$PWD/.build/speech/deepfilter/target" cargo test --manifest-path Speech/DeepFilter/Cargo.toml --locked --release --lib

## Provenance and notices

- [Official DeepFilterNet v0.5.6](https://github.com/Rikorose/DeepFilterNet/tree/v0.5.6/libDF) by Hendrik Schröter. This distribution selects MIT for the [code and model weights](https://github.com/Rikorose/DeepFilterNet#license). Retain DeepFilterNet-LICENSE.txt and DeepFilterNet-ThirdPartyNotices.txt.
- [DeepFilterNet3_onnx.tar.gz](https://github.com/Rikorose/DeepFilterNet/blob/v0.5.6/models/DeepFilterNet3_onnx.tar.gz), SHA-256 c94d91f70911001c946e0fabb4aa9adc37045f45a03b56008cb0c8244cb63616, matches the model embedded in the official macOS arm64 release. The archive contains the encoder, ERB and DF decoder networks and config.ini.
- libDF/src/lib.rs only updates two deprecated floating-point constant paths. libDF/src/tract.rs uses the same inference equations. Local changes explicitly reset every network and both spectral queues, advance the stream through silent hops so the final 30 ms can drain, use mutable tensor access with copy-on-write ownership and remove unused unbounded-lifetime slice helpers. The inference-only manifest omits training and CLI dependencies. The adapter uses the upstream CLI thresholds -15/35/35 dB with no post-filter.
