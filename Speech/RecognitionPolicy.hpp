#pragma once

#include <algorithm>
#include <array>
#include <cstdint>
#include <string_view>

namespace tvspeech {

// One outstanding, unpublished final on the preview media timeline. The
// decoder owns its PCM until completion. A queued packet may contain *future*
// audio, so queue duration is not a substitute for playback lateness.
struct PreviewRecovery {
    enum class Action { Wait, Decode, Release };
    int64_t end = 0, target = 0, onsetUs = 0, deadlineUs = 0, reserveUs = 0;
    size_t overlap = 0;
    bool pause = false;

    static bool eligible(std::string_view reason) {
        return reason == "low_confidence" || reason == "variant_repetition" ||
            reason == "repetition" || reason == "hallucination" ||
            reason == "no_segments" || reason == "empty_text" || reason == "sparse_speech";
    }

    static int64_t deadline(int64_t onsetUs, int64_t voiceEndUs) {
        return std::min(voiceEndUs + 500000, onsetUs + 2500000);
    }

    static bool canProbePrefix(int64_t clockUs, int64_t onsetUs, int64_t prefixEndUs,
                               int64_t windowEndUs, int costMs) {
        // A short, tentative split can cost two passes if the prefix is
        // rejected. Prefer the complete PCM already on hand under pressure.
        if (prefixEndUs - onsetUs >= 2200000) return true;
        const auto cost = costMs > 0 ? costMs : 2000;
        return prefixEndUs > onsetUs && deadline(onsetUs, windowEndUs) - clockUs >=
            (2 * cost + 250) * int64_t{1000};
    }

    static PreviewRecovery plan(int64_t output, size_t samples, int64_t onsetUs, int64_t voiceEndUs,
                                int costMs, bool ended, size_t fallback, size_t trimmed = 0,
                                int64_t buffered = 0) {
        // Match the renderer's first-display limit and readable-preview grace.
        // Do not count discarded room tone towards speech context. When a
        // speculative split failed, the full window is already available.
        const auto reserve = (std::max(500, costMs) + 150) * int64_t{1000};
        const auto room = 64000 - std::min<size_t>(samples, 64000);
        const auto extra = ended || buffered > 0 ? 0 : std::min<size_t>(15360 + trimmed, room);
        return {output - buffered, output + static_cast<int64_t>(extra), onsetUs,
                deadline(onsetUs, voiceEndUs), reserve, fallback, ended};
    }

    Action decide(int64_t clockUs, int64_t position, bool freshClock, bool atPause) const {
        if (!freshClock) return Action::Wait;
        if (clockUs < 0 || deadlineUs - clockUs < reserveUs) return Action::Release;
        if (position >= target || atPause || deadlineUs - clockUs <= reserveUs + 150000)
            return Action::Decode;
        return Action::Wait;
    }

    // The whole retry may no longer fit. Pay for a normal live-sized prefix
    // only if its own, earlier deadline is still reachable. Discount just
    // the variable half of inference cost when shortening the input.
    static constexpr int64_t liveSamples = 35200;
    int64_t prefixDeadline(int64_t clockUs, int64_t startUs, int64_t samples) const {
        if (pause || clockUs < 0 || samples < liveSamples + 8000) return 0;
        const auto until = deadline(onsetUs, startUs + liveSamples * 1000000 / 16000);
        const auto estimate = reserveUs - (reserveUs - 150000) * (samples - liveSamples) / (2 * samples);
        return until - clockUs >= estimate ? until : 0;
    }
};

// Pressure changes optional work, never the minimum evidence for publication.
struct RecognitionPlan {
    enum class Budget { Green, Yellow, Red };
    Budget budget;
    bool fast;

    static RecognitionPlan make(int64_t backlogUs, int prerollMs, int recognitionMs,
                                int translationMs, int workers, bool fast) {
        const int queuedMs = static_cast<int>(std::clamp<int64_t>(backlogUs / 1000, 0, 1200));
        const int remaining = prerollMs - recognitionMs - translationMs - queuedMs;
        if (backlogUs >= 1200000 || recognitionMs >= 1600 || (prerollMs > 0 && remaining <= 250))
            return {Budget::Red, fast};
        if (backlogUs >= 400000 || workers <= 1 || (prerollMs > 0 && remaining < 4000))
            return {Budget::Yellow, fast};
        return {Budget::Green, fast};
    }

    struct PreviewSchedule {
        size_t windowSamples;
        bool allowDraft;
        bool releaseAtPause;
    };

    // Use the PTS of PCM reaching the decoder, not the fetch horizon or a
    // configured playback delay. Time spent waiting in the queue has already
    // elapsed on this clock. Reserve one pass for a final and two for a draft.
    PreviewSchedule previewSchedule(int64_t leadUs, int recognitionMs, bool interimCapacity,
                                    int64_t pauseSample, size_t samples) const {
        constexpr size_t live = 35200; // 2.2 seconds at 16 kHz
        constexpr size_t ceiling = 64000;
        const auto costMs = recognitionMs > 0 ? recognitionMs : 2000;
        const auto leadMs = std::clamp<int64_t>(leadUs / 1000, 0, 10000);
        // Until a first timing arrives, give context to the cold decoder.
        // Then limit capture plus measured inference to the observed lead.
        const auto reserveMs = costMs + 250;
        const auto captureMs = recognitionMs > 0 ? leadMs - reserveMs
            : 4000 - std::max<int64_t>(0, reserveMs - leadMs);
        const auto limit = std::clamp<size_t>(static_cast<size_t>(std::max<int64_t>(0, captureMs)) * 16,
                                              live, ceiling);
        const bool pause = limit > live && pauseSample >= static_cast<int64_t>(live)
            && static_cast<int64_t>(samples) - pauseSample > 320;
        const bool draft = interimCapacity && recognitionMs > 0 && spare()
            && leadMs >= 2 * costMs + 250 && !pause;
        return {limit, draft, pause};
    }

