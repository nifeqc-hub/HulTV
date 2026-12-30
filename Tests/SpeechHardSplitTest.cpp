#include "../Speech/HardSplit.hpp"
#include "../Speech/SemanticBoundary.hpp"
#include <cassert>
#include <cmath>
#include <cstdio>
#include <string>
#include <vector>

using namespace tvspeech;

static constexpr int kRate = 16000;

static void fillTone(std::vector<float> &pcm, int startMs, int endMs, float amp, float freqHz) {
    const size_t s0 = static_cast<size_t>(startMs) * kRate / 1000;
    const size_t s1 = std::min(pcm.size(), static_cast<size_t>(endMs) * kRate / 1000);
    for (size_t i = s0; i < s1; ++i) {
        const float env = 0.7f + 0.3f * std::sin(2.0f * 3.14159265f * 7.0f * i / kRate);
        pcm[i] += amp * env * std::sin(2.0f * 3.14159265f * freqHz * i / kRate);
    }
}

static void testClean1800msGapNoPunctuation() {
    // 0-1200ms speech 1, 1200-3000ms silence (1800ms), 3000-4600ms speech 2
    std::vector<float> pcm(4800 * kRate / 1000, 0.0f);
    fillTone(pcm, 0, 1200, 0.25f, 320.0f);
    fillTone(pcm, 3000, 4600, 0.24f, 410.0f);

    auto gaps = detectHardSilencesFromEnergy(pcm.data(), pcm.size(), 0.004 * 0.004, 1000);
    assert(gaps.size() == 1);
    assert(gaps[0].durationMs >= 1760 && gaps[0].durationMs <= 1840);

    const std::string text = "今天天气很好我们去散步吧";
    const size_t s1End = std::string("今天天气很好").size();
    std::vector<TimedToken> tokens = {
        {std::string("今天").size(), 100 * 16},
        {std::string("今天天气").size(), 500 * 16},
        {s1End, 900 * 16},
        {s1End + std::string("我们").size(), 3020 * 16},
        {s1End + std::string("我们去").size(), 3500 * 16},
        {text.size(), 4100 * 16},
    };
    SplitBoundary split{};
    assert(alignTokensToHardGap(tokens, text, 0, text.size(), 0, gaps[0], split));
    assert(text.substr(0, split.splitByte) == "今天天气很好");
    assert(text.substr(split.splitByte) == "我们去散步吧");
    assert(split.leftEndSample <= 1260 * 16);
    assert(split.rightOnsetSample >= 2960 * 16);
    assert(std::string(split.reason) == "hard_silence_energy");
    std::printf("PASS testClean1800msGapNoPunctuation (gap=%dms)\n", split.pauseMs);
}

static void testContinuousMusicBed1800msGap() {
    // Continuous -14 dB music bed throughout + occasional 20 ms drum hit in the middle
    std::vector<float> pcm(5000 * kRate / 1000, 0.0f);
    fillTone(pcm, 0, 5000, 0.045f, 180.0f); // steady music bed
    fillTone(pcm, 100, 1100, 0.28f, 340.0f);
    fillTone(pcm, 2000, 2020, 0.10f, 120.0f); // 20 ms soft beat spike inside 1.8s pause
    fillTone(pcm, 2900, 4600, 0.26f, 380.0f);

    auto gaps = detectHardSilencesFromEnergy(pcm.data(), pcm.size(), 0.004 * 0.004, 1000);
    assert(gaps.size() == 1);
    assert(gaps[0].durationMs >= 1700);
    std::printf("PASS testContinuousMusicBed1800msGap (gap=%dms)\n", gaps[0].durationMs);
}

