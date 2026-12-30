// Run from the project root after scripts/yamnet.sh, using the Android
// AAR's headers and a native ONNX Runtime 1.20 library for the host.
#ifdef NDEBUG
#undef NDEBUG
#endif
#include "../Speech/Yamnet.hpp"
#include <cassert>
#include <cmath>
#include <cstdio>
#include <fstream>
#include <limits>
#include <string>

using tvspeech::Yamnet;
using tvspeech::YamnetEvents;
using Clock = std::chrono::steady_clock;

static void aggregateChecks() {
    for (int n : {6400, 15600, 15601, 31200, 32000, 128000}) {
        int covered = 0;
        for (int i = 0; i < YamnetEvents::frames(n); ++i) {
            int from = YamnetEvents::offset(n, i);
            assert(from >= 0 && from <= covered);
            covered = from + std::min(n, YamnetEvents::patch);
        }
        assert(covered == n);
    }
    constexpr int width = YamnetEvents::classes;
    std::vector<float> rows(2 * width);
    std::vector<float> audio(YamnetEvents::patch + 1, .1f);
    YamnetEvents::Levels levels{};
    rows[132] = .99f;
    assert(!YamnetEvents::aggregate(audio, rows.data(), 1, levels));
    assert(!YamnetEvents::aggregate(audio, rows.data(), 2, levels));
    rows[width + 24] = .96f;
    assert(YamnetEvents::aggregate(audio, rows.data(), 2, levels));
    assert(levels == YamnetEvents::Levels({0, .99f, .96f, 0}));
    rows[width + 12] = .67f; // Short whispered line inside music.
    rows[62] = .95f;
    assert(YamnetEvents::aggregate(audio, rows.data(), 2, levels));
    assert(levels == YamnetEvents::Levels({.67f, .99f, .96f, .95f}));
    rows[0] = std::numeric_limits<float>::quiet_NaN();
    assert(!YamnetEvents::aggregate(audio, rows.data(), 2, levels));
    rows[0] = -1.1920929e-7f;
    rows[132] = 1.0000001f;
    assert(YamnetEvents::aggregate(audio, rows.data(), 2, levels));
    assert(levels[1] == 1);
    rows[0] = 0;
    std::fill(audio.begin(), audio.end(), 0);
    assert(!YamnetEvents::aggregate(audio, rows.data(), 2, levels));
}

// Project fixtures are canonical 16 kHz mono little-endian WAV files.
static std::vector<float> speech(const std::string &language) {
    std::ifstream in("Speech/Diagnostics/" + language + "-simple.wav", std::ios::binary);
    in.seekg(44);
    std::vector<int16_t> samples(4 * 16000);
    in.read(reinterpret_cast<char *>(samples.data()), samples.size() * sizeof(int16_t));
    assert(in);
    std::vector<float> audio;
    for (int16_t sample : samples) audio.push_back(sample / 32768.f);
    return audio;
}

int main(int argc, char **argv) {
    aggregateChecks();
    Yamnet model;
    assert(!model.load(nullptr, 0));
    const auto loadStart = Clock::now();
    {
        std::ifstream file(argc > 1 ? argv[1] : ".build/speech/yamnet.onnx",
                           std::ios::binary | std::ios::ate);
        assert(file && file.tellg() > 0);
        std::vector<char> bytes(static_cast<size_t>(file.tellg()));
        file.seekg(0);
        file.read(bytes.data(), bytes.size());
        assert(file && model.load(bytes.data(), bytes.size()));
    }
    auto elapsed = [](auto start) { return std::chrono::duration<double, std::milli>(Clock::now() - start).count(); };
    std::printf("load_ms=%.1f\n", elapsed(loadStart));
    float scores[4]{-1, -1, -1, -1};
    std::vector<float> silence(8 * 16000);
    assert(!model.classify(silence.data(), 6399, 50, scores));
    assert(!model.classify(silence.data(), 16000, 0, scores));
    assert(!model.classify(silence.data(), 16000, 2000, scores));
    assert(scores[0] == -1);
    auto start = Clock::now();
    assert(!model.classify(silence.data(), static_cast<int>(silence.size()), 1, scores));
    std::printf("timeout_ms=%.1f\n", elapsed(start));
    assert(scores[0] == -1);
    // Expired inference never owns caller memory.
    silence.clear();
    silence.shrink_to_fit();
    // A deterministic swept alarm tone tests the real non-speech route.
    constexpr int patch = YamnetEvents::patch;
    std::vector<float> siren(patch);
    for (int i = 0; i < patch; ++i) {
        const double t = i * 6.283185307179586 / 16000;
        const double phase = 1080 * t + (380 / 1.5) * std::sin(t * 1.5);
        siren[i] = .4 * std::sin(phase) + .06 * std::sin(2 * phase) + .02 * std::sin(3 * phase);
    }
    // A timed-out job may still be leaving its current kernel. A new
    // request must either be declined without a result or own its reply.
    start = Clock::now();
    while (!model.classify(siren.data(), patch, 2000, scores)) {
        assert(elapsed(start) < 2000 && scores[0] == -1);
        std::this_thread::sleep_for(std::chrono::milliseconds(5));
    }
    std::printf("siren speech=%.3f sfx=%.3f\n", scores[0], scores[3]);
    assert(scores[0] < .15f && scores[3] >= .85f);
    auto mixed = speech("es");
    mixed.resize(patch);
    for (int i = 0; i < patch; ++i) mixed[i] += .1f * siren[i];
    siren.insert(siren.end(), mixed.begin(), mixed.end());
    assert(model.classify(siren.data(), 2 * patch, 2000, scores));
    std::printf("siren_then_mixed_speech speech=%.3f sfx=%.3f\n", scores[0], scores[3]);
    assert(scores[0] >= .28f && scores[3] >= .85f);
    for (const auto *language : {"en", "es", "ja", "de", "fr", "it", "ko", "zh-Hans"}) {
        auto audio = speech(language);
        start = Clock::now();
        assert(model.classify(audio.data(), static_cast<int>(audio.size()), 2000, scores));
        std::printf("%s ms=%.1f speech=%.3f music=%.3f singing=%.3f sfx=%.3f\n", language,
                    elapsed(start), scores[0], scores[1], scores[2], scores[3]);
        assert(scores[0] >= .55f);
    }
}
