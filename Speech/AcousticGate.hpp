#pragma once

#include "Recognizer.h"
#include "RecognitionPolicy.hpp"
#include "VoiceBand.hpp"
#include <algorithm>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <functional>
#include <mutex>
#include <vector>

namespace tvspeech {

// The classifier may see a mixture. Only positive evidence of a non-speech
// window can veto recognition. A missing or late result is inconclusive.
class AcousticGate {
public:
    using BudgetTier = RecognitionPlan::Budget;
    enum class SceneState { CleanSpeech, MusicOrSfxHold, SpeechOverBgm };
    enum class Decision { PassClean, PassOverBgm, PassUncertain, RejectMusicSfx, RejectSilence };

    struct DspMetrics {
        float rms = 0.0f;
        float voiceBandRatio = 0.0f;     // Fraction of energy in ~300-3400 Hz
        float syllableModulation = 0.0f; // Variation of the 20 ms band-limited envelope
        float spectralFlatness = 0.0f;   // High for white/crowd noise, low for voiced/tonal audio
    };

    struct AudioEventHint {
        float speech = -1.0f;
        float music = -1.0f;
        float singing = -1.0f;
        float sfx = -1.0f;
        int64_t updatedUs = -1;
    };

    struct Result {
        Decision decision = Decision::PassUncertain;
        BudgetTier budget = BudgetTier::Green;
        SceneState scene = SceneState::CleanSpeech;
        DspMetrics dsp{};
        const char *reason = "uncertain";
        bool reviewed = false;
        bool musicOrSinging = false;
        // Require a persistent noise floor and either a dominant low rumble
        // or sustained broadband interference. Event labels alone cannot
        // establish the presence or absence of speech.
        bool environmentalNoise(bool lowContrast, int activeMs) const {
            return !musicOrSinging && lowContrast && activeMs >= 2000 &&
                ((dsp.voiceBandRatio < .16f && dsp.spectralFlatness < .10f) ||
                 (dsp.spectralFlatness >= .27f && dsp.syllableModulation < .40f));
        }
    };

    // Per-session ownership lets the Android runtime retire with its channel.
    std::function<int(const float *, int, int, float *)> classifier;

    void resetScene() {
        scene = SceneState::CleanSpeech;
        consecutiveMusic = 0;
        consecutiveOverBgm = 0;
        lastReviewUs = holdUntilUs = -1;
    }

    void reset() {
        resetScene();
        centerEnergyEma = 0.001f;
        lrEnergyEma = 0.001f;
        std::lock_guard<std::mutex> lock(eventMutex);
        eventHint = {};
    }

    // Optional full-window classifier result from the platform.
    void setAudioEvent(float speechProb, float musicProb, float singingProb, float sfxProb, int64_t nowUs) {
        auto clampProb = [](float v) {
            return std::isfinite(v) && v >= 0 && v <= 1 ? v : -1.0f;
        };
        std::lock_guard<std::mutex> lock(eventMutex);
        eventHint.speech = clampProb(speechProb);
        eventHint.music = clampProb(musicProb);
        eventHint.singing = clampProb(singingProb);
        eventHint.sfx = clampProb(sfxProb);
        eventHint.updatedUs = nowUs;
    }

    // Dialogue-weighted downmix for broadcast TV.
    // For 5.1 SMPTE (FL, FR, FC, LFE, BL, BR), prioritize Center (FC) where
    // broadcast dialogue lives, falling back to equal mix if FC is silent.
    float downmixSample(const void *pcm, int frameIndex, int channels, bool floatPcm) {
        auto sampleAt = [&](int ch) -> float {
            const int idx = frameIndex * channels + ch;
            const float v = floatPcm
                ? static_cast<const float *>(pcm)[idx]
                : static_cast<const int16_t *>(pcm)[idx] / 32768.0f;
            return std::isfinite(v) ? std::clamp(v, -1.0f, 1.0f) : 0.0f;
        };
        if (channels == 1) return sampleAt(0);
        if (channels == 2) return 0.5f * (sampleAt(0) + sampleAt(1));
        if (channels == 6) {
            const float fl = sampleAt(0);
            const float fr = sampleAt(1);
            const float fc = sampleAt(2);
            const float bl = sampleAt(4);
            const float br = sampleAt(5);
            // Track FC vs L/R energy lazily on every 16th frame to detect stereo-upmixed 5.1.
            if ((frameIndex & 15) == 0) {
                centerEnergyEma = centerEnergyEma * 0.99f + (fc * fc) * 0.01f;
                lrEnergyEma = lrEnergyEma * 0.99f + (0.5f * (fl * fl + fr * fr)) * 0.01f;
            }
            if (centerEnergyEma > lrEnergyEma * 0.08f && centerEnergyEma > 1e-6f) {
                // Center-dominant dialogue mix; drop LFE and strongly attenuate surrounds.
                return std::clamp(0.62f * fc + 0.16f * fl + 0.16f * fr + 0.03f * bl + 0.03f * br, -1.0f, 1.0f);
            }
            return std::clamp(0.35f * (fl + fr) + 0.20f * fc + 0.05f * (bl + br), -1.0f, 1.0f);
        }
        float sum = 0.0f;
        for (int c = 0; c < channels; ++c) sum += sampleAt(c);
        return sum / static_cast<float>(channels);
    }