static void testSileroVadWithLoudMusicAndSpike() {
    // 150 frames @ 32 ms = 4800 ms
    // Frames 0..10 speech (320 ms), frames 11..67 non-speech (~1824 ms) with 1 low-conf spike, frames 68..140 speech
    const int nFrames = 150;
    const int64_t windowSamples = nFrames * 512;
    std::vector<float> probs(nFrames, 0.05f);
    for (int i = 2; i <= 10; ++i) probs[i] = 0.88f;
    probs[35] = 0.42f; // isolated single-frame low-confidence spike
    for (int i = 68; i <= 135; ++i) probs[i] = 0.91f;

    auto gaps = detectHardSilencesFromVad(probs.data(), nFrames, windowSamples, 1000);
    assert(gaps.size() == 1);
    assert(gaps[0].fromVad);
    assert(gaps[0].durationMs >= 1750);

    const std::string text = "はいそれでは始めましょう";
    const size_t s1End = std::string("はい").size();
    std::vector<TimedToken> tokens = {
        {s1End, 90 * 16},
        {s1End + std::string("それでは").size(), 2180 * 16},
        {text.size(), 3100 * 16},
    };
    SplitBoundary split{};
    assert(alignTokensToHardGap(tokens, text, 0, text.size(), 64 * 16, gaps[0], split));
    assert(text.substr(0, split.splitByte) == "はい");
    assert(text.substr(split.splitByte) == "それでは始めましょう");
    assert(std::string(split.reason) == "hard_silence_vad");
    std::printf("PASS testSileroVadWithLoudMusicAndSpike (gap=%dms)\n", split.pauseMs);
}

static void testShortReplyShiDuiPreserved() {
    // First utterance is only 240 ms ("是" / "对"), followed by 1800 ms pause, then second utterance
    std::vector<float> pcm(4200 * kRate / 1000, 0.0f);
    fillTone(pcm, 100, 340, 0.26f, 360.0f);   // 240 ms short reply
    fillTone(pcm, 2140, 3900, 0.25f, 390.0f); // second sentence after 1800 ms gap

    auto gaps = detectHardSilencesFromEnergy(pcm.data(), pcm.size(), 0.004 * 0.004, 1000);
    assert(gaps.size() == 1);
    assert(gaps[0].durationMs >= 1740);

    const std::string text = "是。我们现在开始";
    const size_t shiEnd = std::string("是").size();
    const size_t punctEnd = std::string("是。").size();
    std::vector<TimedToken> tokens = {
        {shiEnd, 120 * 16},
        {punctEnd, 300 * 16},
        {punctEnd + std::string("我们").size(), 2160 * 16},
        {text.size(), 2800 * 16},
    };
    SplitBoundary split{};
    assert(alignTokensToHardGap(tokens, text, 0, text.size(), 100 * 16, gaps[0], split));
    assert(text.substr(0, split.splitByte) == "是。");
    assert(text.substr(split.splitByte) == "我们现在开始");
    assert(split.rightOnsetSample >= 2100 * 16);
    std::printf("PASS testShortReplyShiDuiPreserved (gap=%dms, rightOnsetMs=%lld)\n",
                split.pauseMs, static_cast<long long>(split.rightOnsetSample / 16));
}

static void testBriefBreathNotHardSplit() {
    // 260 ms breath pause must NOT trigger hard audio split
    std::vector<float> pcm(3200 * kRate / 1000, 0.0f);
    fillTone(pcm, 100, 1200, 0.25f, 320.0f);
    fillTone(pcm, 1460, 2900, 0.25f, 350.0f);

    auto gaps = detectHardSilencesFromEnergy(pcm.data(), pcm.size(), 0.004 * 0.004, 1000);
    assert(gaps.empty());
    std::printf("PASS testBriefBreathNotHardSplit\n");
}

static void fillVoiceTimbre(std::vector<float> &pcm, int startMs, int endMs, float amp,
                            float f1, float f2, float f3) {
    const size_t s0 = static_cast<size_t>(startMs) * kRate / 1000;
    const size_t s1 = std::min(pcm.size(), static_cast<size_t>(endMs) * kRate / 1000);
    for (size_t i = s0; i < s1; ++i) {
        const float t = static_cast<float>(i) / kRate;
        const float env = 0.75f + 0.25f * std::sin(2.0f * 3.14159265f * 5.0f * t);
        const float wave = 0.55f * std::sin(2.0f * 3.14159265f * f1 * t)
                         + 0.30f * std::sin(2.0f * 3.14159265f * f2 * t)
                         + 0.15f * std::sin(2.0f * 3.14159265f * f3 * t);
        pcm[i] += amp * env * wave;
    }
}

