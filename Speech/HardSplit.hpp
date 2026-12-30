#pragma once
#include "VoiceBand.hpp"
#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <string_view>
#include <vector>

namespace tvspeech {

// Use the same reading-rate bound for independently measured audio activity
// and for high-confidence Silero frames. Count UTF-8 leading bytes only.
inline bool exceedsAudioDuration(std::string_view text, std::string_view language, int activeMs) {
    const bool cjk = language == "ja" || language == "zh";
    const bool ko = language == "ko";
    const auto letters = std::count_if(text.begin(), text.end(), [](unsigned char c) {
        return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') ||
               (c >= '0' && c <= '9') || c >= 0xc0;
    });
    const int minLetters = cjk ? 10 : (ko ? 12 : 16);
    const int charsPerSec = cjk ? 16 : (ko ? 18 : 32);
    return letters >= minLetters && letters * 1000 > (activeMs + 160) * charsPerSec;
}

// A short burst in a long non-speech interval can trigger a complete
// invented sentence. Only test that extreme tail of the distribution.
// Silero frames are 32 ms. Allow 160 ms of boundary error and preserve
// short replies even with a very weak detection.
inline bool sparseSentence(std::string_view text, std::string_view language,
                           const std::vector<float>& probabilities, int first) {
    const bool cjk = language == "ja" || language == "zh";
    const bool ko = language == "ko";
    const bool euro = language == "en" || language == "es" || language == "fr" ||
                      language == "de" || language == "it";
    if ((!cjk && !ko && !euro) || first < 0 ||
        probabilities.size() < static_cast<size_t>(first) + 157) return false;
    int active = 0;
    for (size_t i = static_cast<size_t>(first); i < probabilities.size(); ++i) {
        const auto value = probabilities[i];
        if (!std::isfinite(value)) return false;
        if (value >= .45f && ++active > 10) return false;
    }
    return exceedsAudioDuration(text, language, active * 32);
}

// A decoder can repeat a whole sentence before emitting its stop token.
// Keep natural repetitions and short replies. Only collapse full copies
// that could not plausibly fit in the available speech interval.
inline size_t singleCopyBytes(std::string_view text, std::string_view language, int64_t samples) {
    const bool cjk = language == "ja" || language == "zh";
    const bool ko = language == "ko";
    const bool euro = language == "en" || language == "es" || language == "fr" ||
                      language == "de" || language == "it";
    if (samples <= 0 || (!cjk && !ko && !euro)) return text.size();
    const size_t begin = text.find_first_not_of(" \t\r\n");
    if (begin == std::string_view::npos) return text.size();
    const size_t end = text.find_last_not_of(" \t\r\n") + 1;
    const auto body = text.substr(begin, end - begin);
    const auto chars = std::count_if(body.begin(), body.end(), [](unsigned char c) {
        return (c & 0xc0) != 0x80;
    });
    const int rateLimit = cjk ? 12 : (ko ? 15 : 28);
    if (chars * 16000 <= samples * rateLimit) return text.size();
    auto lower = [](unsigned char c) { return c >= 'A' && c <= 'Z' ? c + 32 : c; };
    const int minCopyChars = cjk ? 12 : (ko ? 10 : 14);
    for (size_t copies = 2; copies <= 4; ++copies) {
        const size_t gap = cjk ? 0 : 1;
        if ((body.size() + gap) % copies) continue;
        const size_t stride = (body.size() + gap) / copies;
        if (stride <= gap || chars < static_cast<int64_t>(copies) * minCopyChars) continue;
        if (gap && (body[stride - 1] != ' ' ||
                    std::count(body.begin(), body.begin() + stride - 1, ' ') < 2)) continue;
        if ((static_cast<unsigned char>(body[stride]) & 0xc0) == 0x80) continue;
        if (std::equal(body.begin() + stride, body.end(), body.begin(),
                       [&](unsigned char a, unsigned char b) { return lower(a) == lower(b); }))
            return begin + stride - gap;
    }
    return text.size();
}

struct TimedToken {
    size_t endByte;
    int64_t startSample;
};

enum class PauseCorroboration { None, FullBand, VoiceBand };

struct HardSilenceGap {
    int64_t startSample = 0; // Start of non-speech span relative to window[0] (16 kHz)
    int64_t endSample = 0;   // End of non-speech span / onset of next utterance (16 kHz)
    int durationMs = 0;
    bool fromVad = false;
    PauseCorroboration corroboration = PauseCorroboration::None;
};

struct SplitBoundary {
    size_t splitByte = 0;
    int64_t leftEndSample = 0;
    int64_t rightOnsetSample = 0;
    int pauseMs = 0;
    const char *reason = "window_end";
};

// Match a quiet run to the onset of the right-hand token. A pause elsewhere
// in the window (or after the last word) cannot justify cutting this token.
inline int localPauseMs(const float *pcm, size_t sampleCount, int64_t onset, double noiseFloor) {
    constexpr int64_t block = 320;
    constexpr int64_t tolerance = 8; // 160 ms for alignment drift
    const auto blocks = static_cast<int64_t>(sampleCount / block);
    if (!pcm || blocks < 3 || onset < 0 || onset / block >= blocks) return 0;
    const auto boundary = onset / block;
    const auto edge = std::min(blocks - 1, boundary + tolerance);
    const auto first = std::max<int64_t>(0, boundary - 80);
    const auto power = [&](int64_t index) {
        double sum = 0;
        const float *samples = pcm + index * block;
        for (int64_t i = 0; i < block; ++i) sum += samples[i] * samples[i];
        return sum / block;
    };
    double surrounding = 0;
    for (int64_t i = first; i <= std::min(blocks - 1, boundary + 50); ++i)
        surrounding = std::max(surrounding, power(i));
    const double threshold = std::max(noiseFloor * 2.5,
        std::clamp(surrounding * .04, .005 * .005, .035 * .035));

    int64_t runStart = -1;
    int quiet = 0, best = 0;
    bool skippedSpike = false;
    for (int64_t i = first; i <= edge; ++i) {
        const double level = power(i);
        if (level < threshold) {
            if (runStart < 0) runStart = i;
            ++quiet;
            continue;
        }
        if (quiet >= 3 && !skippedSpike && i < edge && level < surrounding * .35 && power(i + 1) < threshold) {
            skippedSpike = true;
            continue;
        }
        if (runStart > 0 && i >= boundary - tolerance && runStart < boundary)
            best = std::max(best, quiet);
        runStart = -1;
        quiet = 0;
        skippedSpike = false;
    }
    return best * 20;
}

inline bool isContinuationByte(char c) {
    return (static_cast<unsigned char>(c) & 0xc0) == 0x80;
}

#include "vocab/punctuation.inc"

inline size_t attachTrailingPunctuation(std::string_view text, size_t split, size_t limit) {
    while (split < limit) {
        const char ch = text[split];
        if (ch == '.' || ch == ',' || ch == '?' || ch == '!' || ch == ';' || ch == ':') {
            ++split;
            continue;
        }
        if (split + 3 <= limit) {
            const std::string_view mark = text.substr(split, 3);
            bool matched = false;
            for (const auto p : kCjkTrailingPunct) {
                if (mark == p) { matched = true; break; }
            }
            if (matched) {
                split += 3;
                continue;
            }
        }
        break;
    }
    return split;
}

// Detect high-confidence non-speech intervals (>= minGapMs) from frame-level Silero VAD probabilities.
// Always requires real speech on both sides of the interval so leading/trailing silence is excluded.
inline std::vector<HardSilenceGap> detectHardSilencesFromVad(
    const float *probs,
    int count,
    int64_t windowSamples,
    int minGapMs = 1000
) {
    std::vector<HardSilenceGap> gaps;
    if (!probs || count < 4 || windowSamples <= 0) return gaps;

    const double samplesPerFrame = static_cast<double>(windowSamples) / static_cast<double>(count);
    std::vector<bool> speech(static_cast<size_t>(count), false);
    for (int i = 0; i < count; ++i) {
        const float p = probs[i];
        speech[static_cast<size_t>(i)] = !std::isfinite(p) || p >= 0.30f;
    }
    // Suppress an isolated single-frame low-confidence spike inside a sustained non-speech span.
    for (int i = 1; i + 1 < count; ++i) {
        if (speech[static_cast<size_t>(i)] &&
            !speech[static_cast<size_t>(i - 1)] &&
            !speech[static_cast<size_t>(i + 1)] &&
            std::isfinite(probs[i]) && probs[i] < 0.55f) {
            speech[static_cast<size_t>(i)] = false;
        }
    }

    int firstSpeech = -1;
    int lastSpeech = -1;
    for (int i = 0; i < count; ++i) {
        if (speech[static_cast<size_t>(i)]) {
            if (firstSpeech < 0) firstSpeech = i;
            lastSpeech = i;
        }
    }
    if (firstSpeech < 0 || lastSpeech <= firstSpeech) return gaps;

    int runStart = -1;
    for (int i = firstSpeech; i <= lastSpeech; ++i) {
        if (!speech[static_cast<size_t>(i)]) {
            if (runStart < 0) runStart = i;
        } else if (runStart >= 0) {
            const int64_t startSample = static_cast<int64_t>(std::llround(runStart * samplesPerFrame));
            const int64_t endSample = static_cast<int64_t>(std::llround(i * samplesPerFrame));
            const int durationMs = static_cast<int>((endSample - startSample) * 1000 / 16000);
            if (durationMs >= minGapMs) {
                gaps.push_back({startSample, endSample, durationMs, true});
            }
            runStart = -1;
        }
    }
    return gaps;
}

// Energy-based fallback when a neural VAD model is not present.
// Uses the 92nd-percentile block power as voice reference so a steady music bed (-11..-18 dB)
// still resolves cleanly into a hard non-speech gap.
inline std::vector<HardSilenceGap> detectHardSilencesFromEnergy(
    const float *pcm,
    size_t sampleCount,
    double noiseFloor,
    int minGapMs = 1000,
    bool speechBand = false
) {
    std::vector<HardSilenceGap> gaps;
    constexpr size_t blockSize = 320; // 20 ms at 16 kHz
    const size_t blocks = sampleCount / blockSize;
    if (!pcm || blocks < static_cast<size_t>(minGapMs / 20) + 8) return gaps;

    std::vector<double> powers(blocks, 0.0);
    VoiceBand voiceBand(pcm[0]);
    for (size_t b = 0; b < blocks; ++b) {
        double sum = 0.0;
        const float *ptr = pcm + b * blockSize;
        for (size_t i = 0; i < blockSize; ++i) {
            const double x = speechBand ? voiceBand.push(ptr[i]) : ptr[i];
            sum += x * x;
        }
        powers[b] = sum / static_cast<double>(blockSize);
    }

    std::vector<double> sorted = powers;
    const size_t refIdx = std::min(blocks - 1, (blocks * 92) / 100);
    std::nth_element(sorted.begin(), sorted.begin() + static_cast<ptrdiff_t>(refIdx), sorted.end());
    const double voiceRef = sorted[refIdx];
    if (voiceRef <= 0.006 * 0.006) return gaps;

    const double threshold = std::max(
        noiseFloor * 2.5,
        std::clamp(voiceRef * 0.08, 0.005 * 0.005, 0.045 * 0.045)
    );
    const double spikeCeiling = voiceRef * 0.35;

    std::vector<bool> voiced(blocks, false);
    for (size_t b = 0; b < blocks; ++b) {
        voiced[b] = powers[b] >= threshold;
    }
    // Tolerate 1-2 block (20-40 ms) soft music/breath spikes inside an ongoing pause.
    for (size_t b = 1; b + 1 < blocks; ++b) {
        if (voiced[b] && powers[b] < spikeCeiling && !voiced[b - 1]) {
            if (!voiced[b + 1]) {
                voiced[b] = false;
            } else if (b + 2 < blocks && powers[b + 1] < spikeCeiling && !voiced[b + 2]) {
                voiced[b] = false;
                voiced[b + 1] = false;
            }
        }
    }

    // Require at least 4 voiced blocks (80 ms) before and after a gap so short replies
    // like "是", "对", "はい" are preserved while isolated clicks are ignored.
    std::vector<int> prefixVoiced(blocks + 1, 0);
    for (size_t b = 0; b < blocks; ++b) {
        prefixVoiced[b + 1] = prefixVoiced[b] + (voiced[b] ? 1 : 0);
    }
    const int totalVoiced = prefixVoiced[blocks];
    if (totalVoiced < 8) return gaps;

    size_t runStart = blocks;
    for (size_t b = 0; b < blocks; ++b) {
        if (!voiced[b]) {
            if (runStart == blocks) runStart = b;
        } else if (runStart < blocks) {
            const int beforeVoiced = prefixVoiced[runStart];
            const int afterVoiced = totalVoiced - prefixVoiced[b];
            const int durationMs = static_cast<int>((b - runStart) * 20);
            if (beforeVoiced >= 4 && afterVoiced >= 4 && durationMs >= minGapMs) {
                gaps.push_back({
                    static_cast<int64_t>(runStart * blockSize),
                    static_cast<int64_t>(b * blockSize),
                    durationMs,
                    false
                });
            }
            runStart = blocks;
        }
    }
    return gaps;
}

// Keep the neural boundaries for token alignment. Energy can corroborate a
// near-threshold VAD gap but cannot create a boundary by itself.
inline std::vector<HardSilenceGap> detectCorroboratedHardSilences(
    const float *pcm, size_t count, double noiseFloor, const std::vector<float> &vad
) {
    constexpr int hardGapMs = 1000;
    constexpr int64_t edgeSlop = 200 * 16;
    auto gaps = detectHardSilencesFromVad(vad.data(), static_cast<int>(vad.size()), count, 760);
    const auto nearThreshold = [](const HardSilenceGap &gap) { return gap.durationMs < hardGapMs; };
    if (std::none_of(gaps.begin(), gaps.end(), nearThreshold)) return gaps;

    const auto full = detectHardSilencesFromEnergy(pcm, count, noiseFloor, hardGapMs);
    auto mark = [&](const std::vector<HardSilenceGap> &energy, PauseCorroboration source) {
        for (auto &gap : gaps) {
            if (!nearThreshold(gap) || gap.corroboration != PauseCorroboration::None) continue;
            const bool agrees = std::any_of(energy.begin(), energy.end(), [&](const auto &candidate) {
                return std::abs(candidate.startSample - gap.startSample) <= edgeSlop &&
                       std::abs(candidate.endSample - gap.endSample) <= edgeSlop;
            });
            if (agrees) gap.corroboration = source;
        }
    };
    mark(full, PauseCorroboration::FullBand);
    const auto unresolved = [&](const HardSilenceGap &gap) {
        return nearThreshold(gap) && gap.corroboration == PauseCorroboration::None;
    };
    if (std::any_of(gaps.begin(), gaps.end(), unresolved)) {
        // The full-band noise floor also includes rumble and hiss.
        mark(detectHardSilencesFromEnergy(pcm, count, 0, hardGapMs, true), PauseCorroboration::VoiceBand);
    }
    gaps.erase(std::remove_if(gaps.begin(), gaps.end(), unresolved), gaps.end());
    return gaps;
}

// Align Whisper tokens to a detected hard audio silence gap.
// Returns true and fills `out` when tokens span both sides of the gap.
inline bool alignTokensToHardGap(
    const std::vector<TimedToken> &tokens,
    std::string_view text,
    size_t segFirst,
    size_t segLast,
    int64_t segOnset,
    const HardSilenceGap &gap,
    SplitBoundary &out
) {
    if (tokens.size() < 2 || segLast <= segFirst) return false;
    if (gap.endSample <= segOnset + 1600) return false;

    const int64_t gapMid = (gap.startSample + gap.endSample) / 2;
    const int64_t leftCutoff = std::max(gapMid, gap.endSample - 1600);

    size_t bestSplit = 0;
    bool found = false;

    for (size_t i = 0; i + 1 < tokens.size(); ++i) {
        const size_t candidate = tokens[i].endByte;
        if (candidate <= segFirst || candidate >= segLast) continue;
        if (isContinuationByte(text[candidate])) continue;
        const auto wordByte = [](unsigned char c) {
            return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
                   (c >= '0' && c <= '9') || c == '\'' || c == '-';
        };
        if (gap.corroboration != PauseCorroboration::None &&
            wordByte(text[candidate - 1]) && wordByte(text[candidate])) continue;

        const int64_t tokStart = tokens[i].startSample;
        const int64_t nextStart = tokens[i + 1].startSample;
        if (tokStart < 0 && nextStart < 0) continue;

        // Primary match: token starts before the gap ends (or before midpoint) and the next
        // token starts at/after the gap start (or midpoint).
        const bool tokBefore = tokStart >= 0 ? (tokStart < leftCutoff) : (nextStart >= gapMid);

        // A trailing silence is not a boundary between two tokens.
        // Require a timed token on the far side, not just a left match.
        if (tokBefore && nextStart >= gapMid) {
            bestSplit = candidate;
            found = true;
            break;
        }
    }

    if (!found) return false;

    const size_t adjustedSplit = attachTrailingPunctuation(text, bestSplit, segLast);
    if (adjustedSplit <= segFirst || adjustedSplit >= segLast) return false;

    const std::string_view leftView = text.substr(segFirst, adjustedSplit - segFirst);
    const std::string_view rightView = text.substr(adjustedSplit, segLast - adjustedSplit);
    if (leftView.find_first_not_of(" \r\n\t") == std::string_view::npos ||
        rightView.find_first_not_of(" \r\n\t") == std::string_view::npos) {
        return false;
    }

    // Never turn a Japanese vowel-length mark into a new utterance.
    const auto firstRight = rightView.find_first_not_of(" \r\n\t");
    if (rightView.substr(firstRight, 3) == "ー") return false;
    out.splitByte = adjustedSplit;
    out.leftEndSample = std::max(segOnset + 1600, gap.startSample);
    out.rightOnsetSample = std::max(out.leftEndSample + 1600, gap.endSample);
    out.pauseMs = gap.durationMs;
    switch (gap.corroboration) {
    case PauseCorroboration::FullBand: out.reason = "hard_silence_vad_full_band"; break;
    case PauseCorroboration::VoiceBand: out.reason = "hard_silence_vad_voice_band"; break;
    case PauseCorroboration::None:
        out.reason = gap.fromVad ? "hard_silence_vad" : "hard_silence_energy";
        break;
    }
    return true;
}

struct SpeakerChangePoint {
    int64_t sampleOffset = 0; // Change point relative to window[0] (16 kHz)
    float distance = 0.0f;    // Acoustic spectral distance [0..2]
};

// Lightweight 8-band vocal-tract spectral envelope (160..3400 Hz via Goertzel)
// for zero-pause speaker change detection. Level-invariant via per-frame log-mean normalization.
inline std::vector<SpeakerChangePoint> detectSpeakerChanges(
    const float *pcm,
    size_t sampleCount,
    int64_t rangeStartSample,
    int64_t rangeEndSample,
    double noiseFloor,
    float threshold = 0.42f,
    int minSegmentMs = 800
) {
    std::vector<SpeakerChangePoint> changes;
    constexpr size_t blockSize = 320; // 20 ms at 16 kHz
    constexpr int kBands = 8;
    static constexpr std::array<double, kBands> kBandHz = {
        160.0, 260.0, 420.0, 680.0, 1050.0, 1600.0, 2400.0, 3400.0
    };
    static constexpr double kTwoPi = 6.28318530717958647692;

    if (!pcm || sampleCount < blockSize * 60) return changes;
    const size_t startBlock = static_cast<size_t>(std::max<int64_t>(0, rangeStartSample) / static_cast<int64_t>(blockSize));
    const size_t endBlock = std::min(sampleCount / blockSize,
                                     static_cast<size_t>(std::max<int64_t>(0, rangeEndSample) / static_cast<int64_t>(blockSize)));
    if (endBlock <= startBlock + 64) return changes; // Need >= 1.28 s of audio to compare left/right windows
    const size_t nBlocks = endBlock - startBlock;

    std::array<double, kBands> coeffs{};
    for (int k = 0; k < kBands; ++k) {
        coeffs[static_cast<size_t>(k)] = 2.0 * std::cos(kTwoPi * kBandHz[static_cast<size_t>(k)] / 16000.0);
    }

    std::vector<double> powers(nBlocks, 0.0);
    std::vector<std::array<double, kBands>> feats(nBlocks);
    for (size_t b = 0; b < nBlocks; ++b) {
        const float *ptr = pcm + (startBlock + b) * blockSize;
        double sumSq = 0.0;
        for (size_t i = 0; i < blockSize; ++i) {
            const double x = ptr[i];
            sumSq += x * x;
        }
        powers[b] = sumSq / static_cast<double>(blockSize);

        double meanLog = 0.0;
        for (int k = 0; k < kBands; ++k) {
            const double c = coeffs[static_cast<size_t>(k)];
            double s1 = 0.0, s2 = 0.0;
            for (size_t i = 0; i < blockSize; ++i) {
                const double s0 = static_cast<double>(ptr[i]) + c * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            const double bandPower = std::max(0.0, s1 * s1 + s2 * s2 - c * s1 * s2) / static_cast<double>(blockSize * blockSize);
            const double lv = std::log(bandPower + 1e-8);
            feats[b][static_cast<size_t>(k)] = lv;
            meanLog += lv;
        }
        meanLog /= static_cast<double>(kBands);
        for (int k = 0; k < kBands; ++k) {
            feats[b][static_cast<size_t>(k)] -= meanLog;
        }
    }

    std::vector<double> sorted = powers;
    const size_t refIdx = std::min(nBlocks - 1, (nBlocks * 90) / 100);
    std::nth_element(sorted.begin(), sorted.begin() + static_cast<ptrdiff_t>(refIdx), sorted.end());
    const double voiceRef = sorted[refIdx];
    if (voiceRef <= 0.008 * 0.008) return changes;

    const double activeGate = std::max(noiseFloor * 3.0, voiceRef * 0.10);
    constexpr size_t halfWin = 30; // 600 ms on each side
    constexpr size_t minActive = 18; // >= 360 ms voiced in each side

    std::vector<float> scores(nBlocks, 0.0f);
    for (size_t c = halfWin; c + halfWin < nBlocks; ++c) {
        std::array<double, kBands> leftSum{}, rightSum{};
        size_t leftCount = 0, rightCount = 0;
        for (size_t i = c - halfWin; i < c; ++i) {
            if (powers[i] < activeGate) continue;
            for (int k = 0; k < kBands; ++k) leftSum[static_cast<size_t>(k)] += feats[i][static_cast<size_t>(k)];
            ++leftCount;
        }
        for (size_t i = c; i < c + halfWin; ++i) {
            if (powers[i] < activeGate) continue;
            for (int k = 0; k < kBands; ++k) rightSum[static_cast<size_t>(k)] += feats[i][static_cast<size_t>(k)];
            ++rightCount;
        }
        if (leftCount < minActive || rightCount < minActive) continue;

        double dot = 0.0, normL = 0.0, normR = 0.0;
        for (int k = 0; k < kBands; ++k) {
            const double lv = leftSum[static_cast<size_t>(k)] / static_cast<double>(leftCount);
            const double rv = rightSum[static_cast<size_t>(k)] / static_cast<double>(rightCount);
            dot += lv * rv;
            normL += lv * lv;
            normR += rv * rv;
        }
        if (normL < 1e-6 || normR < 1e-6) continue;
        const double cosineDist = 1.0 - std::clamp(dot / (std::sqrt(normL) * std::sqrt(normR)), -1.0, 1.0);
        scores[c] = static_cast<float>(cosineDist);
    }

    // Peak-pick local maxima above high-confidence threshold with minimum spacing.
    const size_t minSpacingBlocks = static_cast<size_t>(std::max(1, minSegmentMs / 20));
    constexpr size_t peakRadius = 20; // +/- 400 ms local peak window
    size_t lastAccepted = 0;
    bool hasAccepted = false;
    for (size_t c = halfWin; c + halfWin < nBlocks; ++c) {
        const float s = scores[c];
        if (s < threshold) continue;
        bool isPeak = true;
        const size_t lo = c > peakRadius ? c - peakRadius : halfWin;
        const size_t hi = std::min(nBlocks - halfWin - 1, c + peakRadius);
        for (size_t j = lo; j <= hi; ++j) {
            if (scores[j] > s || (scores[j] == s && j < c)) {
                isPeak = false;
                break;
            }
        }
        if (!isPeak) continue;
        if (hasAccepted && c - lastAccepted < minSpacingBlocks) continue;
        changes.push_back({
            static_cast<int64_t>((startBlock + c) * blockSize),
            s
        });
        lastAccepted = c;
        hasAccepted = true;
    }
    return changes;
}

// Align Whisper tokens to a detected zero-pause speaker change point.
inline bool alignTokensToSpeakerChange(
    const std::vector<TimedToken> &tokens,
    std::string_view text,
    size_t segFirst,
    size_t segLast,
    int64_t segOnset,
    int64_t segEnd,
    const SpeakerChangePoint &change,
    SplitBoundary &out
) {
    if (tokens.size() < 2 || segLast <= segFirst) return false;
    if (change.sampleOffset <= segOnset + 6400 || change.sampleOffset >= segEnd - 6400) return false;

    size_t bestSplit = 0;
    int64_t bestDist = INT64_MAX;
    for (size_t i = 0; i + 1 < tokens.size(); ++i) {
        const size_t candidate = tokens[i].endByte;
        if (candidate <= segFirst || candidate >= segLast) continue;
        if (isContinuationByte(text[candidate])) continue;
        const int64_t nextStart = tokens[i + 1].startSample;
        if (nextStart < 0) continue;
        const int64_t dist = std::abs(nextStart - change.sampleOffset);
        if (dist <= 6400 && dist < bestDist) { // Within +/- 400 ms of acoustic speaker change
            bestDist = dist;
            bestSplit = candidate;
        }
    }
    if (bestSplit == 0) return false;

    const size_t adjustedSplit = attachTrailingPunctuation(text, bestSplit, segLast);
    if (adjustedSplit <= segFirst || adjustedSplit >= segLast) return false;
    const std::string_view leftView = text.substr(segFirst, adjustedSplit - segFirst);
    const std::string_view rightView = text.substr(adjustedSplit, segLast - adjustedSplit);
    if (leftView.find_first_not_of(" \r\n\t") == std::string_view::npos ||
        rightView.find_first_not_of(" \r\n\t") == std::string_view::npos) {
        return false;
    }

    out.splitByte = adjustedSplit;
    out.leftEndSample = std::max(segOnset + 1600, change.sampleOffset);
    out.rightOnsetSample = out.leftEndSample;
    out.pauseMs = 0;
    out.reason = "speaker_change";
    return true;
}

} // namespace tvspeech