    bool spare() const { return !fast && budget == Budget::Green; }
    int reviewMs() const { return budget == Budget::Red ? 0 : spare() ? 100 : 35; }
    // Only a buffered player can pay for the full-band model. Use measured
    // milliseconds per second of input to avoid starting a doomed pass.
    int deepFilterMs(int prerollMs, int windowMs, int suffixMs, int64_t backlogUs,
                     int recognitionMs, int translationMs, int64_t reviewUs, int msPerSecond) const {
        if (!spare() || !prerollMs || suffixMs <= 0) return 0;
        const int slack = prerollMs - windowMs - std::max(1400, recognitionMs + translationMs + 600)
            - static_cast<int>((std::max<int64_t>(0, backlogUs) + reviewUs) / 1000);
        const int budget = std::min(1200, slack / 2);
        return budget >= 50 + suffixMs * msPerSecond / 1000 ? budget : 0;
    }
    // The classifier and enhancement share the same available lead. Leave
    // time for Whisper and translation even at the end of a long window.
    int enhancementMs(int prerollMs, int windowMs, int64_t backlogUs, int recognitionMs,
                      int translationMs, int64_t reviewUs) const {
        if (!spare()) return 0;
        int slack = prerollMs ? prerollMs - windowMs - std::max(1100, recognitionMs + translationMs + 450)
                              : 140;
        slack -= static_cast<int>((std::max<int64_t>(0, backlogUs) + reviewUs) / 1000);
        return slack < 100 ? 0 : std::min(420, slack / 2);
    }
    int rescueMs(int prerollMs, int windowMs, int64_t backlogUs, int inferenceMs,
                 int translationMs, int64_t reviewUs) const {
        if (!spare() || !prerollMs || inferenceMs > 900) return 0;
        // First decode already spent. Reserve another decode, translation
        // and delivery before assigning any of the remainder to enhancement.
        const int remaining = prerollMs - windowMs - static_cast<int>((backlogUs + reviewUs) / 1000)
            - 2 * std::max(350, inferenceMs) - std::max(450, translationMs + 250) - 150;
        return remaining >= 100 ? std::min(420, remaining) : 0;
    }
    int pauseBlocks(int normal, size_t samples) const {
        // A real break after a substantial phrase can release the decoder.
        // Keep short hesitations intact and never force a mid-word cutoff.
        if (fast && samples >= 64000) return std::min(normal, 16);
        if (budget == Budget::Red && samples >= 64000) return std::min(normal, 20);
        return normal;
    }
    bool canRetry(int prerollMs, int windowMs, int64_t backlogUs, int inferenceMs, int translationMs) const {
        if (!spare() || !prerollMs || inferenceMs > 900) return false;
        const int reserve = 2 * std::max(500, inferenceMs) + std::max(500, translationMs) + 500;
        return prerollMs - windowMs - backlogUs / 1000 >= reserve;
    }
    const char *name() const {
        if (budget == Budget::Red) return fast ? "fast_busy" : "busy";
        if (budget == Budget::Yellow) return fast ? "fast_limited" : "limited";
        return fast ? "fast" : "normal";
    }
};

// Timing hint only. Loud audio is not by itself fast speech. Count separated
// envelope rises, then use the density of published dialogue for subsequent
// phrases. Neither signal can veto speech or authorize text.
struct SpeechPace {
    std::array<int64_t, 13> rises{};
    size_t next = 0;
    int64_t lastRise = -1600, fastUntil = 0;
    double valley = 1;

    void observeBlock(double power, double floor, int64_t sample) {
        valley = std::min(valley, power);
        if (sample - lastRise < 1600 || power < std::max(4 * floor, 3 * valley)) return;
        const auto oldest = rises[next];
        if (oldest && sample - oldest <= 32000) fastUntil = std::max(fastUntil, sample + 48000);
        rises[next] = lastRise = sample;
        next = (next + 1) % rises.size();
        valley = power;
    }

    void observeCue(std::string_view text, std::string_view language, int64_t durationUs, int64_t sample) {
        if (durationUs < 1200000 || durationUs > 10000000) return;
        const int64_t chars = std::count_if(text.begin(), text.end(), [](unsigned char c) {
            return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') ||
                   (c >= '0' && c <= '9') || c >= 0xc0;
        });
        const int perSecond = language == "ja" || language == "zh" ? 7 : language == "ko" ? 9 : 18;
        if (chars * 1000000 >= durationUs * perSecond) fastUntil = sample + 96000;
    }

    bool active(int64_t sample) const { return sample < fastUntil; }
};

} // namespace tvspeech