static void testZeroPauseSpeakerChange() {
    // Speaker A (low vocal tract formants) 0..1800 ms, Speaker B (higher formants) 1800..3600 ms, 0 ms gap
    std::vector<float> pcm(3600 * kRate / 1000, 0.0f);
    fillVoiceTimbre(pcm, 0, 1800, 0.25f, 165.0f, 430.0f, 1020.0f);
    fillVoiceTimbre(pcm, 1800, 3600, 0.23f, 270.0f, 1620.0f, 3350.0f);

    auto changes = detectSpeakerChanges(pcm.data(), pcm.size(), 0, static_cast<int64_t>(pcm.size()), 0.004 * 0.004);
    assert(changes.size() == 1);
    const int changeMs = static_cast<int>(changes[0].sampleOffset / 16);
    assert(changeMs >= 1600 && changeMs <= 2000);

    const std::string text = "你觉得怎么样我觉得非常不错";
    const size_t s1End = std::string("你觉得怎么样").size();
    std::vector<TimedToken> tokens = {
        {std::string("你觉得").size(), 200 * 16},
        {s1End, 900 * 16},
        {s1End + std::string("我觉得").size(), 1820 * 16},
        {text.size(), 2600 * 16},
    };
    SplitBoundary split{};
    assert(alignTokensToSpeakerChange(tokens, text, 0, text.size(), 0, static_cast<int64_t>(pcm.size()), changes[0], split));
    assert(text.substr(0, split.splitByte) == "你觉得怎么样");
    assert(text.substr(split.splitByte) == "我觉得非常不错");
    assert(std::string(split.reason) == "speaker_change");
    std::printf("PASS testZeroPauseSpeakerChange (at=%dms, dist=%.2f)\n", changeMs, changes[0].distance);
}

static void testSingleSpeakerLevelVariationNoFalseSplit() {
    // Same speaker timbre throughout, only volume changes from 0.16 -> 0.32 at 1800 ms
    std::vector<float> pcm(3600 * kRate / 1000, 0.0f);
    fillVoiceTimbre(pcm, 0, 1800, 0.16f, 180.0f, 460.0f, 1100.0f);
    fillVoiceTimbre(pcm, 1800, 3600, 0.32f, 180.0f, 460.0f, 1100.0f);

    auto changes = detectSpeakerChanges(pcm.data(), pcm.size(), 0, static_cast<int64_t>(pcm.size()), 0.004 * 0.004);
    assert(changes.empty());
    std::printf("PASS testSingleSpeakerLevelVariationNoFalseSplit\n");
}

static void testPauseMustBelongToTokenBoundary() {
    constexpr double noiseFloor = 0.004 * 0.004;
    std::vector<float> pcm(5000 * kRate / 1000, 0.0f);
    fillTone(pcm, 0, 1000, 0.25f, 320.0f);
    fillTone(pcm, 1800, 3500, 0.24f, 410.0f);

    assert(localPauseMs(pcm.data(), pcm.size(), 1800 * 16, noiseFloor) == 800);
    assert(localPauseMs(pcm.data(), pcm.size(), 1880 * 16, noiseFloor) == 800);
    assert(localPauseMs(pcm.data(), pcm.size(), 2400 * 16, noiseFloor) == 0);
    assert(localPauseMs(pcm.data(), pcm.size(), 3420 * 16, noiseFloor) == 0);
    std::printf("PASS testPauseMustBelongToTokenBoundary\n");
}

static void testOneSidedGap() {
    SplitBoundary split{};
    HardSilenceGap gap{16000, 35200, 1200, true};
    const std::string word = "サッカー";
    const auto prefix = word.size() - 3;
    for (int64_t t : {10000, 35200}) {
        std::vector<TimedToken> tokens{{prefix, 1600}, {word.size(), t}};
        assert(!alignTokensToHardGap(tokens, word, 0, word.size(), 0, gap, split));
    }
    const std::string text = "Good morning";
    std::vector<TimedToken> before{{4, 1600}, {text.size(), 8800}};
    assert(!alignTokensToHardGap(before, text, 0, text.size(), 0, gap, split));
    before[1].startSample = 35600;
    assert(alignTokensToHardGap(before, text, 0, text.size(), 0, gap, split));
}