    // Signal features for 16 kHz mono PCM.
    static DspMetrics analyzeWindow(const std::vector<float> &pcm, size_t startOffset = 0) {
        DspMetrics m{};
        if (pcm.size() <= startOffset + 640) return m;
        const size_t n = pcm.size() - startOffset;
        const float *x = pcm.data() + startOffset;

        // 1-pole high-pass (~250 Hz @ 16 kHz, a=0.906) and low-pass (~3400 Hz @ 16 kHz, b=0.57)
        // approximate the 300-3400 Hz human voice band in O(N) with zero allocations.
        double totalPower = 0.0;
        double voicePower = 0.0;
        double diffPower = 0.0;
        VoiceBand voiceBand(x[0]);

        // Compute 20 ms (320-sample) voice-band RMS envelopes for the articulation proxy.
        constexpr size_t block = 320;
        const size_t numBlocks = n / block;
        double envSum = 0.0;
        double envSqSum = 0.0;
        double envDiffSum = 0.0;
        double prevEnv = -1.0;

        for (size_t b = 0; b < numBlocks; ++b) {
            double blkTotal = 0.0;
            double blkVoice = 0.0;
            double blkDiff = 0.0;
            const size_t base = b * block;
            for (size_t i = 0; i < block; ++i) {
                const float s = x[base + i];
                blkTotal += static_cast<double>(s) * s;
                if (i > 0) {
                    const float d = s - x[base + i - 1];
                    blkDiff += static_cast<double>(d) * d;
                }
                const float bp = voiceBand.push(s);
                blkVoice += static_cast<double>(bp) * bp;
            }
            totalPower += blkTotal;
            voicePower += blkVoice;
            diffPower += blkDiff;
            const double env = std::sqrt(blkVoice / static_cast<double>(block));
            envSum += env;
            envSqSum += env * env;
            if (prevEnv >= 0.0) envDiffSum += std::abs(env - prevEnv);
            prevEnv = env;
        }

        const size_t used = numBlocks * block;
        if (used == 0 || totalPower <= 1e-12) return m;
        m.rms = static_cast<float>(std::sqrt(totalPower / static_cast<double>(used)));
        m.voiceBandRatio = static_cast<float>(std::clamp(voicePower / totalPower, 0.0, 1.0));
        // Spectral flatness proxy: high first-difference ratio (~1.0-2.0) indicates broadband/white noise.
        m.spectralFlatness = static_cast<float>(std::clamp(std::sqrt(diffPower / totalPower) / 1.414, 0.0, 1.0));
        // Syllable modulation: coefficient of variation of 20 ms voice-band envelope.
        const double meanEnv = envSum / static_cast<double>(numBlocks);
        if (meanEnv > 1e-5 && numBlocks >= 4) {
            const double var = std::max(0.0, envSqSum / static_cast<double>(numBlocks) - meanEnv * meanEnv);
            const double cv = std::sqrt(var) / meanEnv;
            const double delta = (envDiffSum / static_cast<double>(numBlocks - 1)) / meanEnv;
            // Combine envelope spread and short-term articulation change.
            m.syllableModulation = static_cast<float>(std::clamp(0.6 * cv + 0.4 * delta, 0.0, 2.0));
        }
        return m;
    }