static void testNearThresholdPauseNeedsEnergyAndKeepsWordWhole() {
    std::vector<float> pcm(3600 * 16, 0.0f);
    fillTone(pcm, 100, 1200, .25f, 520.0f);
    fillTone(pcm, 2200, 3500, .25f, 650.0f);
    std::vector<float> vad(180, .9f);
    std::fill(vad.begin() + 63, vad.begin() + 108, .01f);
    constexpr double floor = .004 * .004;
    assert(detectHardSilencesFromVad(vad.data(), vad.size(), pcm.size()).empty());
    auto gaps = detectCorroboratedHardSilences(pcm.data(), pcm.size(), floor, vad);
    assert(gaps.size() == 1 && gaps[0].corroboration == PauseCorroboration::FullBand);

    SplitBoundary split{};
    const std::string word = "network";
    const std::vector<TimedToken> fragments{{3, 1000 * 16}, {7, 2200 * 16}};
    assert(!alignTokensToHardGap(fragments, word, 0, word.size(), 0, gaps[0], split));
    const std::string phrase = "Networks. Next topic";
    const std::vector<TimedToken> words{{9, 1000 * 16}, {20, 2200 * 16}};
    assert(alignTokensToHardGap(words, phrase, 0, phrase.size(), 0, gaps[0], split));

    fillTone(pcm, 1200, 1940, .25f, 550.0f);
    assert(detectCorroboratedHardSilences(pcm.data(), pcm.size(), floor, vad).empty());
}

static void testVoiceBandCorroboratesGapOverRumble() {
    std::vector<float> pcm(3600 * 16, 0.0f);
    fillTone(pcm, 0, 3600, .08f, 55.0f);
    fillTone(pcm, 100, 1200, .25f, 520.0f);
    fillTone(pcm, 2200, 3500, .25f, 650.0f);
    std::vector<float> vad(180, .9f);
    std::fill(vad.begin() + 63, vad.begin() + 108, .01f);
    const auto gaps = detectCorroboratedHardSilences(pcm.data(), pcm.size(), .004 * .004, vad);
    assert(gaps.size() == 1 && gaps[0].corroboration == PauseCorroboration::VoiceBand);
}

static void testMeaningAcrossShortPause() {
    using semantic::needsContinuation;
    assert(needsContinuation("en", "We stopped because.", "the road was closed", 420));
    assert(needsContinuation("es", "El ministro neg\u00f3.", "haber recibido dinero", 410));
    assert(needsContinuation("zh", "\u751f\u4ea7\u6210\u672c\u53d6\u51b3\u4e8e\u3002", "\u539f\u6599\u4ef7\u683c", 340));
    assert(needsContinuation("ja", "\u5b89\u5168\u6027\u306b\u3064\u3044\u3066\u3002", "\u8a71\u3057\u5408\u3046", 490));
    assert(!needsContinuation("en", "We stopped because.", "Meanwhile, the next team arrived", 420));
    assert(!needsContinuation("en", "We stopped because.", "the road was closed", 800));
    assert(!needsContinuation("es", "No.", "El ministro lleg\u00f3", 300));
    assert(!needsContinuation("en", "The road was closed.", "we left", 200));
    assert(!needsContinuation("fr", "We stopped because.", "the road was closed", 420));
    assert(semantic::needsWindowContinuation("en", "It depends on how.", 0));
    assert(!semantic::needsWindowContinuation("en", "It depends on how.", 800));
    assert(!semantic::needsWindowContinuation("en", "We already left.", 0));
    assert(semantic::forcedRetryReserve(0, 0, 0) == 1750000);
    assert(semantic::forcedRetryReserve(1000000, 1200, 800) == 2250000);
}

int main() {
    testMeaningAcrossShortPause();
    testOneSidedGap();
    testClean1800msGapNoPunctuation();
    testContinuousMusicBed1800msGap();
    testSileroVadWithLoudMusicAndSpike();
    testShortReplyShiDuiPreserved();
    testBriefBreathNotHardSplit();
    testZeroPauseSpeakerChange();
    testSingleSpeakerLevelVariationNoFalseSplit();
    testPauseMustBelongToTokenBoundary();
    testNearThresholdPauseNeedsEnergyAndKeepsWordWhole();
    testVoiceBandCorroboratesGapOverRumble();
    std::printf("ALL 12 PAUSE, SPEAKER-CHANGE & SEMANTIC BOUNDARY TESTS PASSED.\n");
    return 0;
}