    // Only final ambiguous windows need event analysis. The caller has
    // already screened silence, transients and isolated strong short replies.
    Result decide(const std::vector<float> &pcm, size_t unpublished, float vadPeak,
                  bool reliableVad, bool lowContrast, bool final, int64_t nowUs,
                  RecognitionPlan plan) {
        Result out{};
        out.budget = plan.budget;
        if (nowUs >= holdUntilUs && scene != SceneState::CleanSpeech) resetScene();
        auto finish = [&](Decision decision, const char *reason) {
            out.decision = decision;
            out.reason = reason;
            out.scene = scene;
            return out;
        };

        out.dsp = analyzeWindow(pcm, unpublished);
        if (out.dsp.rms == 0) return finish(Decision::RejectSilence, "silence");
        if (reliableVad && vadPeak >= .80f && !lowContrast &&
            out.dsp.syllableModulation >= .25f && out.dsp.voiceBandRatio >= .35f) {
            resetScene();
            return finish(Decision::PassClean, "clear_speech");
        }
        if (!final) return finish(Decision::PassUncertain, "defer_review");
        if (out.budget == BudgetTier::Red)
            return finish(Decision::PassUncertain, "review_no_budget");

        // A previous scene can save a classification, never suppress a new
        // phrase. Strong VAD evidence always breaks a music hold.
        if (scene == SceneState::MusicOrSfxHold && !reliableVad && nowUs < lastReviewUs + 1250000)
            return finish(Decision::PassUncertain, "music_recheck_pending");
        if (scene == SceneState::SpeechOverBgm && reliableVad) {
            out.musicOrSinging = true;
            return finish(Decision::PassOverBgm, "speech_over_bgm_hold");
        }

        AudioEventHint ev{};
        {
            std::lock_guard<std::mutex> lock(eventMutex);
            if (eventHint.updatedUs == nowUs) ev = eventHint;
            if (eventHint.updatedUs <= nowUs) eventHint = {};
        }
        if (ev.updatedUs != nowUs && classifier) {
            const int timeoutMs = plan.reviewMs();
            float scores[4] = {-1, -1, -1, -1};
            out.reviewed = true;
            if (classifier(pcm.data() + unpublished, static_cast<int>(pcm.size() - unpublished),
                           timeoutMs, scores) == 1)
                ev = {scores[0], scores[1], scores[2], scores[3], nowUs};
        }
        const auto valid = [](float v) { return v >= 0 && v <= 1; };
        if (ev.updatedUs != nowUs || !valid(ev.speech) || !valid(ev.music) ||
            !valid(ev.singing) || !valid(ev.sfx)) {
            consecutiveMusic = consecutiveOverBgm = 0;
            return finish(Decision::PassUncertain, out.reviewed ? "review_unavailable" : "dsp_uncertain");
        }

        lastReviewUs = nowUs;
        out.musicOrSinging = std::max(ev.music, ev.singing) >= .45f;
        const float other = std::max({ev.music, ev.singing, ev.sfx});
        if (ev.speech < .15f && other >= .85f) {
            consecutiveOverBgm = 0;
            if (++consecutiveMusic >= 2) {
                scene = SceneState::MusicOrSfxHold;
                holdUntilUs = nowUs + 1250000;
            }
            return finish(Decision::RejectMusicSfx, ev.singing >= .85f ? "confirmed_singing" : "confirmed_music_sfx");
        }
        consecutiveMusic = 0;
        if (ev.speech >= .28f && other >= .45f) {
            if (++consecutiveOverBgm >= 2) {
                scene = SceneState::SpeechOverBgm;
                holdUntilUs = nowUs + 10000000;
            }
            return finish(Decision::PassOverBgm, "speech_over_bgm");
        }
        resetScene();
        if (ev.speech >= .55f) return finish(Decision::PassClean, "review_speech");
        return finish(Decision::PassUncertain, "review_uncertain");
    }

    SceneState currentScene() const { return scene; }

private:
    SceneState scene = SceneState::CleanSpeech;
    int consecutiveMusic = 0;
    int consecutiveOverBgm = 0;
    int64_t lastReviewUs = -1, holdUntilUs = -1;
    float centerEnergyEma = 0.001f;
    float lrEnergyEma = 0.001f;
    std::mutex eventMutex;
    AudioEventHint eventHint{};
};

} // namespace tvspeech
