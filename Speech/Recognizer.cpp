#include "Recognizer.h"
#include "VoiceOnset.hpp"
#include "AcousticGate.hpp"
#include "Gtcrn.hpp"
#include "DeepFilter.hpp"
#include "Confidence.hpp"
#ifdef TVS_YAMNET
#include "Yamnet.hpp"
#include <future>
#include <fstream>
#endif
#include "HardSplit.hpp"
#include "SemanticBoundary.hpp"
#include "NewsVocabulary.hpp"
#include "vocab/recognizer_terms.inc"
#include "whisper.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstdlib>
#include <deque>
#include <memory>
#include <string>
#include <string_view>
#include <utility>
#include <vector>
#ifdef __APPLE__
#include <TargetConditionals.h>
#endif
#if defined(__ANDROID__) || defined(TVS_ANDROID_REPLAY)
#define TVS_ANDROID_DECODER
#include <unistd.h>
#endif
#ifdef __ANDROID__
#include <android/asset_manager.h>
#endif

struct SoundActivity {
    int activeMs = 0;
    bool sustained = false;
    bool stationary = false;
    bool lowContrast = false;
    bool raisedFloor = false;
};

// Speech under a louder hum can have very little variation in absolute
// spectral shape. Compare relative changes over tapered 100 ms blocks.
// Ignore start/stop transients and level changes in an otherwise fixed tone.
static bool isFixedTone(const std::vector<float> &pcm, size_t first) {
    constexpr size_t block = 1600;
    std::vector<double> ratios;
    for (size_t i = first; i + block <= pcm.size(); i += block) {
        double power = 0, delta = 0, previous = 0;
        for (size_t j = 0; j < block; ++j) {
            const double t = double(j) / (block - 1);
            const double taper = 4 * t * (1 - t);
            const double x = pcm[i + j] * taper * taper;
            power += x * x;
            delta += (x - previous) * (x - previous);
            previous = x;
        }
        if (power > block * .002 * .002) ratios.push_back(delta / power);
    }
    if (ratios.size() < 5) return false;
    std::sort(ratios.begin(), ratios.end());
    const size_t trim = std::max<size_t>(1, ratios.size() / 20);
    return ratios[ratios.size() - 1 - trim] <= ratios[trim] * 1.005;
}

// Measure only unpublished PCM. The voiced counter can still include the
// other side of a breath cut. Allow 100 ms of pauses in a 500 ms span.
static SoundActivity measureActivity(const std::vector<float> &pcm, size_t first) {
    SoundActivity activity;
    std::array<int, 25> recent{};
    std::vector<float> levels;
    levels.reserve(pcm.size() / 320);
    size_t blocksThroughSound = 0;
    int active = 0;
    double sum = 0, squares = 0;
    int count = 0;
    for (size_t i = first; i + 320 <= pcm.size(); i += 320) {
        double power = 0, delta = 0;
        for (size_t j = i + 1; j < i + 320; ++j) {
            double x = pcm[j], d = x - pcm[j-1];
            power += x*x;
            delta += d*d;
        }
        auto &slot = recent[((i - first) / 320) % recent.size()];
        active -= slot;
        slot = power > 319 * .004 * .004;
        active += slot;
        if (!slot) continue;
        blocksThroughSound = (i - first) / 320 + 1;
        activity.sustained |= active >= 20;
        levels.push_back(static_cast<float>(power));
        double shape = std::sqrt(delta / power);
        sum += shape;
        squares += shape*shape;
        ++count;
    }
    activity.activeMs = count * 20;
    // A steady chord can pass the pure-tone test. Level changes alone
    // are not articulation.
    activity.stationary = count >= 30 && squares*count - sum*sum < .025*.025*count*count;
    // A nearly continuous noise bed can also produce confident VAD peaks.
    // With less than 8 dB between the quiet and loud deciles, require stronger
    // text evidence. Keep short replies and ordinary pauses independent.
    // Quiet added for endpointing cannot make a noisy bed clean.
    if (activity.activeMs >= 2000 && levels.size() * 10 >= blocksThroughSound * 9) {
        std::sort(levels.begin(), levels.end());
        activity.lowContrast = levels[9 * count / 10] < 6.31f * levels[count / 10];
        // A borderline continuous bed should only affect publication of
        // weak text. It does not send clean or rapid speech to extra models.
        activity.raisedFloor = levels[9 * count / 10] < 10.f * levels[count / 10];
    }
    return activity;
}

// Abort runaway token loops inside whisper_full before they burn the full
// max_tokens budget (~1.8s per loop). Checks trailing content tokens only.
static bool forceEotOnRepetition(whisper_context *ctx,
                                 const whisper_token_data *tokens, int count,
                                 float *logits) {
    const int end = whisper_token_eot(ctx);
    if (end <= 0 || count < 6) return false;
    whisper_token tail[32];
    int n = 0;
    for (int i = count - 1; i >= 0 && n < 32; --i) {
        const auto id = tokens[i].id;
        if (id >= 0 && id < end) tail[n++] = id;
    }
    if (n < 6) return false;
    bool looping = true;
    for (int i = 1; i < 6; ++i) {
        if (tail[i] != tail[0]) { looping = false; break; }
    }
    if (!looping) {
        for (int period = 2; period <= 6 && 3 * period <= n; ++period) {
            bool match = true;
            for (int i = 0; i < period; ++i) {
                if (tail[i] != tail[i + period] || tail[i] != tail[i + 2 * period]) {
                    match = false;
                    break;
                }
            }
            if (match) { looping = true; break; }
        }
    }
    if (!looping) return false;
    logits[end] = *std::max_element(logits, logits + end) + 10.f;
    return true;
}

static void guardRepetition(whisper_context *ctx, whisper_state *,
                            const whisper_token_data *tokens, int count,
                            float *logits, void *) {
    forceEotOnRepetition(ctx, tokens, count, logits);
}

// In a short window the decoder can restart a phrase instead
// of ending it. Prefer an already plausible EOT, especially at a restart.
// Keep the first few tokens free for short, genuinely repeated words.
static void preferEndpoint(whisper_context *ctx, whisper_state *,
                           const whisper_token_data *tokens, int count,
                           float *logits, void *) {
    if (forceEotOnRepetition(ctx, tokens, count, logits)) return;
    if (count < 3) return;
    const int end = whisper_token_eot(ctx);
    const auto first = tokens[0].id;
    const bool restarting = first >= 0 && first < end && logits[first] >= logits[end]
        && logits[first] >= *std::max_element(logits, logits + end);
    if (restarting) logits[end] += 5.f;
}

#ifdef TVS_ANDROID_DECODER
// Catch a looping hypothesis while there is still time to reframe the
// audio. There is no DTW evidence yet: a forced stop can only reject, never
// authorize a truncated transcript. Ordinary short repeats are unaffected.
struct PreviewDecode {
    bool endpoint, loop = false;
    static bool openingLoop(const tvspeech::TranscriptEvidence &hypothesis) {
        const auto &units = hypothesis.units;
        // Leave variant copies and any potentially usable prefix to DTW.
        for (size_t offset = 0; offset < 4; ++offset) {
            for (size_t n = 4; offset + 3 * n <= units.size(); ++n) {
                size_t i = offset;
                while (i < offset + 2 * n && units[i].text == units[i + n].text) ++i;
                if (i == offset + 2 * n) return true;
            }
        }
        return false;
    }
    static void filter(whisper_context *ctx, whisper_state *state,
                       const whisper_token_data *tokens, int count, float *logits, void *data) {
        auto &pass = *static_cast<PreviewDecode *>(data);
        if (count >= 12) {
            const int end = whisper_token_eot(ctx);
            tvspeech::TranscriptEvidence hypothesis;
            for (int i = 0; i < count; ++i) {
                if (tokens[i].id < 0 || tokens[i].id >= end) continue;
                if (const auto *part = whisper_token_to_str(ctx, tokens[i].id))
                    hypothesis.add(tokens[i].p, part, -1);
            }
            hypothesis.finish(0, 0, {}, {});
            if (end > 0 && hypothesis.valid && openingLoop(hypothesis)) {
                pass.loop = true;
                logits[end] = *std::max_element(logits, logits + end) + 10.f;
                return;
            }
        }
        (pass.endpoint ? preferEndpoint : guardRepetition)(ctx, state, tokens, count, logits, nullptr);
    }
};
#endif

#ifndef TVS_ANDROID_DECODER
enum class SpeechTrial { Baseline, Default, Context, Adaptive, Silero, Metal, CoreML, Hybrid };

static bool usesCoreMLEncoder(SpeechTrial trial) {
    return trial == SpeechTrial::CoreML || trial == SpeechTrial::Hybrid;
}

static SpeechTrial speech_trial(int preset) {
    if (preset < 0) return SpeechTrial::Baseline;
    const char *raw = std::getenv("IPTV_WHISPER_SMALL_TRIAL");
    const std::string_view choice = raw ? raw : "";
    if (choice == "baseline") return SpeechTrial::Baseline;
    if (choice == "context") return SpeechTrial::Context;
    if (choice == "adaptive") return SpeechTrial::Adaptive;
    if (choice == "silero") return SpeechTrial::Silero;
    if (choice == "metal") return SpeechTrial::Metal;
#ifdef TVS_COREML_TRIAL
    if (choice == "coreml") return SpeechTrial::CoreML;
    if (choice == "hybrid") return SpeechTrial::Hybrid;
#endif
    return SpeechTrial::Default;
}
#endif

static int probabilityMilli(float value) {
    return std::isfinite(value) ? static_cast<int>(std::clamp(value, 0.f, 1.f) * 1000 + .5f) : -1;
}

// Only the unpublished portion can justify a decode. Keep normal windows on
// their existing threshold; short, otherwise discarded replies need a strong
// continuous run. Separate spikes cannot contribute to the same run.
struct VoiceEvidence {
    int frames = 0, longest = 0, sustained = 0, possible = 0;
    bool strongBurst = false;
    float peak = 0;

    VoiceEvidence(const float *probabilities, int first, int count) {
        int run = 0, high = 0, moderate = 0, low = 0;
        bool strongPeak = false;
        for (int i = first; i < count; ++i) {
            const float p = probabilities[i];
            if (!std::isfinite(p)) {
                run = high = moderate = low = 0;
                strongPeak = false;
                continue;
            }
            ++frames;
            peak = std::max(peak, p);
            low = p >= .15f ? low + 1 : 0;
            possible = std::max(possible, low);
            moderate = p >= .30f ? moderate + 1 : 0;
            sustained = std::max(sustained, moderate);
            run = p >= .45f ? run + 1 : 0;
            high = p >= .70f ? high + 1 : 0;
            strongPeak = high && (strongPeak || p >= .90f);
            strongBurst |= high >= 4 && strongPeak;
            longest = std::max(longest, run);
        }
    }
    // Eight consecutive Silero frames span 256 ms. Isolated peaks,
    // including impacts, must not qualify for the weaker speech path.
    bool sustainedSpeech() const { return sustained >= 8 && peak >= .40f; }
    bool permits(bool shortReply) const {
        if (shortReply) return strongBurst;
        return !frames || longest >= 3 || (peak >= .70f && longest >= 2);
    }
};

using tvspeech::TranscriptEvidence;

// Keep accepted and rejected segments separate. A trailing rejected segment
// cannot overwrite the displayed transcript's scores or its language grade.
struct SpeechSummary {
    TVSpeechScore score{};
    double raw = 0, sum = 0, logs = 0, wordLogs = 0;
    int rawCount = 0, maxNoSpeech = -1;
    void add(const TranscriptEvidence &e, float noSpeech, int grade) {
        const bool first = score.units == 0;
        score.grade = std::max(score.grade, grade);
        raw += e.total;
        rawCount += e.all;
        sum += e.sum;
        logs += e.logs;
        wordLogs += std::log(std::max(1e-7f, e.wordMean)) * e.units.size();
        maxNoSpeech = std::max(maxNoSpeech, probabilityMilli(noSpeech));
        score.content_tokens += e.count;
        score.weak_tokens += e.weak;
        score.units += static_cast<int>(e.units.size());
        score.aligned += e.aligned;
        score.vad_hits += e.voiced;
        score.max_stall = std::max(score.max_stall, e.longestStall);
        if (!e.units.empty()) {
            const int p20 = probabilityMilli(e.p20), gm = probabilityMilli(e.geometric());
            score.p20_milli = first ? p20 : std::min(score.p20_milli, p20);
            score.worst_segment_milli = first ? gm : std::min(score.worst_segment_milli, gm);
        }
    }
    TVSpeechScore finish(TVSpeechTiming *timing) {
        if (score.content_tokens) {
            score.mean_milli = probabilityMilli(sum / score.content_tokens);
            score.geometric_milli = probabilityMilli(std::exp(logs / score.content_tokens));
        }
        if (score.units) score.word_geometric_milli = probabilityMilli(std::exp(wordLogs / score.units));
        if (timing) {
            timing->asr_no_speech_milli = maxNoSpeech;
            timing->asr_confidence_milli = rawCount ? probabilityMilli(raw / rawCount) : -1;
        }
        return score;
    }
};

// Serial acoustic adapter. Timing comes from the first render PTS plus integer
// sample counts. A discontinuity discards the resampler history and partial.
struct TVSpeech {
    whisper_context *ctx = nullptr;
    bool external = false;
    std::vector<float> prepared;
    bool retryPrepared = false, preparedLimit = false;
    int64_t preparedStart = 0, preparedVoice = 0;
    int preparedVoiced = 0, preparedQuiet = 0;
    std::atomic<bool> cancelled{false};
    TVSpeechTiming *timing = nullptr;
    TVSpeechScore lastScore{};
    int cueGrade = 0;
#ifdef TVS_ANDROID_DECODER
    // Reserve CPU for the media clock and decoder on small Android TV devices.
    const long cores = sysconf(_SC_NPROCESSORS_ONLN);
    const int workers = cores < 4 ? 1 : 2;
    bool interimCapacity = cores > 4;
    tvspeech::PreviewRecovery pendingPreview;
    int64_t previewFrozen = 0;
    std::chrono::steady_clock::time_point previewDeadline{};
    bool previewExpired() const {
        return previewDeadline != std::chrono::steady_clock::time_point{} &&
            std::chrono::steady_clock::now() >= previewDeadline;
    }
    int previewCostMs() const {
        return recognitionCount > 0 && recognitionCount < 4
            ? upperQuartile(recognitionCosts, recognitionCount) : recognitionMs;
    }
#else
    static constexpr int workers = 3;
    SpeechTrial trial = SpeechTrial::Baseline;
    int64_t inferenceBudgetUs = 0;

    bool budgetDrafts() const {
        return timedPhrases && (trial == SpeechTrial::Adaptive || trial == SpeechTrial::Silero);
    }

    bool usesShortContext() const {
        if (trial == SpeechTrial::Baseline || usesCoreMLEncoder(trial)) return false;
        return true;
    }
#endif
    std::unique_ptr<whisper_vad_context, decltype(&whisper_vad_free)> vad{nullptr, whisper_vad_free};

    int firstUnpublishedVadFrame(int count) const {
        if (!timedPhrases || count <= 0) return 0;
        // Silero produces one probability per 512 samples. Keep the frame
        // straddling the boundary so a new short word is not lost.
        return static_cast<int>(std::min<int64_t>(count - 1, std::max(carriedThrough, committedEnd) / 512));
    }

    SoundActivity activity;
    bool weakSpeech = false;
    std::string probeLanguage;

    // A low score can suppress drafts. Sustained audio remains a candidate
    // for independent review at the final boundary only when Silero sees at
    // least faint voice activity, avoiding wasted pause-BGM decodes.
    bool acceptWindow(const VoiceEvidence &voice, bool shortReply, bool final) {
        const bool normal = voice.permits(shortReply);
        const bool ambiguous = activity.activeMs >= 240 && voice.possible >= 4;
        const bool faintVoice = activity.sustained && voice.peak >= .25f && voice.possible >= 2;
        weakSpeech = final && !shortReply && (!normal || activity.stationary) &&
            (faintVoice || voice.sustainedSpeech() || ambiguous);
        return normal || weakSpeech;
    }

    bool speechInWindow(bool shortReply = false, bool final = false) {
        weakSpeech = false;
        lastVadPeak = -1;
        lastVadRun = 0;
        lastVadProbs.clear();
        const auto first = timedPhrases ? std::max(carriedThrough, committedEnd) : 0;
        activity = measureActivity(window, std::max<int64_t>(0, first));
        if (!activity.activeMs) {
            if (timing) {
                timing->vad_reason = "silence";
                ++timing->vad_skipped;
            }
            return false;
        }
        if (activity.stationary && !final) {
            if (timing) timing->vad_reason = "stationary";
            return false;
        }
        if (!vad) {
            weakSpeech = activity.stationary;
            if (timing) timing->vad_reason = "unavailable";
            return !shortReply;
        }
        const auto started = std::chrono::steady_clock::now();
        const bool measured = whisper_vad_detect_speech(vad.get(), window.data(), static_cast<int>(window.size()));
        const auto *probabilities = measured ? whisper_vad_probs(vad.get()) : nullptr;
        const auto count = probabilities ? whisper_vad_n_probs(vad.get()) : 0;
        if (probabilities && count > 0) {
            lastVadProbs.assign(probabilities, probabilities + count);
        }
        const VoiceEvidence voice(probabilities, firstUnpublishedVadFrame(count), count);
        lastVadPeak = voice.frames ? voice.peak : -1.0f;
        lastVadRun = voice.longest;
        const bool keep = acceptWindow(voice, shortReply, final);
        if (timing) {
            timing->vad_us += std::chrono::duration_cast<std::chrono::microseconds>(
                std::chrono::steady_clock::now() - started).count();
            timing->vad_skipped += !keep;
            timing->vad_peak_milli = voice.frames ? probabilityMilli(voice.peak) : -1;
            timing->vad_run_frames = voice.longest;
            timing->vad_frames = voice.frames;
            timing->vad_reason = !voice.frames ? "no_scores" :
                shortReply ? (keep ? "short_speech" : "short_weak") :
                weakSpeech ? (activity.sustained ? "sustained_audio" : "sustained_weak") :
                keep ? "speech" : voice.longest ? "transient" : "below_threshold";
        }
        return keep;
    }
    std::vector<float> lastVadProbs;
    bool corroborateHardPauses = true;
    bool semanticBoundaries = true;
    bool forcedContext = true;
    int64_t captionClockUs = -1;
    int64_t rightAudioUs = 0;
    int64_t contextEnd = 0;
    int64_t contextRetryUs = 0;
    float lastVadPeak = -1;
    int lastVadRun = 0;
    size_t lastTrailingVadSize = 0;
    int64_t deferredTailSample = -1;
    const char *lastSplitReason = "none";
    int lastPauseMs = 0;
    uint64_t lastSpeakerId = 0;
    uint64_t nextSpeakerId = 1;
    std::string lang, text;
    tvspeech::NewsVocabulary news;
    tvspeech::AcousticGate acousticGate;
    tvspeech::SpeechPace pace;
    const char *schedule = nullptr;
    int attempts = 0;
    tvspeech::RecognitionPlan workPlan() const {
        return tvspeech::RecognitionPlan::make(backlogUs, prerollMs, recognitionMs,
            translationMs, workers, pace.active(output));
    }
    tvspeech::AcousticGate::Decision lastGateDecision = tvspeech::AcousticGate::Decision::PassClean;
    const char *gateReason = nullptr;
    int64_t reviewUs = 0;
    std::unique_ptr<tvspeech::Gtcrn> enhancer;
    bool environmentalNoise = false, recoveredVoice = false;
    const char *enhancementModel = nullptr;
#ifdef TVS_DEEPFILTER
    tvspeech::DeepFilter deepFilter;
    int64_t deepAfter = 0;
    int deepCost = 145;
#endif
    const char *enhancement = nullptr;
    int64_t enhancementUs = 0, enhanceAfter = 0;
    int consecutiveQuietBlocks = 0;
    int nearFloorRun = 0;
    int64_t backlogUs = 0;
    int64_t nextShortProbe = 0;
    int64_t hangingSubjectEnd = -1;
    int rate = 0, channels = 0, encoding = 0, quiet = 0, voiced = 0, glitch = 0;
    int64_t expectedPacketUs = 0, anchoredStart = 0;
    int64_t origin = 0, input = 0, output = 0, start = 0, revision = 0;
    int64_t firstVoice = 0, lastOnset = 0;
    bool timedPhrases = false;
    struct WordToken {
        size_t endByte;
        int64_t start;
    };
    struct QueuedCue {
        std::string text;
        int64_t startUs;
        int64_t endUs;
        int64_t onsetUs;
        int64_t onsetSample = 0;
        int64_t endSample = 0;
        int64_t rev;
        int64_t isFinal;
        const char *splitReason = "window_end";
        int pauseMs = 0;
        uint64_t speakerId = 0;
        int grade = 0;
        std::string language;
    };
    std::deque<QueuedCue> readyQueue;
    QueuedCue suspendedPhrase;
    int64_t resumeDeadline = 0;
    int64_t resumedAt = -1;
    std::vector<WordToken> previous;
    std::string previousText;
    size_t committedBytes = 0;
    int64_t committedEnd = 0;
    int64_t carriedThrough = 0;
    static constexpr int timedEndQuietBlocks = 30; // 600 ms, with each block representing 20 ms.
    // Use extra context only when a buffered player can pay for it.
    // Keep at least two seconds for recognition and translation. Estimate
    // both on the decoder thread, ignoring isolated cold starts.
    int prerollMs = 0;
    std::array<int, 8> recognitionCosts{};
    size_t recognitionCount = 0;
    int recognitionMs = 0;
    int translationMs = 0;

    static int upperQuartile(std::array<int, 8> samples, size_t count) {
        count = std::min(count, samples.size());
        std::sort(samples.begin(), samples.begin() + count);
        return samples[(3 * count - 1) / 4];
    }

    void recognitionCost(int ms) {
        if (ms <= 0) return;
        recognitionCosts[recognitionCount++ % recognitionCosts.size()] = std::min(ms, 10000);
        if (recognitionCount >= 4) recognitionMs = upperQuartile(recognitionCosts, recognitionCount);
    }

    int processingReserveMs() const {
        return std::max(2000, recognitionMs + translationMs + 250);
    }

    uint64_t costGeneration = 0;
    std::array<int, 8> costs{};
    size_t costCount = 0;
    void translationCost(uint64_t generation, int ms) {
        if (costGeneration != generation) {
            costGeneration = generation;
            costCount = 0;
            translationMs = 0;
        }
        if (ms <= 0 || ms > 5000) return;
        costs[costCount++ % costs.size()] = ms;
        const auto count = std::min(costCount, costs.size());
        if (count < 4) return;
        translationMs = upperQuartile(costs, count);
    }
    bool longBufferedSpeech() const {
        return timedPhrases && prerollMs >= 10000;
    }
    static constexpr size_t maxTimedWindow = 64000; // 4.0 s at 16 kHz
    size_t windowLimit() const {
        if (!timedPhrases) return hasCommittedOnce ? maxTimedWindow : 44800;
        if (prerollMs <= 0) return 35200;
        return static_cast<size_t>(std::clamp(prerollMs - processingReserveMs(), 1600, 4000)) * 16;
    }
    static constexpr int64_t firstDraftSamples = 28800;
    static constexpr int64_t draftIntervalSamples = 24000;
    int64_t nextDraft = firstDraftSamples;
    int64_t lastDraft = 0;
    int64_t recentPause = 0;
    int64_t clausePause = 0;
    int clauseQuiet = 0;
    bool comparableDraft = false;
    bool hasCommittedOnce = false;
    double noiseFloor = .004 * .004;
    std::vector<float> window;
    std::array<float, 32> taps{}, history{};
    ~TVSpeech() { if (ctx) whisper_free(ctx); }
    void begin(int hz, int count, int type, int64_t us) {
#ifdef TVS_ANDROID_DECODER
        pendingPreview = {};
        previewFrozen = 0;
        previewDeadline = {};
#endif
        news.reset();
        retryPrepared = false;
        acousticGate.reset();
        enhanceAfter = 0;
        environmentalNoise = false;
#ifdef TVS_DEEPFILTER
        deepAfter = 0;
#endif
        pace = {};
        consecutiveQuietBlocks = 0;
        lastGateDecision = tvspeech::AcousticGate::Decision::PassClean;
        probeLanguage.clear();
        weakSpeech = false;
        hangingSubjectEnd = -1;
        suspendedPhrase = {};
        contextEnd = contextRetryUs = 0;
        resumeDeadline = 0;
        resumedAt = -1;
        rate = hz; channels = count; encoding = type;
        expectedPacketUs = us; anchoredStart = 0;
        origin = us; input = output = start = quiet = voiced = glitch = revision = 0;
        nextShortProbe = 0;
        carriedThrough = 0;
        noiseFloor = .004 * .004;
        history.fill(0); window.clear();
        lastVadProbs.clear();
        lastTrailingVadSize = 0;
        deferredTailSample = -1;
        hasCommittedOnce = false;
        lastSplitReason = "none";
        lastPauseMs = 0;
        lastSpeakerId = 0;
        nextSpeakerId = 1;
        readyQueue.clear();
        resetDraft();
        // Low-pass before decimation. The output phase is carried across packets.
        double ratio = std::min(1., 15000. / rate), sum = 0;
        for (int i = 0; i < 32; ++i) {
            double x = (i - 15.5) * 3.141592653589793;
            taps[i] = std::sin(ratio*x) / x * (0.54 - 0.46*std::cos(2*3.141592653589793*i/31));
            sum += taps[i];
        }
        for (auto &v : taps) v /= sum;
    }

    void resetDraft() {
        nearFloorRun = 0;
        previous.clear();
        previousText.clear();
        committedBytes = 0;
        committedEnd = 0;
        nextDraft = firstDraftSamples;
        lastDraft = recentPause = clausePause = 0;
        clauseQuiet = 0;
        comparableDraft = false;
    }

    static bool endsWith(std::string_view text, std::string_view mark) {
        return text.size() >= mark.size() && text.substr(text.size() - mark.size()) == mark;
    }

    static std::string_view wordEdge(std::string_view text, bool first) {
        const auto edge = first ? text.find_first_of(" \t") : text.find_last_of(" \t");
        if (edge == std::string_view::npos) return text;
        return first ? text.substr(0, edge) : text.substr(edge + 1);
    }

    static std::string toLowerAscii(std::string_view s) {
        std::string out(s);
        for (char &c : out) if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
        return out;
    }

    bool trailingConnector(std::string_view text) const {
        if (lang == "zh") {
            for (auto c : speech_vocab::kZhTrailingConnectors) {
                if (endsWith(text, c)) return true;
            }
            return false;
        }
        if (lang == "ja") {
            for (auto c : speech_vocab::kJaTrailingConnectors) {
                if (endsWith(text, c)) return true;
            }
            return false;
        }
        const std::string left = toLowerAscii(wordEdge(text, false));
        if (lang == "ko") {
            for (auto c : speech_vocab::kKoTrailingConnectors)
                if (left == c) return true;
            return false;
        }
        if (lang == "en") {
            for (auto c : {"and", "or", "the", "a", "an", "of", "to", "in", "on", "at", "for",
                           "with", "from", "by", "not", "is", "are", "was", "were", "that", "which", "who"})
                if (left == c) return true;
        } else if (lang == "es") {
            for (auto c : {"y", "e", "o", "u", "de", "del", "al", "el", "la", "lo", "los", "las",
                           "que", "no", "en", "con", "sin", "por", "para"})
                if (left == c) return true;
        } else if (lang == "de") {
            for (auto c : {"und", "oder", "der", "die", "das", "den", "dem", "des", "ein", "eine",
                           "einen", "einem", "nicht", "kein", "keine", "in", "an", "auf", "mit", "von", "zu", "bei", "nach"})
                if (left == c) return true;
        } else if (lang == "fr") {
            for (auto c : {"et", "ou", "de", "du", "des", "le", "la", "les", "un", "une", "ne",
                           "pas", "en", "dans", "pour", "avec", "sur", "sans", "que", "qui"})
                if (left == c) return true;
        } else if (lang == "it") {
            for (auto c : {"e", "ed", "o", "di", "del", "della", "a", "al", "alla", "da", "in",
                           "nel", "con", "su", "per", "tra", "fra", "non", "che", "il", "lo", "la", "un", "una"})
                if (left == c) return true;
        }
        return false;
    }

    bool unpunctuatedBoundary(std::string_view text, std::string_view right) const {
        if (trailingConnector(text)) return false;
        if (lang == "zh") {
            for (auto ending : speech_vocab::kZhEndings) {
                if (endsWith(text, ending)) return true;
            }
            return false;
        }
        if (lang == "ja") {
            for (auto ending : speech_vocab::kJaEndings) {
                if (endsWith(text, ending)) return true;
            }
            return false;
        }
        if (lang == "ko") {
            for (auto ending : speech_vocab::kKoEndings) {
                if (endsWith(text, ending)) return true;
            }
            return false;
        }
        const std::string next = toLowerAscii(wordEdge(right, true));
        if (lang == "en") {
            for (auto opening : {"the", "a", "an", "this", "that", "these", "those", "there", "here",
                                 "i", "you", "we", "he", "she", "they", "it", "please", "now", "well",
                                 "so", "but", "however", "actually", "when", "if", "because", "today", "tonight"})
                if (next == opening) return true;
        } else if (lang == "es") {
            for (auto opening : {"el", "la", "los", "las", "un", "una", "hay", "hoy", "ahora", "pero",
                                 "porque", "cuando", "si", "entonces", "bueno", "aquí", "nosotros", "usted", "ustedes", "yo", "él", "ella", "para", "por"})
                if (next == opening) return true;
        } else if (lang == "de") {
            for (auto opening : {"der", "die", "das", "ein", "eine", "ich", "du", "er", "sie", "es",
                                 "wir", "ihr", "hier", "dort", "heute", "jetzt", "aber", "denn", "weil", "wenn", "dass", "also", "nun", "bitte"})
                if (next == opening) return true;
        } else if (lang == "fr") {
            for (auto opening : {"le", "la", "les", "un", "une", "des", "je", "tu", "il", "elle", "on",
                                 "nous", "vous", "ils", "elles", "ce", "cette", "ces", "ici", "maintenant", "mais", "donc", "alors", "quand", "si", "voici", "voilà"})
                if (next == opening) return true;
        } else if (lang == "it") {
            for (auto opening : {"il", "lo", "la", "i", "gli", "le", "un", "una", "uno", "io", "tu",
                                 "lui", "lei", "noi", "voi", "loro", "questo", "questa", "qui", "oggi", "ora", "adesso", "ma", "però", "quindi", "allora", "perché", "quando", "se", "ecco"})
                if (next == opening) return true;
        }
        return false;
    }

    bool hasTerminalEnding(std::string_view raw) const {
        const auto last = raw.find_last_not_of(" \r\n\t");
        if (last == std::string_view::npos) return false;
        const auto text = raw.substr(0, last + 1);
        for (auto mark : speech_vocab::kTerminalMarks) {
            if (endsWith(text, mark)) return true;
        }
        return unpunctuatedBoundary(text, "");
    }

    // A music bed can mask the energy endpoint. Sample a short continuous
    // tail without running Whisper or the platform classifier on a draft.
    int trailingVadPauseMs(bool buffered, size_t holdBack = 0) {
        if (!vad || window.size() < 40000 || voiced < 20) return 0;
        if (!holdBack && window.size() < lastTrailingVadSize + (buffered ? 9600 : 6400)) return 0;
        lastTrailingVadSize = window.size();
        const size_t end = window.size() - holdBack;
        const size_t tailSamples = std::min<size_t>(buffered ? 24000 : 16000, end);
        const bool measured = whisper_vad_detect_speech(
            vad.get(), window.data() + (end - tailSamples), static_cast<int>(tailSamples));
        const auto *probs = measured ? whisper_vad_probs(vad.get()) : nullptr;
        const int count = probs ? whisper_vad_n_probs(vad.get()) : 0;
        if (!probs || count < 4) return 0;
        int trailingQuiet = 0;
        for (int i = count - 1; i >= 0; --i) {
            if (std::isfinite(probs[i]) && probs[i] < 0.35f) ++trailingQuiet;
            else break;
        }
        if (trailingQuiet == 0 || trailingQuiet >= count) return 0;
        const VoiceEvidence preceding(probs, 0, count - trailingQuiet);
        if (preceding.longest < (buffered ? 6 : 3) || preceding.peak < .70f) return 0;
        const int tailMs = static_cast<int>(tailSamples * 1000 / 16000);
        const int pauseMs = trailingQuiet * tailMs / count;
        // A completed energy valley already supplies independent evidence.
        if (holdBack) return pauseMs >= 240 ? pauseMs : 0;
        const int minPauseMs = buffered ? 560 : (window.size() >= 64000 ? 300 : 360);
        if (pauseMs < minPauseMs) return 0;
        // A confidence drop in a continuous soundtrack is not a boundary.
        // Require a separate energy dip near the estimated end of speech.
        const auto boundary = static_cast<int64_t>(window.size()) - pauseMs * 16;
        if (buffered && tvspeech::localPauseMs(window.data(), window.size(), boundary, noiseFloor) < 60)
            return 0;
        return pauseMs;
    }

    int phraseBoundaryPause(std::string_view text, std::string_view following,
                            int64_t boundary, int64_t onset, bool draft) const {
        const auto leftStart = text.find_first_not_of(" \r\n\t");
        const auto last = text.find_last_not_of(" \r\n\t");
        const auto first = following.find_first_not_of(" \r\n\t");
        if (last == std::string_view::npos || first == std::string_view::npos) return 0;
        text = text.substr(leftStart, last - leftStart + 1);
        const auto right = following.substr(first);
        const bool noSpaces = lang == "ja" || lang == "zh";
        if (!noSpaces && first == 0) return 0;
        if (right.find_first_of(".,?!;:") == 0) return 0;
        for (auto mark : speech_vocab::kCjkPunctMarks) {
            if (right.substr(0, 3) == mark) return 0;
        }
        const auto numberEnd = text.find_last_not_of(".,:");
        if (numberEnd != std::string_view::npos && text[numberEnd] >= '0' && text[numberEnd] <= '9' &&
            right.front() >= '0' && right.front() <= '9') return 0;

        const auto word = wordEdge(text, false);
        for (auto abbreviation : {"Mr.", "Mrs.", "Ms.", "Dr.", "Prof.", "St.", "Sr.", "Sra.", "Dra.", "Ud.", "Uds.",
                                  "e.g.", "i.e.", "vs.", "No.", "z.B.", "d.h.", "bzw.", "ca.", "Nr.", "Mio.", "Mrd.",
                                  "M.", "Mme.", "Mlle.", "Ste.", "etc.", "av.", "Sig.", "Sig.ra", "Dott.", "Ing.", "Avv."}) {
            if (word == abbreviation) return 0;
        }
        if (word.size() == 2 && word[1] == '.' &&
            ((word[0] >= 'a' && word[0] <= 'z') || (word[0] >= 'A' && word[0] <= 'Z'))) return 0;

        const int pauseMs = tvspeech::localPauseMs(window.data(), window.size(), boundary, noiseFloor);
        if (semanticBoundaries && pauseMs > 0 &&
            tvspeech::semantic::needsContinuation(lang, text, right, pauseMs)) return 0;
        // Draft commits are irreversible. A stable guess and a comma are insufficient.
        for (auto mark : speech_vocab::kTerminalMarks) {
            if (endsWith(text, mark)) return pauseMs >= (draft ? 240 : 180) ? pauseMs : 0;
        }
        // An isolated discourse marker such as "However," should stay with
        // the sentence. Hard silence and speaker changes have their own paths.
        if ((!noSpaces && text.find_first_of(" \r\n\t") == std::string_view::npos) ||
            boundary - onset < 25600) return 0;
        if (pauseMs >= (draft ? 700 : 560)) return pauseMs;
        if (draft || pauseMs < 320) return 0;
        if (endsWith(text, ",")) {
            return trailingConnector(text.substr(0, text.size() - 1)) ? 0 : pauseMs;
        }
        for (auto comma : speech_vocab::kCjkCommaMarks) {
            if (endsWith(text, comma)) {
                return trailingConnector(text.substr(0, text.size() - comma.size())) ? 0 : pauseMs;
            }
        }
        return pauseMs >= 400 && unpunctuatedBoundary(text, right) ? pauseMs : 0;
    }

    static bool isLikelyHallucination(std::string_view raw, bool checkCommonPhrases) {
        const auto start = raw.find_first_not_of(" \t\r\n");
        if (start == std::string_view::npos) return true;
        raw = raw.substr(start, raw.find_last_not_of(" \t\r\n") - start + 1);
        // Structural artifacts have no place in a cue even if the decoder
        // is confident. A credit must start the line, not occur in dialogue.
        const auto lower = toLowerAscii(raw);
        for (const auto marker : speech_vocab::kNonDialogueMarkers)
            if (lower.find(marker) != std::string::npos) return true;
        for (const auto prefix : speech_vocab::kCreditPrefixes)
            if (lower.substr(0, prefix.size()) == prefix) return true;
        const auto last = raw.find_last_not_of(" .?!,:;-");
        if (last == std::string_view::npos) return true;
        const auto body = raw.substr(0, last + 1);
        for (const auto &pair : speech_vocab::kStageBrackets) {
            if (body.substr(0, pair[0].size()) == pair[0] && endsWith(body, pair[1])) return true;
        }
        std::string s;
        s.reserve(raw.size());
        for (unsigned char c : raw) {
            if (c == ' ' || c == '\t' || c == '\r' || c == '\n' ||
                c == '.' || c == ',' || c == '!' || c == '?' ||
                c == '-' || c == '_' || c == '~' || c == '*' ||
                c == '[' || c == ']' || c == '(' || c == ')') continue;
            s.push_back(static_cast<char>(c >= 'A' && c <= 'Z' ? c + 32 : c));
        }
        // Strip common CJK punctuation & music notes.
        auto stripAll = [&](std::string_view token) {
            size_t pos = 0;
            while ((pos = s.find(token, pos)) != std::string::npos) s.erase(pos, token.size());
        };
        for (const char *punct : speech_vocab::kStripSymbols) {
            stripAll(punct);
        }
        if (s.empty() || s.find_first_not_of(" \t\r\n:;|/\\<>~^=*+_{}#%$&@'\"") == std::string::npos)
            return true;
        // Four or more copies of a short normalized expression also form
        // loops below Whisper's normal multiword repetition threshold.
        // Preserve numbers (e.g. a score or phone number) and natural pairs.
        if (s.size() >= 8 && s.find_first_not_of("0123456789") != std::string::npos) {
            const auto period = (s + s).find(s, 1);
            if (period <= s.size() / 4) return true;
        }
        for (std::string_view phrase : speech_vocab::kHallucinations) {
            std::string_view remaining(s);
            while (!phrase.empty() && remaining.substr(0, phrase.size()) == phrase)
                remaining.remove_prefix(phrase.size());
            // A single sign-off can be actual dialogue. Repeated generic
            // credits and sign-offs are unreliable even with a strong VAD.
            if (remaining.empty()) return checkCommonPhrases || s.size() > phrase.size();
        }
        return false;
    }

    bool reliableVoice() const {
        return !weakSpeech && !activity.lowContrast && lastVadPeak >= .80f && lastVadRun >= 8;
    }

    bool needsTextConfirmation() const {
        return weakSpeech || activity.lowContrast ||
            (lastGateDecision == tvspeech::AcousticGate::Decision::PassUncertain && !reliableVoice());
    }

    // A second veto based on the same low Silero scores would undo the
    // fallback. Use independent Whisper evidence and actual audio duration.
    bool credibleProbe(std::string_view phrase, std::string_view language,
                       float noSpeech, float confidence, bool supported = false) const {
        if (isLikelyHallucination(phrase, true) ||
            ((!timedPhrases || (!committedEnd && !carriedThrough)) &&
             tvspeech::exceedsAudioDuration(phrase, language, activity.activeMs))) return false;
        if (supported) return noSpeech <= .80f && confidence >= .42f;
        return activity.stationary ? noSpeech <= .25f && confidence >= .60f :
            noSpeech <= .35f && confidence >= .48f;
    }

    // The first word's alignment can be inside a syllable. Prefer the
    // original acoustic edge when sustained voice confirms it. A retained
    // pad at the start of a reframed window is not itself a speech onset.
    // Inside a phrase or after published overlap, keep word alignment.
    int64_t phraseOnset(int64_t edge, int64_t end, int64_t token, bool opening) const {
        const auto aligned = std::max(edge, token - 480);
        const auto fallback = aligned < end - 1600 ? aligned : edge;
        if (!opening || committedEnd || carriedThrough || weakSpeech || !strongRawTrack())
            return fallback;
        const auto activity = std::find_if(lastVadProbs.begin(), lastVadProbs.end(),
            [](float p) { return p >= .25f; });
        if (activity == lastVadProbs.end()) return fallback;
        const int64_t voice = (activity - lastVadProbs.begin()) * 512;
        constexpr int64_t agreement = 5120; // Same opening tolerance as draft validation.
        const auto refined = tvspeech::confirmedOnset(window, lastVadProbs, edge, end);
        if (refined > edge && (token < 0 || std::abs(token - refined) <= agreement)) return refined;
        const auto onset = edge > 0 && std::abs(voice - edge) <= agreement
            ? edge : std::max(edge, voice);
        if (onset >= end - 1600) return fallback;
        if (token >= 0 && std::abs(token - onset) > agreement) {
            // A long first word can align late. Only extend the tolerance
            // across an unbroken, independently voiced opening.
            if (token < onset || token - onset > 2 * agreement || token <= voice ||
                static_cast<size_t>(token / 512) >= lastVadProbs.size()) return fallback;
            const auto stop = lastVadProbs.begin() + token / 512;
            if (stop - activity < 8 ||
                std::any_of(activity, stop, [](float p) { return p < .25f; })) return fallback;
        }
        return onset;
    }

    // Keep the full PCM window for later passes. The confirmed prefix owns
    // its original interval, and only the uncommitted suffix can be emitted.
    bool commitPhrase(bool final, bool windowLimit, const std::vector<int> &recognizedSegments,
                      size_t recognizedBytes, int64_t *result, bool verifyText) {
        deferredTailSample = -1;
        std::vector<WordToken> tokens;
        std::string hypothesis;
        hypothesis.reserve(recognizedBytes);
        for (int seg : recognizedSegments) {
            const int count = whisper_full_n_tokens(ctx, seg);
            for (int i = 0; i < count; ++i) {
                const auto token = whisper_full_get_token_data(ctx, seg, i);
                if (token.id < 0 || token.id >= whisper_token_eot(ctx)) continue;
                const char *piece = whisper_token_to_str(ctx, token.id);
                if (!piece) continue;
                const std::string_view part = piece;
                if (part.size() > recognizedBytes - hypothesis.size()) break;
                if (part.empty()) continue;
                hypothesis += part;
                tokens.push_back({hypothesis.size(), token.t_dtw * 160});
            }
        }
        const int64_t audioEnd = output - start - quiet * 320;
        const int64_t onset = committedEnd ? committedEnd : std::max(firstVoice - start, carriedThrough);
        // A draft with an unaccounted opening may have missed its first word.
        // Keep it private until the final pass can hear the complete phrase.
        if (!final && !committedEnd && !tokens.empty() &&
            (tokens.front().start < 0 || tokens.front().start > onset + 5120)) {
            comparableDraft = false;
            return false;
        }
        // Whisper may encode an unchanged word with a different set of
        // tokens. Compare the text and use token boundaries only for timing.
        const auto matching = std::mismatch(hypothesis.begin(), hypothesis.end(), previousText.begin(), previousText.end());
        const auto common = static_cast<size_t>(matching.first - hypothesis.begin());
        auto first = committedBytes;
        if (!committedEnd && carriedThrough > 0) {
            first = 0;
            for (const auto &token : tokens) {
                // Never advance past tokens when DTW alignment is unavailable (start < 0),
                // otherwise an entire valid utterance is silently discarded.
                if (token.start < 0 || token.start + 1600 >= carriedThrough) break;
                first = token.endByte;
            }
            if (first >= hypothesis.size()) first = 0;
            while (first < hypothesis.size() && (static_cast<unsigned char>(hypothesis[first]) & 0xc0) == 0x80)
                ++first;
        } else if (committedEnd && common < committedBytes) {
            // A final pass can revise the prefix. Recover the remaining text
            // by its audio interval, keeping already published text immutable.
            if (!final) {
                comparableDraft = false;
                return false;
            }
            first = 0;
            for (const auto &token : tokens) {
                if (token.start < 0 || token.start + 1600 >= committedEnd) break;
                first = token.endByte;
            }
            while (first < hypothesis.size() && (static_cast<unsigned char>(hypothesis[first]) & 0xc0) == 0x80)
                ++first;
        }
        // Compare unpublished text and audio over the same time interval.
        if (final && (committedEnd || carriedThrough)) {
            if (first >= hypothesis.size()) return false;
            const auto suffix = std::string_view(hypothesis).substr(first);
            if (verifyText ? tvspeech::exceedsAudioDuration(suffix, lang, activity.activeMs) :
                    tvspeech::sparseSentence(suffix, lang, lastVadProbs,
                        firstUnpublishedVadFrame(static_cast<int>(lastVadProbs.size())))) return false;
        }
        size_t last = final ? hypothesis.size() : first;
        int64_t end = audioEnd;
        int draftPauseMs = 0;
        if (!final && comparableDraft) {
            const std::string_view agreed(hypothesis.data(), common);
            size_t prior = 0;
            for (size_t i = 0; i + 1 < tokens.size(); ++i) {
                const auto split = tokens[i].endByte;
                if (split >= common) break;
                if (split <= first || (static_cast<unsigned char>(hypothesis[split]) & 0xc0) == 0x80) continue;
                while (prior + 1 < previous.size() && previous[prior].endByte < split) ++prior;
                if (prior + 1 >= previous.size() || previous[prior].endByte != split) continue;
                const auto boundary = tokens[i + 1].start;
                if (boundary < onset + 14400 || boundary > audioEnd - 4000 ||
                    previous[prior + 1].start < 0 || std::abs(boundary - previous[prior + 1].start) > 4800)
                    continue;
                const int pauseMs = phraseBoundaryPause(
                    agreed.substr(first, split - first), agreed.substr(split), boundary, onset, true);
                if (pauseMs > 0) {
                    draftPauseMs = pauseMs;
                    last = split;
                    end = boundary;
                    break;
                }
            }
        }
        auto buildCue = [&](size_t segFirst, size_t segLast, int64_t segOnset, int64_t segEnd, bool stripLeadingMarks, const char *splitReason, int pauseMs, uint64_t speakerId) -> std::pair<bool, QueuedCue> {
            QueuedCue q{};
            q.grade = lastScore.grade;
            q.language = lang;
            if (segLast <= segFirst || segEnd <= segOnset) return {false, q};
            std::string phrase = previousText.substr(segFirst, segLast - segFirst);
            size_t contentFirst = segFirst;
            if (stripLeadingMarks) {
                std::string_view body = phrase;
                for (;;) {
                    const auto firstText = body.find_first_not_of(" \r\n\t.,?!;:");
                    if (firstText == std::string_view::npos) return {false, q};
                    body.remove_prefix(firstText);
                    const auto mark = body.substr(0, 3);
                    bool isCjkMark = false;
                    for (auto p : speech_vocab::kCjkPunctMarks) {
                        if (mark == p) { isCjkMark = true; break; }
                    }
                    if (!isCjkMark) break;
                    body.remove_prefix(3);
                }
                if (body.data() != phrase.data()) {
                    const size_t stripped = static_cast<size_t>(body.data() - phrase.data());
                    contentFirst += stripped;
                    phrase.erase(0, stripped);
                }
            }
            if (phrase.size() > 4096 || isLikelyHallucination(phrase, verifyText))
                return {false, q};
            int64_t firstTokenStart = -1;
            size_t tokStartByte = 0;
            for (const auto &tok : previous) {
                const size_t tokEnd = tok.endByte;
                if (tokEnd > contentFirst && tokStartByte < segLast && tok.start >= 0) {
                    const size_t overlapStart = std::max(tokStartByte, contentFirst);
                    const size_t overlapEnd = std::min(tokEnd, segLast);
                    const std::string_view piece(previousText.data() + overlapStart, overlapEnd - overlapStart);
                    if (piece.find_first_not_of(" \r\n\t.,?!;:\"'()[]{}") != std::string_view::npos) {
                        if (firstTokenStart < 0) firstTokenStart = tok.start;
                    }
                }
                tokStartByte = tokEnd;
            }
            const auto phraseStart = phraseOnset(segOnset, segEnd, firstTokenStart,
                                                  segFirst == 0 && segOnset == onset);
            q.text = std::move(phrase);
            q.startUs = origin + (start + phraseStart) * 1000000 / 16000;
            q.onsetUs = q.startUs;
            q.onsetSample = phraseStart;
            q.endSample = segEnd;
            // A token start does not measure when its final syllable ends.
            // Keep the acoustic end already selected for this audio chunk.
            q.endUs = origin + (start + segEnd) * 1000000 / 16000;
            q.rev = 1;
            q.isFinal = 1;
            q.splitReason = splitReason;
            q.pauseMs = pauseMs;
            q.speakerId = speakerId;
            return {true, std::move(q)};
        };

        previous = std::move(tokens);
        previousText = std::move(hypothesis);
        comparableDraft = !final && !previous.empty();

        if (!final) {
            auto [ok, q] = buildCue(first, last, onset, end, committedEnd != 0 || carriedThrough != 0, "draft_pause", draftPauseMs, 0);
            if (!ok) return false;
            text = std::move(q.text);
            result[0] = q.startUs;
            lastOnset = q.onsetUs;
            result[1] = q.endUs;
            result[2] = q.rev;
            result[3] = q.isFinal;
            lastSplitReason = q.splitReason;
            lastPauseMs = q.pauseMs;
            lastSpeakerId = q.speakerId;
            committedBytes = last;
            committedEnd = end;
            return true;
        }

        // Final pass:
        // Stage 1: Establish hard audio boundaries (>= 1000 ms non-speech) from Silero VAD
        // probabilities when available, or adaptive energy fallback otherwise. These boundaries
        // are never overridden by missing punctuation or short utterances (e.g. "是", "对", "はい").
        std::vector<tvspeech::TimedToken> timedTokens;
        timedTokens.reserve(previous.size());
        for (const auto &tok : previous) {
            timedTokens.push_back({tok.endByte, tok.start});
        }
        std::vector<tvspeech::HardSilenceGap> hardGaps;
        if (!weakSpeech && !lastVadProbs.empty()) {
            hardGaps = corroborateHardPauses
                ? tvspeech::detectCorroboratedHardSilences(window.data(), window.size(), noiseFloor, lastVadProbs)
                : tvspeech::detectHardSilencesFromVad(lastVadProbs.data(),
                    static_cast<int>(lastVadProbs.size()), window.size(), 1000);
        } else {
            hardGaps = tvspeech::detectHardSilencesFromEnergy(
                window.data(), window.size(), noiseFloor, 1000);
        }

        struct AudioChunk {
            size_t firstByte;
            size_t lastByte;
            int64_t onsetSample;
            int64_t endSample;
            const char *endReason;
            int endPauseMs;
            uint64_t speakerId;
        };
        std::vector<AudioChunk> hardChunks;
        size_t chunkFirst = first;
        int64_t chunkOnset = onset;
        const std::string_view fullView(previousText);
        for (const auto &gap : hardGaps) {
            if (gap.endSample <= chunkOnset + 1600 || gap.startSample >= audioEnd - 1600) continue;
            tvspeech::SplitBoundary split{};
            if (tvspeech::alignTokensToHardGap(timedTokens, fullView, chunkFirst, previousText.size(), chunkOnset, gap, split)) {
                hardChunks.push_back({chunkFirst, split.splitByte, chunkOnset, split.leftEndSample, split.reason, split.pauseMs, 0});
                chunkFirst = split.splitByte;
                chunkOnset = split.rightOnsetSample;
            }
        }
        hardChunks.push_back({chunkFirst, previousText.size(), chunkOnset, audioEnd,
                              windowLimit ? "window_limit" : "end_pause", quiet * 20, 0});

        // Stage 2: Detect high-confidence zero-pause speaker changes inside longer continuous chunks.
        // Low-confidence / single-speaker chunks keep speakerId = 0 (unknown / None in Rust).
        std::vector<AudioChunk> speakerChunks;
        speakerChunks.reserve(hardChunks.size());
        for (const auto &chunk : hardChunks) {
            if (chunk.endSample - chunk.onsetSample < 25600) { // < 1.6 s
                speakerChunks.push_back(chunk);
                continue;
            }
            const auto changes = tvspeech::detectSpeakerChanges(
                window.data(), window.size(), chunk.onsetSample, chunk.endSample, noiseFloor);
            if (changes.empty()) {
                speakerChunks.push_back(chunk);
                continue;
            }
            size_t subFirst = chunk.firstByte;
            int64_t subOnset = chunk.onsetSample;
            uint64_t activeSpeaker = 0;
            bool didSplitSpeaker = false;
            for (const auto &change : changes) {
                tvspeech::SplitBoundary split{};
                if (tvspeech::alignTokensToSpeakerChange(
                        timedTokens, fullView, subFirst, chunk.lastByte, subOnset, chunk.endSample, change, split)) {
                    if (activeSpeaker == 0) activeSpeaker = nextSpeakerId++;
                    speakerChunks.push_back({subFirst, split.splitByte, subOnset, split.leftEndSample,
                                             split.reason, 0, activeSpeaker});
                    subFirst = split.splitByte;
                    subOnset = split.rightOnsetSample;
                    activeSpeaker = nextSpeakerId++;
                    didSplitSpeaker = true;
                }
            }
            speakerChunks.push_back({subFirst, chunk.lastByte, subOnset, chunk.endSample,
                                     chunk.endReason, chunk.endPauseMs,
                                     didSplitSpeaker ? activeSpeaker : chunk.speakerId});
        }

        // Stage 3: Within each audio/speaker chunk, apply the existing short-pause + multilingual
        // semantic boundary rules so brief breaths are not split while normal clauses still separate.
        std::vector<QueuedCue> queuedCues;
        for (const auto &chunk : speakerChunks) {
            size_t segFirst = chunk.firstByte;
            int64_t segOnset = chunk.onsetSample;
            for (size_t i = 0; i + 1 < previous.size(); ++i) {
                const auto split = previous[i].endByte;
                if (split <= segFirst || split >= chunk.lastByte ||
                    (static_cast<unsigned char>(previousText[split]) & 0xc0) == 0x80) continue;
                const auto boundary = previous[i + 1].start;
                if (boundary < segOnset + 14400 || boundary > chunk.endSample - 6400) continue;
                const int pauseMs = phraseBoundaryPause(fullView.substr(segFirst, split - segFirst),
                    fullView.substr(split, chunk.lastByte - split), boundary, segOnset, false);
                if (pauseMs > 0) {
                    auto [ok, q] = buildCue(segFirst, split, segOnset, boundary, committedEnd != 0 || carriedThrough != 0 || !queuedCues.empty(),
                                            "pause_semantic", pauseMs, chunk.speakerId);
                    if (!ok) continue;
                    queuedCues.push_back(std::move(q));
                    segFirst = split;
                    segOnset = boundary;
                }
            }
            auto [tailOk, tailQ] = buildCue(segFirst, chunk.lastByte, segOnset, chunk.endSample, committedEnd != 0 || carriedThrough != 0 || !queuedCues.empty(), chunk.endReason, chunk.endPauseMs, chunk.speakerId);
            if (tailOk) queuedCues.push_back(std::move(tailQ));
        }
        // On a window_limit cut, if we already have at least one complete clause before
        // the trailing fragment and the tail is a short unfinished clause, defer it to
        // the next window so SOV languages (e.g. Japanese) are not translated mid-sentence.
        if (windowLimit && queuedCues.size() >= 2) {
            const auto &tail = queuedCues.back();
            const int64_t tailDur = tail.endSample - tail.onsetSample;
            if (tailDur > 0 && tailDur < 40000 && !hasTerminalEnding(tail.text) &&
                tail.onsetSample > 0 && static_cast<size_t>(tail.onsetSample) < window.size()) {
                deferredTailSample = tail.onsetSample;
                queuedCues.pop_back();
            }
        }
        if (queuedCues.empty()) return false;

        auto &firstCue = queuedCues.front();
        cueGrade = firstCue.grade;
        text = std::move(firstCue.text);
        result[0] = firstCue.startUs;
        lastOnset = firstCue.onsetUs;
        result[1] = firstCue.endUs;
        result[2] = firstCue.rev;
        result[3] = firstCue.isFinal;
        lastSplitReason = firstCue.splitReason;
        lastPauseMs = firstCue.pauseMs;
        lastSpeakerId = firstCue.speakerId;
        // The number of phrases is bounded by this decode's token limit.
        // Drain them before another timed window can commit.
        for (size_t i = 1; i < queuedCues.size(); ++i)
            readyQueue.push_back(std::move(queuedCues[i]));
        committedBytes = previousText.size();
        committedEnd = audioEnd;
        return true;
    }

    // The energy gate counts active 20 ms blocks, not the duration of a
    // word. Consider a quiet, isolated reply only at its normal endpoint.
    // Never wait for more audio or retry a decode to qualify a reply.
    bool shortReplyCandidate(bool final) const {
        // Never establish a session's language from such a short fragment.
        return final && timedPhrases && lang != "auto" && voiced >= 6 && voiced < 12 &&
            quiet >= timedEndQuietBlocks && window.size() <= 2400 * 16 &&
            !carriedThrough && !committedEnd && suspendedPhrase.text.empty() &&
            backlogUs < 600000 && output >= nextShortProbe;
    }

    static bool plausibleShortReply(std::string_view phrase, float noSpeech, float confidence) {
        if (!(noSpeech <= .35f && confidence >= .55f)) return false;
        // A brief reply cannot support a full sentence. Apply the known
        // non-speech phrase filter even to confident short-window guesses.
        const auto characters = std::count_if(phrase.begin(), phrase.end(), [](unsigned char c) {
            return c > ' ' && (c & 0xc0) != 0x80;
        });
        return characters <= 12 && !isLikelyHallucination(phrase, true);
    }

    enum class WindowCheck { Unchecked, Speech, Rejected };

    bool shouldDecode(bool final, WindowCheck check = WindowCheck::Unchecked) {
        gateReason = nullptr;
        const auto plan = workPlan();
        schedule = plan.name();
        if (timing) {
            timing->window_start_us = origin + start * 1000000 / 16000;
            timing->trigger_us = origin + output * 1000000 / 16000;
            timing->final = final;
            timing->quiet_ms = quiet * 20;
            timing->voiced_ms = voiced * 20;
            if (check == WindowCheck::Unchecked) {
                timing->vad_frames = timing->vad_run_frames = 0;
                timing->vad_peak_milli = -1;
            }
            timing->asr_no_speech_milli = timing->asr_confidence_milli = -1;
            timing->asr_reason = "not_run";
        }
        const bool shortReply = voiced < 12;
        if (shortReply) {
            if (!vad || !shortReplyCandidate(final)) {
                if (timing) timing->vad_reason =
                    voiced < 6 || !timedPhrases || !final ? "insufficient_voice" :
                    lang == "auto" ? "short_unknown_language" :
                    !vad ? "short_no_vad" :
                    backlogUs >= 600000 ? "short_no_budget" :
                    output < nextShortProbe ? "short_cooldown" : "short_not_isolated";
                return false;
            }
        }
        const bool candidate = check == WindowCheck::Speech ||
            (check == WindowCheck::Unchecked && speechInWindow(shortReply, final));
        if (!candidate) {
            lastGateDecision = tvspeech::AcousticGate::Decision::RejectSilence;
            comparableDraft = false;
            return false;
        }
        if (shortReply) {
            // An impact rejected by Silero must not silence the next reply.
            nextShortProbe = output + (plan.spare() ? 8000 : 48000);
            lastGateDecision = tvspeech::AcousticGate::Decision::PassClean;
            gateReason = "short_speech";
            return true;
        }
        const size_t first = timedPhrases ? std::max<int64_t>(0, std::max(carriedThrough, committedEnd)) : 0;
        const int64_t nowUs = origin + output * 1000000 / 16000;
        const auto before = std::chrono::steady_clock::now();
        const auto gate = acousticGate.decide(window, first, lastVadPeak,
            !weakSpeech && lastVadPeak >= 0, activity.lowContrast || activity.stationary,
            final, nowUs, plan);
        if (gate.reviewed) reviewUs += std::chrono::duration_cast<std::chrono::microseconds>(
            std::chrono::steady_clock::now() - before).count();
        lastGateDecision = gate.decision;
        environmentalNoise = gate.environmentalNoise(activity.lowContrast, activity.activeMs);
        gateReason = gate.reason;
        using Decision = tvspeech::AcousticGate::Decision;
        // A fixed tone can produce very confident invented text. Look for
        // relative spectral movement so a louder hum cannot hide dialogue.
        const bool fixedTone = gate.decision == Decision::PassUncertain && activity.stationary &&
            isFixedTone(window, first);
        if (gate.decision == Decision::RejectMusicSfx || gate.decision == Decision::RejectSilence || fixedTone) {
            if (fixedTone) gateReason = "fixed_tone";
            if (timing) ++timing->vad_skipped;
            comparableDraft = false;
            return false;
        }
        if (!final && gate.decision == Decision::PassUncertain) {
            comparableDraft = false;
            return false;
        }
        return true;
    }

    // Original PCM, VAD, timestamps and publication rules remain authoritative.
    // Enhanced speech may improve a first decode, never veto the raw fallback.
    bool strongRawTrack() const { return lastVadPeak >= .80f && lastVadRun >= 8; }
    const float *selectAudio(bool final, std::vector<float> &mixed, int rescueMs = 0) {
        using Decision = tvspeech::AcousticGate::Decision;
        auto raw = [&](const char *why) { enhancement = why; return window.data(); };
        if (!enhancer && !environmentalNoise) return raw("unavailable");
        if (!final || voiced < 12 || !vad || activity.activeMs < 400) return raw("bypass");
        // Skip enhancement on trailing-silence windows with no meaningful VAD speech evidence.
        if (!rescueMs && lastVadPeak < .30f && lastVadRun < 2 && !weakSpeech) return raw("trailing_silence");
        if (lastGateDecision != Decision::PassUncertain && lastGateDecision != Decision::PassOverBgm &&
            !weakSpeech && !activity.lowContrast && !activity.stationary) return raw("clean");
        const auto plan = workPlan();
        int budget = rescueMs ? rescueMs : plan.enhancementMs(prerollMs, static_cast<int>(window.size() / 16),
            backlogUs, recognitionMs, translationMs, reviewUs);
        if (!plan.spare() || !budget) return raw("no_budget");
        if (!rescueMs && strongRawTrack()) return raw("original_first");
        const size_t first = timedPhrases ? std::max<int64_t>(0, std::max(carriedThrough, committedEnd)) : 0;
        if (first + 6400 > window.size()) return raw("bypass");
        const int count = static_cast<int>(window.size() - first);
        bool useDeep = false;
#ifdef TVS_DEEPFILTER
        if (environmentalNoise && output >= deepAfter) {
            const int allowance = rescueMs ? (rescueMs >= 50 + count / 16 * deepCost / 1000 ? rescueMs : 0)
                : plan.deepFilterMs(prerollMs, static_cast<int>(window.size() / 16), count / 16,
                                    backlogUs, recognitionMs, translationMs, reviewUs, deepCost);
            if (allowance && deepFilter.ready()) {
                budget = allowance;
                useDeep = true;
            }
        }
#endif
        if (!useDeep && !enhancer) return raw("unavailable");
        if (!useDeep && output < enhanceAfter) return raw("no_budget");
        using Clock = std::chrono::steady_clock;
        const auto begin = Clock::now();
        const auto deadline = begin + std::chrono::milliseconds(budget);
        std::vector<float> clean;
        enhancementModel = useDeep ? "deepfilternet3" : "gtcrn";
        bool complete;
#ifdef TVS_DEEPFILTER
        if (useDeep)
            complete = deepFilter.enhance(window.data() + first, count, clean, deadline, cancelled);
        else
#endif
            complete = enhancer->enhance(window.data() + first, count, clean, deadline, cancelled);
        // A suppressed rumble can leave much less energy than the original.
        // Require independent voice evidence before using the reduced track.
        double sourceEnergy = 0, cleanEnergy = 0;
        if (complete) {
            for (int i = 0; i < count; ++i) {
                sourceEnergy += window[first + i] * window[first + i];
                cleanEnergy += clean[i] * clean[i];
            }
        }
        const bool usable = complete && cleanEnergy > (useDeep ? .0001 : .01) * sourceEnergy &&
            cleanEnergy < 4 * sourceEnergy;
        // Cross-check with the same Silero model, retaining the raw probabilities
        // saved by speechInWindow for the existing token and pause checks.
        const bool measured = usable && !cancelled.load() && Clock::now() < deadline &&
            whisper_vad_detect_speech(vad.get(), clean.data(), count);
        const auto *scores = measured ? whisper_vad_probs(vad.get()) : nullptr;
        const VoiceEvidence voice(scores, 0, scores ? whisper_vad_n_probs(vad.get()) : 0);
        const auto end = Clock::now();
        const auto costUs = std::chrono::duration_cast<std::chrono::microseconds>(end - begin).count();
        enhancementUs += costUs;
#ifdef TVS_DEEPFILTER
        if (useDeep && complete) {
            const int rate = static_cast<int>(std::min<int64_t>(1000, 16 * costUs / count));
            deepCost = std::clamp((deepCost + 3 * rate) / 4, 30, 1000);
        }
#endif
        if (end >= deadline) {
#ifdef TVS_DEEPFILTER
            if (useDeep) deepAfter = output + 16000 * 8;
            else
#endif
                enhanceAfter = output + 16000 * 8;
            return raw("timeout");
        }
        if (!complete || cancelled.load()) return raw("unavailable");
        if (!usable) return raw("level_mismatch");
        if (!scores) return raw("unavailable");
        if (voice.peak < .65f || voice.longest < 6) return raw("unconfirmed");
        // Do not replace a good original with an enhancement that erased
        // much of its dialogue. Preserve the committed prefix sample for sample.
        if (strongRawTrack() && voice.longest * 3 < lastVadRun) return raw("voice_loss");
        // DeepFilter is primarily a second VAD track. Require a sustained
        // recovery and keep most of the input; do not chain the two models.
        if (useDeep && (voice.peak < .90f || voice.longest < 12)) return raw("unconfirmed");
        recoveredVoice = voice.peak >= .90f && voice.longest >= 12;
        const float weight = useDeep ? .30f : .70f;
        mixed = window;
        for (int i = 0; i < count; ++i)
            mixed[first + i] = std::clamp(weight * clean[i] + (1 - weight) * window[first + i], -1.f, 1.f);
        enhancement = "mixed";
        return mixed.data();
    }

    struct Retry {
        bool alternateContext = false;
        bool beamRescue = false;
        int rescueMs = 0;
    };
    bool recognize(bool final, bool windowLimit, int64_t *result, WindowCheck check = WindowCheck::Unchecked) {
        if (cancelled.load(std::memory_order_relaxed) || (external ? !final : !ctx) ||
            !shouldDecode(final, check)) return false;
        // Reuse the same VAD, event result, media clock and PCM. Only a
        // well-supported voice with a failed first transcript can retry.
        std::vector<float> mixed;
        recoveredVoice = false;
        const auto *input = selectAudio(final, mixed);
        if (external) {
            prepared.assign(input, input + window.size());
            preparedStart = start;
            preparedVoice = firstVoice;
            if (timedPhrases && !committedEnd && !carriedThrough && !weakSpeech && strongRawTrack()) {
                preparedVoice = start + tvspeech::confirmedOnset(window, lastVadProbs,
                    std::max<int64_t>(0, firstVoice - start), window.size());
            }
            preparedVoiced = voiced;
            preparedQuiet = quiet;
            preparedLimit = windowLimit;
            result[0] = origin + start * 1000000 / 16000;
            result[1] = origin + output * 1000000 / 16000;
            result[2] = result[3] = 1;
            lastOnset = origin + std::max(start, preparedVoice) * 1000000 / 16000;
            lastPauseMs = quiet * 20;
            lastSplitReason = windowLimit ? "window_limit" : "end_pause";
            text.clear();
            return true;
        }
        Retry retry;
#ifdef TVS_ANDROID_DECODER
        const bool primary = timedPhrases && final && captionClockUs >= 0 && !pendingPreview.end;
        if (primary) {
            const auto until = tvspeech::PreviewRecovery::deadline(
                origin + std::max(firstVoice, start + carriedThrough) * 1000000 / 16000,
                origin + (output - quiet * 320) * 1000000 / 16000);
            previewDeadline = std::chrono::steady_clock::now() +
                std::chrono::microseconds(until - captionClockUs - 50000 - reviewUs - enhancementUs);
        }
#endif
        const bool emitted = decodeWindow(final, windowLimit, result, false, retry, input);
#ifdef TVS_ANDROID_DECODER
        if (primary) previewDeadline = {};
#endif
        if (emitted) return true;
        if (cancelled.load(std::memory_order_relaxed)) return false;
#ifdef TVS_ANDROID_DECODER
        // Only the window scheduler has a fresh clock after a blocking pass.
        if (timedPhrases && (captionClockUs >= 0 || pendingPreview.end)) return false;
#endif
        // Rescue paths share the same deadline as the first pass. Recheck
        // pressure after inference, including repetition and context retries.
        const auto remaining = workPlan();
        if (remaining.fast || remaining.budget == tvspeech::RecognitionPlan::Budget::Red) return false;
        if (retry.rescueMs) {
            const auto *rescue = selectAudio(final, mixed, retry.rescueMs);
            if (rescue != window.data()) {
                return decodeWindow(final, windowLimit, result, true, retry, rescue);
            }
        }
        if (!retry.alternateContext && !retry.beamRescue) return false;
        return decodeWindow(final, windowLimit, result, true, retry, window.data());
    }

    // The preceding external call failed after the gate accepted its PCM.
    // Decode that same prefix once. Keep the resampler and any right-hand
    // audio already collected in the triggering packet on the live timeline.
    bool retryWindow(int64_t *result) {
        retryPrepared = false;
        if (!ctx || prepared.empty()) return false;
        const auto liveOutput = output;
        const auto liveOrigin = origin;
        auto swapPrefix = [&] {
            window.swap(prepared);
            std::swap(start, preparedStart);
            std::swap(firstVoice, preparedVoice);
            std::swap(voiced, preparedVoiced);
            std::swap(quiet, preparedQuiet);
        };
        swapPrefix();
        output = start + static_cast<int64_t>(window.size());
        origin = lastOnset - std::max(start, firstVoice) * 1000000 / 16000;
        if (timing) {
            timing->window_start_us = origin + start * 1000000 / 16000;
            timing->trigger_us = origin + output * 1000000 / 16000;
            timing->final = 1;
        }
        Retry retry;
        const bool emitted = decodeWindow(true, preparedLimit, result, false, retry, window.data());
        swapPrefix();
        output = liveOutput;
        origin = liveOrigin;
        resetDraft();
        return emitted;
    }

    bool decodeExternalWindow(const float *pcm, int samples, int64_t startUs,
                              int64_t onsetUs, int pauseMs, bool windowLimit,
                              int64_t *result) {
        if (!ctx || !pcm || samples <= 0) return false;
        std::vector<float> savedWindow(pcm, pcm + samples);
        int64_t savedStart = 0;
        const int64_t relOnset = std::max<int64_t>(0, onsetUs - startUs);
        int64_t savedVoice = std::min<int64_t>(samples, relOnset * 16000 / 1000000);
        int savedQuiet = std::max(0, pauseMs / 20);
        int savedVoiced = std::max(12, samples / 320 - savedQuiet);
        const auto liveOutput = output;
        const auto liveOrigin = origin;
        auto swapState = [&] {
            window.swap(savedWindow);
            std::swap(start, savedStart);
            std::swap(firstVoice, savedVoice);
            std::swap(voiced, savedVoiced);
            std::swap(quiet, savedQuiet);
        };
        swapState();
        output = samples;
        origin = startUs;
        if (timing) {
            timing->window_start_us = startUs;
            timing->trigger_us = startUs + static_cast<int64_t>(samples) * 1000000 / 16000;
            timing->final = 1;
        }
        Retry retry;
        const bool emitted = decodeWindow(true, windowLimit, result, false, retry, window.data());
        swapState();
        output = liveOutput;
        origin = liveOrigin;
        resetDraft();
        return emitted;
    }

    bool decodeWindow(bool final, bool windowLimit, int64_t *result, bool recovery, Retry &retry,
                      const float *input) {
        if (cancelled.load(std::memory_order_relaxed)) return false;
        const auto plan = workPlan();
        const bool shortReply = voiced < 12;
        const bool useBeam = recovery && retry.beamRescue;
        auto p = whisper_full_default_params(useBeam ? WHISPER_SAMPLING_BEAM_SEARCH : WHISPER_SAMPLING_GREEDY);
        if (useBeam) p.beam_search.beam_size = 2;
        p.n_threads = workers;
        p.language = lang.c_str();
        p.translate = false;
        // Channel and programme titles are not evidence of spoken words.
        p.no_context = true;
        const bool verifyText = recovery || needsTextConfirmation();
        if (!shortReply && !verifyText && final && timedPhrases && lang == "ja") {
            p.initial_prompt = news.prompt(origin + output * 1000000 / 16000);
        }
        p.no_timestamps = true;
        p.single_segment = true;
        p.print_progress = p.print_timestamps = p.print_realtime = p.print_special = false;
        p.suppress_blank = true;
        p.suppress_nst = true;
        // Keep the decoder's no-speech measurement. Apply the decision once
        // below, where independent voice and alignment evidence is available.
        p.no_speech_thold = 1.f;
        // Never enable multi-step temperature_inc inside whisper_full: up to 6
        // temperature loops with best_of=2 can stall Apple TV for 10-12 s and
        // trigger audio_fast_forward. Use a single bounded recovery pass instead.
        p.temperature = recovery ? 0.2f : 0.f;
        p.temperature_inc = 0.f;
        const bool dense = plan.fast && final && !weakSpeech && window.size() >= 64000;
        const int maxCap = dense ? 80 : 64;
        const int windowBudget = std::clamp(static_cast<int>(window.size() / 1000) + 12, 24, maxCap);
        p.max_tokens = shortReply ? 12 : windowBudget;
        p.abort_callback = [](void *state) {
            const auto *s = static_cast<TVSpeech *>(state);
#ifdef TVS_ANDROID_DECODER
            if (s->previewExpired()) return true;
#endif
            return s->cancelled.load(std::memory_order_relaxed);
        };
        p.abort_callback_user_data = this;
        const int positions = static_cast<int>((window.size() + 319) / 320);
        const int padding = lang == "zh" ? 32 : 6;
        // DTW aligns the entire PCM window, including its trailing silence.
        // Only the unaligned path can omit the quiet tail from its context.
        const int contextPositions = timedPhrases ? positions : positions - quiet;
#ifdef TVS_ANDROID_DECODER
        // Whisper pads the encoder input. No additional PCM or wall-clock
        // wait is needed to preserve a stronger Mandarin end-of-speech cue.
        p.audio_ctx = std::clamp((contextPositions + padding + 15) / 16 * 16, 96, 480);
        // A pause may leave no additional speech. In that case vary the
        // encoder's zero padding, never the timestamps or the actual samples.
        if (pendingPreview.end && output == pendingPreview.end)
            p.audio_ctx = std::min(480, p.audio_ctx + 32);
        if (final && quiet >= 8) p.logits_filter_callback = preferEndpoint;
#else
        // Match encoder context to the active window (256..480 frames = 5.1..9.6 s)
        // on Apple GPU/host: full 1500-frame context (audio_ctx = 0) takes ~4.6 s
        // per decode on Apple TV A15 with Large-v3-Turbo, overflowing the live
        // preview buffer and causing long subtitle blackouts.
        p.audio_ctx = std::clamp((contextPositions + padding + 15) / 16 * 16, 256, 480);
        if (usesCoreMLEncoder(trial)) {
            p.audio_ctx = 0; // The upstream companion encoder expects 3,000 mel frames.
        }
#endif
        // Try a different amount of encoder padding on recovery, never a second
        // identical pass. Alignment is still relative to the same audio.
        const int alternate = p.audio_ctx == 0 ? 0 :
            (p.audio_ctx == 480 ?
                std::clamp((positions + 47) / 16 * 16, 256, 480) : 480);
        const bool canChangeContext = p.audio_ctx != alternate;
        if (recovery && retry.alternateContext && !retry.beamRescue) p.audio_ctx = alternate;
        if (final && timedPhrases && lang != "auto")
            p.logits_filter_callback = preferEndpoint;
        else if (timedPhrases && !shortReply)
            p.logits_filter_callback = guardRepetition;
#if defined(__APPLE__) && !TARGET_OS_SIMULATOR && !defined(TVS_ANDROID_DECODER)
        p.greedy.best_of = (final && !shortReply && timedPhrases && plan.spare() && !recovery && backlogUs < 800000) ? 2 : 1;
#else
        p.greedy.best_of = 1;
#endif
#ifdef TVS_ANDROID_DECODER
        PreviewDecode preview{p.logits_filter_callback == preferEndpoint};
        if (timedPhrases && final && !shortReply && captionClockUs >= 0) {
            p.logits_filter_callback = PreviewDecode::filter;
            p.logits_filter_callback_user_data = &preview;
        }
        const auto started = std::chrono::steady_clock::now();
#else
        const bool measure = timing || budgetDrafts() || (timedPhrases && final);
        const auto started = measure ? std::chrono::steady_clock::now() : std::chrono::steady_clock::time_point{};
#endif
        const auto priorRejection = recovery ? lastScore.rejection : nullptr;
        lastScore = {};
        lastScore.rejection = priorRejection;
        if (timing) timing->asr_confidence_milli = timing->asr_no_speech_milli = -1;
        ++attempts;
        const int status = whisper_full(ctx, p, input, (int)window.size());
        if (cancelled.load(std::memory_order_relaxed)) return false;
#ifdef TVS_ANDROID_DECODER
        // Leave half of the 1.5 s revision interval free for longer phrases.
        // A single fast final is not evidence of spare capacity on small TVs.
        const auto cost = std::chrono::steady_clock::now() - started;
        const auto elapsed = std::chrono::duration_cast<std::chrono::microseconds>(cost).count();
        if (status != 0 || cost >= std::chrono::milliseconds(1500)) interimCapacity = false;
        else if (!shortReply && cores > 4 && final && cost < std::chrono::milliseconds(750)) interimCapacity = true;
#else
        const auto elapsed = measure ? std::chrono::duration_cast<std::chrono::microseconds>(
            std::chrono::steady_clock::now() - started).count() : 0;
        if (!shortReply && budgetDrafts()) {
            inferenceBudgetUs = std::clamp<int64_t>(elapsed, 0, 800000);
        }
#endif
        if (timedPhrases && final && !shortReply && status == 0)
            recognitionCost(static_cast<int>((elapsed + reviewUs + enhancementUs) / 1000));
        if (timing) {
            timing->inference_us += elapsed;
            timing->audio_context = p.audio_ctx;
        }
#ifdef TVS_ANDROID_DECODER
        if (previewExpired()) {
            lastScore.grade = 4;
            lastScore.rejection = pendingPreview.end ? "recovery_timeout" : "preview_timeout";
            if (timing) timing->asr_reason = lastScore.rejection;
            return false;
        }
        if (preview.loop) {
            comparableDraft = false;
            lastScore.grade = 4;
            lastScore.rejection = "variant_repetition";
            if (timing) timing->asr_reason = lastScore.rejection;
            return false;
        }
#endif
        const bool mayRetry = !recovery && attempts == 1 && final && timedPhrases && !shortReply &&
            !committedEnd && !carriedThrough && reliableVoice() && canChangeContext &&
            activity.activeMs >= 800 && status == 0 && plan.canRetry(prerollMs,
                static_cast<int>(window.size() / 16), backlogUs + enhancementUs + reviewUs,
                static_cast<int>(elapsed / 1000), translationMs);
        const int nSegments = status == 0 ? whisper_full_n_segments(ctx) : 0;
        if (status != 0 || nSegments <= 0) {
            lastScore.grade = mayRetry ? 3 : 4;
            lastScore.rejection = status ? "decode_error" : "no_segments";
            retry.alternateContext = mayRetry;
            if (timing) timing->asr_reason = status ? "decode_error" : "no_segments";
            if (timedPhrases) comparableDraft = false;
            return false;
        }
        std::string recognized;
        std::vector<int> accepted;
        const char *detected = lang.c_str();
        if (lang == "auto") {
            const int id = whisper_full_lang_id(ctx);
            detected = id >= 0 ? whisper_lang_str(id) : nullptr;
            if (!detected) {
                if (timing) timing->asr_reason = "language_unknown";
                return false;
            }
        }
        [[maybe_unused]] int totalTokens = 0;
        SpeechSummary passed, rejected;
        int rejectedCount = 0;
        const char *firstReason = nullptr;
        size_t segmentOffset = 0;
        for (int seg = 0; seg < nSegments; ++seg) {
            const float noSpeech = whisper_full_get_segment_no_speech_prob(ctx, seg);
            const char *segText = whisper_full_get_segment_text(ctx, seg);
            TranscriptEvidence evidence;
            auto reject = [&](const char *why, int grade = 4) {
                if (!firstReason) firstReason = why;
                rejected.add(evidence, noSpeech, grade);
                ++rejectedCount;
            };
            if (!std::isfinite(noSpeech) || !segText || !*segText) {
                reject(!segText || !*segText ? "empty_text" : "no_speech");
                continue;
            }
            const int nTok = whisper_full_n_tokens(ctx, seg);
            const int64_t through = timedPhrases ? std::max(committedEnd, carriedThrough) : 0;
            for (int t = 0; t < nTok; ++t) {
                const auto token = whisper_full_get_token_data(ctx, seg, t);
                if (token.id < 0 || token.id >= whisper_token_eot(ctx)) continue;
                const char *part = whisper_token_to_str(ctx, token.id);
                evidence.add(token.p, part ? part : "", timedPhrases ? token.t_dtw * 160 : -1);
            }
            size_t prefix = 0;
            if (timedPhrases && committedBytes > segmentOffset && segmentOffset < previousText.size()) {
                const auto length = std::min(committedBytes - segmentOffset, evidence.bytes.size());
                if (previousText.compare(segmentOffset, length, evidence.bytes, 0, length) == 0)
                    prefix = length;
            }
            segmentOffset += evidence.bytes.size();
            evidence.finish(through, prefix, lastVadProbs, window);
            const float confidence = evidence.geometric();
            const bool overBgm = lastGateDecision == tvspeech::AcousticGate::Decision::PassOverBgm;
            const bool supported = evidence.units.size() >= 2 && evidence.wordMean >= .33f &&
                (evidence.p20 >= .16f || evidence.strongText()) &&
                ((strongRawTrack() && evidence.grounded()) ||
                 ((overBgm || recoveredVoice) && evidence.strongText()));
            // Apply one no-speech decision. A confirmed dialogue mix may
            // tolerate uncertain acoustics but never a failed text check.
            if (!evidence.valid) { reject("invalid_utf8"); continue; }
            if (!evidence.count) { reject("no_new_content"); continue; }
            if (evidence.detached()) { reject("detached_alignment"); continue; }
            size_t repTrimByte = 0;
            if (evidence.repeated(&repTrimByte)) {
                if (repTrimByte > 0 && repTrimByte < evidence.bytes.size()) {
                    std::string trimmed(evidence.bytes, 0, repTrimByte);
                    while (!trimmed.empty() && std::isspace(static_cast<unsigned char>(trimmed.back())))
                        trimmed.pop_back();
                    if (!trimmed.empty()) {
                        passed.add(evidence, noSpeech, 2);
                        recognized += trimmed;
                        accepted.push_back(seg);
                        totalTokens += nTok;
                        continue;
                    }
                }
                const bool rescueRep = !recovery && attempts == 1 && final && timedPhrases && !shortReply &&
                    !committedEnd && nSegments == 1 && strongRawTrack() &&
                    backlogUs < 1500000 && elapsed <= 1200000;
                if (rescueRep) {
                    retry.beamRescue = false;
                    retry.alternateContext = canChangeContext;
                }
                reject("variant_repetition", rescueRep ? 3 : 4);
                continue;
            }
            const bool cleanSpeech = lastGateDecision == tvspeech::AcousticGate::Decision::PassClean &&
                lastVadPeak >= .85f && noSpeech <= .20f;
            if (isLikelyHallucination(segText, !cleanSpeech && (verifyText || confidence < .50f ||
                    noSpeech > .35f || lastVadPeak < .55f))) {
                reject("hallucination");
                continue;
            }
            if (shortReply && !plausibleShortReply(segText, noSpeech, confidence)) {
                reject("short_unconfirmed");
                continue;
            }
            if (!verifyText && noSpeech > (supported && confidence >= .42f ? .80f : .60f)) {
                reject("no_speech");
                continue;
            }
            const bool poor = evidence.unreliable(activity.raisedFloor);
            if (poor || (verifyText && !credibleProbe(segText, detected, noSpeech, confidence, supported))) {
                // Allow clear-speech rescue on continuous windows too (do not block on
                // carriedThrough or confidence < 0.20 when no_speech <= 0.15 proves speech).
                const bool clearVoice = strongRawTrack() && (noSpeech <= .15f || (noSpeech <= .35f && confidence >= .20f));
                const bool rescue = !recovery && attempts == 1 && final && timedPhrases && !shortReply &&
                    !committedEnd && nSegments == 1 && clearVoice;
                if (rescue && input == window.data() && verifyText && enhancer && !enhancementUs && !carriedThrough)
                    retry.rescueMs = plan.rescueMs(prerollMs, static_cast<int>(window.size() / 16),
                        backlogUs, static_cast<int>(elapsed / 1000), translationMs, reviewUs);
                const bool retryHeadroom = backlogUs < 1500000 && elapsed <= 1200000;
                retry.alternateContext = rescue && (mayRetry || (canChangeContext && retryHeadroom)) && !retry.rescueMs;
                retry.beamRescue = rescue && plan.spare() && retryHeadroom && !retry.rescueMs;
                reject(poor ? "low_confidence" : weakSpeech ? "weak_unconfirmed" :
                    activity.lowContrast ? "low_contrast_unconfirmed" : "uncertain_unconfirmed",
                    rescue ? 3 : 4);
                continue;
            }
            const int grade = evidence.contextEligible() && !verifyText &&
                !overBgm && !shortReply && noSpeech <= .20f && !activity.raisedFloor ? 1 : 2;
            passed.add(evidence, noSpeech, grade);
            recognized += segText;
#ifdef TVS_ANDROID_DECODER
            if (timedPhrases && final && captionClockUs >= 0 && nSegments == 1 &&
                recognized == evidence.bytes) {
                const auto throughByte = evidence.stalledSuffix();
                if (throughByte < recognized.size()) {
                    recognized.resize(throughByte);
                    while (!recognized.empty() && (recognized.back() == ',' ||
                        std::isspace(static_cast<unsigned char>(recognized.back())))) recognized.pop_back();
                }
            }
#endif
            accepted.push_back(seg);
            totalTokens += nTok;
        }
        lastScore = (accepted.empty() ? rejected : passed).finish(timing);
        lastScore.accepted_segments = static_cast<int>(accepted.size());
        lastScore.rejected_segments = rejectedCount;
        lastScore.rejection = firstReason ? firstReason : priorRejection;
        if (timing && firstReason) timing->asr_reason = firstReason;
        if (recognized.empty() || recognized.size() > 4096) {
            if (!recognized.empty()) {
                lastScore.grade = 4;
                lastScore.rejection = "oversize";
                if (timing) timing->asr_reason = "oversize";
            }
            if (timedPhrases) comparableDraft = false;
            return false;
        }
        if (final && timedPhrases) {
            if (!verifyText && !committedEnd && !carriedThrough && tvspeech::sparseSentence(recognized, detected, lastVadProbs,
                    firstUnpublishedVadFrame(static_cast<int>(lastVadProbs.size())))) {
                lastScore.grade = 4;
                lastScore.rejection = "sparse_speech";
                if (timing) timing->asr_reason = "sparse_speech";
                comparableDraft = false;
                return false;
            }
            const int64_t active = output - firstVoice - quiet * 320;
            recognized.resize(tvspeech::singleCopyBytes(recognized, detected, active));
        }
        // Keep two genuine repetitions. At the token limit a loop can end
        // mid-copy. Require a substantial third match even in that case.
#ifdef TVS_ANDROID_DECODER
        const bool capped = totalTokens >= p.max_tokens;
#else
        constexpr bool capped = false;
#endif
        // Repeat detection must not truncate new dialogue after a repeated word.
        const std::string_view code = detected;
        const size_t minRepeatBytes = (code == "ja" || code == "zh" || code == "ko") ? 9 : 12;
        for (size_t i = 0; i + 3 * minRepeatBytes <= recognized.size(); ++i) {
            if ((recognized[i] & 0xc0) == 0x80) continue;
            for (size_t n = minRepeatBytes; i + 2*n + minRepeatBytes <= recognized.size(); ++n) {
                const size_t third = std::min(n, recognized.size() - i - 2*n);
                if (third < n && (!capped || 2*third < n)) break;
                if ((recognized[i+n] & 0xc0) == 0x80) continue;
                if (!recognized.compare(i, n, recognized, i+n, n) &&
                    !recognized.compare(i, third, recognized, i+2*n, third)) {
                    const size_t rest = recognized.size() - (i + 2*n + third);
                    if (!verifyText && rest && recognized.compare(i + 2*n, rest, recognized, i + 3*n, rest)) continue;
                    if (verifyText && i < minRepeatBytes) {
                        lastScore.grade = 4;
                        lastScore.rejection = "repetition";
                        if (timing) timing->asr_reason = "repetition";
                        comparableDraft = false;
                        return false;
                    }
                    if (verifyText) lastScore.grade = std::max(lastScore.grade, 2);
                    recognized.resize(i+n);
                    break;
                }
            }
        }
        // Apply the detected language's boundary rules now, but do not lock
        // an automatic session to a language guessed over background sound.
        const bool automatic = lang == "auto";
        const bool provisional = automatic && (!final || lastScore.grade != 1);
        if (lang == "auto") lang = detected;
        if (timedPhrases) {
            const bool emitted = commitPhrase(final, windowLimit, accepted, recognized.size(), result, verifyText);
            if (provisional || (automatic && !emitted)) {
                if (emitted) probeLanguage = lang;
                lang = "auto";
            }
            if (timing) timing->asr_reason = emitted ? "recognized" :
                (final ? "no_new_phrase" : "draft_pending");
            return emitted;
        }
        cueGrade = lastScore.grade;
        text = std::move(recognized);
        result[0] = origin + start * 1000000 / 16000;
        lastOnset = origin + firstVoice * 1000000 / 16000;
        result[1] = origin + (output - quiet * 320) * 1000000 / 16000;
        result[2] = ++revision;
        result[3] = final;
        lastSplitReason = !final ? "partial" : windowLimit ? "window_limit" : "window_end";
        lastPauseMs = quiet * 20;
        lastSpeakerId = 0;
        if (provisional || (automatic && result[1] <= result[0])) {
            if (result[1] > result[0]) probeLanguage = lang;
            lang = "auto";
        }
        if (timing) timing->asr_reason = result[1] > result[0] ? "recognized" : "empty_interval";
        return result[1] > result[0];
    }

    // A quiet boundary near the limit is preferable to cutting through a
    // syllable. With continuous speech carry 600 ms of real audio as context.
    // Never carry the tail across a format change, PTS gap or explicit reset.
    size_t overlapSamples(size_t buffered = 0) const {
        size_t tail = 9600;
        double lowestEnergy = 1e30;
        const auto size = window.size() - buffered;
        const size_t maxLookback = std::min<size_t>(24000, size > 1600 ? size - 1600 : 0);
        for (size_t offset = 1600; offset <= maxLookback; offset += 320) {
            double energy = 0;
            auto block = window.end() - buffered - offset;
            for (int i = 0; i < 1600; ++i) energy += block[i] * block[i];
            if (energy < lowestEnergy) {
                lowestEnergy = energy;
                tail = offset - 800;
            }
        }
        return std::min(tail, size);
    }

    void carryTail(size_t deferredLimit = 48000) {
        if (deferredTailSample >= 0 && static_cast<size_t>(deferredTailSample) < window.size()) {
            const int64_t deferredOnset = start + deferredTailSample;
            const size_t keepFrom = static_cast<size_t>(std::max<int64_t>(0, deferredTailSample - 2560));
            const size_t tail = std::min(deferredLimit, window.size() - keepFrom);
            window.erase(window.begin(), window.end() - tail);
            start = output - tail;
            // This tail was withheld, not published. Keep its original onset and
            // activity through a following pause, otherwise append() trims it as
            // unvoiced pre-roll or time-stamps it at the next word.
            carriedThrough = 0;
            firstVoice = std::max(start, deferredOnset);
            voiced = static_cast<int>(std::max<int64_t>(1, (output - firstVoice) / 320 - quiet));
            deferredTailSample = -1;
            lastTrailingVadSize = 0;
            glitch = revision = 0;
            return;
        }
        deferredTailSample = -1;
        const auto tail = overlapSamples();
        window.erase(window.begin(), window.end() - tail);
        start = output - tail;
        carriedThrough = timedPhrases ? static_cast<int64_t>(tail) : 0;
        lastTrailingVadSize = 0;
        quiet = voiced = glitch = revision = 0;
    }

    // A pure tone satisfies x[n]+x[n-2] = k*x[n-1] across the block.
    // Reject only near-exact fits, not pitched speech or ordinary music.
    bool speechCandidate() {
        auto block = window.data() + window.size() - 320;
        double power = 0, cross = 0, sum = 0;
        for (int i = 1; i < 319; ++i) {
            double y = block[i-1] + block[i+1], x = block[i];
            power += x*x;
            cross += x*y;
            sum += y*y;
        }
        const double avg = power / 318.;
        if (avg < noiseFloor) {
            noiseFloor = noiseFloor * 0.85 + avg * 0.15;
        } else if (avg < noiseFloor * 3.0) {
            noiseFloor = noiseFloor * 0.99 + avg * 0.01;
        }
        noiseFloor = std::clamp(noiseFloor, .004 * .004, .015 * .015);
        pace.observeBlock(avg, noiseFloor, output);
        const double gate = std::max(.0045 * .0045, noiseFloor * 2.5);
        // Keep a continuous weak onset long enough to reach the window
        // check even when the adaptive noise floor rises above it.
        const bool audible = avg > .004 * .004 && sum - cross*cross/power > power * 1e-6;
        nearFloorRun = audible && avg <= gate ? std::min(20, nearFloorRun + 1) : 0;
        return audible && (avg > gate || nearFloorRun == 20);
    }

    // Decode the prefix up to a real breath. Retain the entire second
    // phrase as unpublished PCM. Restore the absolute sample count before
    // the resampler requests its next sample, even if no text was decoded.
    template<class Decode>
    bool finishAtBreath(Decode decode, int64_t resumeAt = 0) {
        const auto end = output;
        const int trailing = quiet;
        std::vector<float> tail(window.begin() + clausePause, window.end());
        window.resize(clausePause);
        output = start + clausePause;
        quiet = clauseQuiet;
        const bool emitted = decode();
        if (timing) timing->trigger_us = origin + end * 1000000 / 16000;
        if (resumeAt && !emitted) {
            // A predicted break is optional. Let the normal full decode
            // handle both sides if the left side was rejected.
            window.insert(window.end(), tail.begin(), tail.end());
            output = end;
            quiet = trailing;
            return false;
        }
        if (emitted) hasCommittedOnce = true;
        const auto skip = std::clamp<int64_t>(resumeAt - clausePause, 0, tail.size());
        start = output + skip;
        output = end;
        window.assign(tail.begin() + skip, tail.end());
        carriedThrough = 0;
        firstVoice = start;
        quiet = trailing;
        voiced = std::max(1, static_cast<int>(window.size() / 320) - trailing);
        deferredTailSample = -1;
        lastTrailingVadSize = 0;
        glitch = revision = 0;
        resetDraft();
        return emitted;
    }

    // In a noisy interview a 1s speech gap may contain loud room tone.
    // Decoding both speakers as one segment can silently lose either side.
    // Split only between sustained runs, keeping a short pad on each side.
    bool recoverAtSilence(int64_t *result, WindowCheck &check) {
        if (!vad || committedEnd || backlogUs >= 2000000) return false;
        // Share the Silero result only with the unchanged full window below.
        // Prefix recognition can replace both PCM and alignment probabilities.
        const bool speech = speechInWindow(false, true);
        if (!lastVadProbs.empty()) check = speech ? WindowCheck::Speech : WindowCheck::Rejected;
        if (!speech || weakSpeech) return false;
        const auto gaps = tvspeech::detectHardSilencesFromVad(
            lastVadProbs.data(), static_cast<int>(lastVadProbs.size()), window.size(), 1000);
        for (const auto &gap : gaps) {
            if (!canReframe(lastVadProbs, carriedThrough, gap)) continue;
            check = WindowCheck::Unchecked;
            const auto savedPause = clausePause;
            const auto savedQuiet = clauseQuiet;
            clausePause = gap.startSample + 5120;
            clauseQuiet = 16;
            if (finishAtBreath([&]{ return recognize(true, false, result); },
                               gap.endSample - 2560)) return true;
            clausePause = savedPause;
            clauseQuiet = savedQuiet;
            break;
        }
        return false;
    }

    static bool canReframe(const std::vector<float> &probabilities, int64_t published,
                           const tvspeech::HardSilenceGap &gap) {
        if (!gap.fromVad || gap.durationMs < 1000 ||
            gap.startSample < published + 16000 || gap.endSample < gap.startSample + 16000 ||
            gap.endSample > static_cast<int64_t>(probabilities.size()) * 512 - 24000) return false;
        int before = 0, after = 0;
        for (size_t i = 0; i < probabilities.size(); ++i) {
            if (!(probabilities[i] >= .5f)) continue;
            const auto at = static_cast<int64_t>(i) * 512;
            if (at >= published && at < gap.startSample) ++before;
            if (at >= gap.endSample) ++after;
        }
        return before >= 25 && after >= 40;
    }

    static bool suspendedAuxiliary(std::string_view text) {
        if (text.size() < 12 || !endsWith(text, "...")) return false;
        text.remove_suffix(3);
        auto last = toLowerAscii(wordEdge(text, false));
        for (auto suffix : {"'d", "'ll", "'ve", "'re", "’d", "’ll", "’ve", "’re"})
            if (endsWith(last, suffix)) return true;
        return false;
    }

#ifdef TVS_ANDROID_DECODER
    // A rejected final is not a commit. Leave the PCM in the serial window
    // until the next packet brings a fresh playback clock. Never re-enqueue
    // packets on the player thread or cross a binding/format discontinuity.
    bool deferPreview(bool paused, size_t buffered = 0) {
        if (!timedPhrases || external || captionClockUs < 0 || pendingPreview.end ||
            attempts != 1 || committedEnd || !readyQueue.empty() || !suspendedPhrase.text.empty() ||
            cancelled.load(std::memory_order_relaxed)) return false;
        // A tentative prefix left known, unexamined speech on the right.
        // Always defer that full-window decision to the next clock sample.
        // Only clear, failed speech may request additional audio for a retry.
        const bool clear = strongRawTrack() && !weakSpeech &&
            lastGateDecision == tvspeech::AcousticGate::Decision::PassClean;
        if (!buffered && (!clear || !lastScore.rejection ||
            !tvspeech::PreviewRecovery::eligible(lastScore.rejection))) return false;

        const size_t overlap = paused ? 0 : overlapSamples(buffered);
        // An energy onset can be a long stretch of room tone. Reframe only
        // the unvoiced lead-in, retaining a pad and the whole voiced interval.
        const auto voice = std::find_if(lastVadProbs.begin(), lastVadProbs.end(),
            [](float p) { return p >= .25f; });
        const int64_t leading = (voice - lastVadProbs.begin()) * 512;
        size_t trim = 0;
        if (clear && voice != lastVadProbs.end() && leading >= 8000 && !carriedThrough &&
            static_cast<size_t>(leading) < window.size() - buffered) {
            trim = (leading - 3200) / 320 * 320;
            window.erase(window.begin(), window.begin() + trim);
            start += trim;
            firstVoice = std::max(firstVoice, start);
            voiced = std::clamp(voiced, 1, std::max(1, static_cast<int>(window.size() / 320) - quiet));
        }
        const auto onset = std::max(firstVoice, start + carriedThrough);
        pendingPreview = tvspeech::PreviewRecovery::plan(output, window.size(),
            origin + onset * 1000000 / 16000, origin + (output - quiet * 320) * 1000000 / 16000,
            previewCostMs(), paused, std::min(overlap, window.size() - buffered), trim, buffered);
        schedule = "preview_held";
        previewFrozen = output;
        resetDraft();
        return true;
    }

    bool resumePreview(int64_t *result) {
        using Action = tvspeech::PreviewRecovery::Action;
        const bool pause = pendingPreview.pause || quiet >= timedEndQuietBlocks;
        // Only real, already ingested voice can extend the usable deadline.
        pendingPreview.deadlineUs = tvspeech::PreviewRecovery::deadline(pendingPreview.onsetUs,
            origin + (output - quiet * 320) * 1000000 / 16000);
        const auto action = pendingPreview.decide(captionClockUs, output, attempts == 0, pause);
        if (action == Action::Wait) return false;
        const auto prefixUntil = action == Action::Release && !pause && output == pendingPreview.end &&
            !carriedThrough ? pendingPreview.prefixDeadline(captionClockUs,
                origin + start * 1000000 / 16000, window.size()) : 0;
        const bool run = (action == Action::Decode || prefixUntil) &&
            window.size() <= maxTimedWindow && !cancelled.load(std::memory_order_relaxed);
        const auto until = prefixUntil ? prefixUntil : pendingPreview.deadlineUs;
        if (run) previewDeadline = std::chrono::steady_clock::now() +
            std::chrono::microseconds(until - captionClockUs - 50000);
        bool emitted = false;
        if (run && prefixUntil) {
            clausePause = tvspeech::PreviewRecovery::liveSamples;
            clauseQuiet = 0;
            const auto prefixEnd = start + clausePause;
            emitted = finishAtBreath([&] { return recognize(true, true, result); }, clausePause);
            if (timing) timing->trigger_us = origin + prefixEnd * 1000000 / 16000;
            if (!emitted) {
                pendingPreview.overlap = std::min<size_t>(pendingPreview.overlap, clausePause);
                pendingPreview.end = prefixEnd;
            }
        } else if (run) {
            emitted = recognize(true, !pause, result);
        }
        previewDeadline = {};
        if (emitted) {
            schedule = prefixUntil ? "preview_prefix" : "preview_recovered";
            hasCommittedOnce = true;
            // A shorter recovery already retained the entire right side.
            if (pause) {
                window.clear();
                start = output;
                carriedThrough = 0;
                deferredTailSample = -1;
                lastTrailingVadSize = 0;
                quiet = voiced = glitch = revision = 0;
            } else if (!prefixUntil) {
                carryTail();
            }
        } else {
            // Keep the original overlap AND all audio collected since the
            // first failure. A failed rescue must not consume the next cue.
            schedule = run ? "preview_rejected" : "preview_expired";
            if (!run && timing) {
                timing->window_start_us = origin + start * 1000000 / 16000;
                timing->trigger_us = origin + output * 1000000 / 16000;
                timing->asr_reason = "recovery_skipped";
                timing->final = 1;
            }
            const auto resume = pendingPreview.end - static_cast<int64_t>(pendingPreview.overlap);
            carriedThrough = std::max<int64_t>(0, start + carriedThrough - resume);
            window.erase(window.begin(), window.begin() + (resume - start));
            start = resume;
            firstVoice = std::max(firstVoice, start + carriedThrough);
            const auto blocks = static_cast<int>((output - pendingPreview.end) / 320);
            quiet = std::min(quiet, blocks);
            voiced = blocks - quiet;
            deferredTailSample = -1;
            lastTrailingVadSize = 0;
            glitch = revision = 0;
        }
        pendingPreview = {};
        resetDraft();
        return emitted;
    }

    // No further model work on the packet that incurred a blocking decode.
    // The resampler still advanced. Feed the unexamined suffix through the
    // scheduler once, after resolving the frozen prefix with the new clock.
    bool beginPreviewPacket(int64_t *result) {
        const auto extra = output - previewFrozen;
        previewFrozen = 0;
        if (extra <= 0) return resumePreview(result);
        std::vector<float> tail(window.end() - extra, window.end());
        window.resize(window.size() - extra);
        output -= extra;
        bool emitted = resumePreview(result);
        for (float sample : tail) {
            if (append(sample, false, !emitted, result)) emitted = true;
        }
        return emitted;
    }
#endif

    bool append(float sample, bool allow_interim, bool outputAvailable, int64_t *result) {
        window.push_back(sample);
        ++output;
#ifdef TVS_ANDROID_DECODER
        if (previewFrozen) return false;
#endif
        if (window.size() % 320) return false;
        if (speechCandidate()) {
            consecutiveQuietBlocks = 0;
            if (!voiced) {
                voiced = std::max(1, nearFloorRun);
                firstVoice = output - voiced * 320;
                quiet = glitch = 0;
            } else if (quiet >= 3 && glitch < 1) {
                // Ignore a single 20 ms noise/music glitch during an ongoing pause.
                ++glitch;
            } else {
                if (quiet >= 8) recentPause = output - 320 * (glitch + 1) - start;
                if (timedPhrases && quiet >= 14) {
                    clausePause = recentPause;
                    clauseQuiet = quiet;
                }
                voiced += glitch + 1;
                quiet = glitch = 0;
            }
        } else {
            if (++consecutiveQuietBlocks == 150) {
                acousticGate.resetScene();
                pace = {};
            }
            glitch = 0;
            ++quiet;
        }
        // The PCM interface returns at most one cue per packet. Leave the
        // remaining audio in the window for the next call after a commit.
        if (!outputAvailable) return false;
#ifdef TVS_ANDROID_DECODER
        if (pendingPreview.end) return resumePreview(result);
        if (timedPhrases && captionClockUs >= 0 && attempts) return false;
#endif
        if (!voiced && nearFloorRun) return false;
        if (!voiced && window.size() >= 3200) {
            // The published overlap is relative to window[0]. A quiet block can
            // discard part or all of it before the next utterance starts.
            const auto dropped = static_cast<int64_t>(window.size() - 2880);
            carriedThrough = std::max<int64_t>(0, carriedThrough - dropped);
            window.erase(window.begin(), window.end() - 2880);
            start = output - window.size();
            quiet = glitch = 0;
            return false;
        }
        // Preserve short greetings through a clause pause, and never split on
        // brief 120-220 ms breaths or plosive closures.
        constexpr int shortPhrase = 60;
        const auto plan = workPlan();
        allow_interim = allow_interim && plan.spare();
        size_t activeWindowLimit = windowLimit();
        bool releaseAtPause = false;
#ifdef TVS_ANDROID_DECODER
        if (timedPhrases && captionClockUs >= 0) {
            const auto leadUs = origin + output * 1000000 / 16000 - captionClockUs;
            const auto schedule = plan.previewSchedule(leadUs, previewCostMs(), interimCapacity,
                                                        recentPause, window.size());
            activeWindowLimit = schedule.windowSamples;
            allow_interim = allow_interim && schedule.allowDraft;
            releaseAtPause = schedule.releaseAtPause;
        }
#endif
        // Prefer a clause pause in the extra context over a mid-word cutoff.
        const bool longClause = longBufferedSpeech();
        int timedPause = longClause ? 34 : timedEndQuietBlocks;
        // A lone subject before a hesitation needs its predicate. Only
        // lengthen the next pause when the previous cue actually ended
        // that way. A longer silence or a fresh session breaks the link.
        const auto nextOnset = std::max(firstVoice, start + carriedThrough);
        const bool continuation = longClause && lang == "en" && hangingSubjectEnd >= 0 &&
            nextOnset >= hangingSubjectEnd && nextOnset - hangingSubjectEnd <= 38400;
        if (continuation && window.size() < 96000) timedPause = 60;
        else timedPause = plan.pauseBlocks(timedPause, window.size());
        if (resumeDeadline) {
            if (quiet == 0) {
                resumeDeadline = 0;
                // Include the first 20 ms, which could have been classified
                // as a glitch while confirming the return to speech.
                resumedAt = std::max<int64_t>(0, output - start - 640);
            }
            else if (output < resumeDeadline && window.size() < activeWindowLimit) return false;
        }
        const int pause = timedPhrases ? timedPause : (voiced < shortPhrase ? 24 : (window.size() >= 64000 ? 12 : 18));
        // A quieter noise bed may still exceed the absolute silence floor.
        // On a new onset, confirm the preceding valley independently with
        // Silero, then preserve the onset as unpublished audio. This stops
        // a louder speaker from disappearing into the previous transcript.
        constexpr size_t onsetPad = 3200;
        if (longClause && vad && !continuation && !quiet && !committedEnd &&
            suspendedPhrase.text.empty() && window.size() >= 48000 && window.size() % 2560 == 0) {
            const int dipMs = tvspeech::localPauseMs(window.data(), window.size(),
                                                      window.size() - 1600, noiseFloor);
            if (dipMs >= 440 && trailingVadPauseMs(true, onsetPad)) {
                clausePause = window.size() - onsetPad;
                clauseQuiet = std::max(0, dipMs / 20 - 10);
                return finishAtBreath([&] { return recognize(true, false, result); });
            }
        }
        int vadPauseMs = 0;
        // A pause inside a short English question often precedes the verb.
        // Keep the energy endpoint, but wait for more audio before consulting
        // the faster trailing VAD in the buffered English path.
        if (longClause && !continuation && window.size() >= 64000 && quiet < 6) {
            vadPauseMs = trailingVadPauseMs(true);
        } else if (timedPhrases && !longClause && plan.spare() && quiet < pause) {
            vadPauseMs = trailingVadPauseMs(false);
        }
        const bool endedOnPause = quiet >= pause || vadPauseMs > 0;
        const bool contextPending = contextEnd > 0;
        const bool contextExpired = contextPending && (captionClockUs < 0 ||
            suspendedPhrase.onsetUs - captionClockUs < contextRetryUs);
        const bool hitWindowLimit = contextPending ? output >= contextEnd || contextExpired
                                                   : releaseAtPause || window.size() >= activeWindowLimit;
        const bool final = endedOnPause || hitWindowLimit;
        bool interim = !timedPhrases && allow_interim && !final && !quiet && window.size() % (workers == 1 ? 51200 : 24000) == 0;
#ifdef TVS_ANDROID_DECODER
        // A stable partial takes two passes. On small TVs a single pass
        // can outlast the interval and starve the final of queued audio.
        if (!interimCapacity) interim = false;
#endif
        const auto position = static_cast<int64_t>(window.size());
        const bool afterPause = recentPause && position >= recentPause + 3840 && position <= recentPause + 11200;
        const bool pauseDraft = afterPause && position >= firstDraftSamples;
        int64_t draftSpacing = 9600;
#ifndef TVS_ANDROID_DECODER
        if (budgetDrafts()) draftSpacing = std::max(draftSpacing, inferenceBudgetUs * 32000 / 1000000);
#endif
        // Only run timed draft inference after an actual pause rather than on a fixed
        // timer, avoiding redundant 300-550ms no-op passes that inflate backlog.
        const bool draft = timedPhrases && !longClause && suspendedPhrase.text.empty() &&
            !final && allow_interim && !quiet && voiced >= 26 &&
            position < 80000 && position - lastDraft >= draftSpacing && pauseDraft;
        if (draft) {
            lastDraft = position;
        }
        // Do not roll behind a published draft or replay an arbitrarily
        // long tail. Shorter delays use the original bounded overlap.
        auto check = WindowCheck::Unchecked;
        if (!contextPending && longClause && (lang == "ja" || lang == "ko") && hitWindowLimit && !endedOnPause &&
            recoverAtSilence(result, check)) return true;
        bool probePrefix = true;
#ifdef TVS_ANDROID_DECODER
        if (timedPhrases && captionClockUs >= 0 && recentPause && !external) {
            probePrefix = tvspeech::PreviewRecovery::canProbePrefix(captionClockUs,
                origin + nextOnset * 1000000 / 16000,
                origin + (start + recentPause) * 1000000 / 16000,
                origin + (output - quiet * 320) * 1000000 / 16000, previewCostMs());
        }
#endif
        if (probePrefix && suspendedPhrase.text.empty() && hitWindowLimit && !endedOnPause &&
            recentPause > committedEnd + 16000 &&
            recentPause >= position - 24000 && recentPause < position - 320) {
            clausePause = recentPause;
            clauseQuiet = 0;
            if (finishAtBreath([&] {
                const bool emitted = recognize(true, true, result);
                if (emitted && std::string_view(lastSplitReason) == "window_limit")
                    lastSplitReason = "window_short_pause";
                return emitted;
            }, clausePause)) return true;
#ifdef TVS_ANDROID_DECODER
            if (deferPreview(false, position - recentPause)) return false;
#endif
        }
        const bool hadCommittedPrefix = committedEnd != 0;
        bool emitted = !contextExpired && !resumeDeadline && (final || interim || draft) &&
            recognize(final, hitWindowLimit && !endedOnPause, result, check);
#ifdef TVS_ANDROID_DECODER
        if (final && !emitted && deferPreview(endedOnPause)) return false;
#endif
        // A contraction cut off at a hesitation (e.g. "they'd...") can
        // reverse the sense of its verb. Keep the PCM for up to another
        // 480 ms. On silence, release the saved cue without a second pass.
        if (final && !suspendedPhrase.text.empty()) {
            if (timing && contextPending)
                timing->asr_reason = emitted ? "window_context_redecoded" : "window_context_fallback";
            if (!emitted && !cancelled.load(std::memory_order_relaxed)) {
                cueGrade = suspendedPhrase.grade;
                text = std::move(suspendedPhrase.text);
                result[0] = suspendedPhrase.startUs;
                lastOnset = suspendedPhrase.onsetUs;
                result[1] = suspendedPhrase.endUs;
                result[2] = suspendedPhrase.rev;
                result[3] = 1;
                lastPauseMs = suspendedPhrase.pauseMs;
                lastSplitReason = suspendedPhrase.splitReason;
                lastSpeakerId = 0;
                if (resumedAt >= 0) {
                    // Only the saved prefix was published. Retry the rest
                    // independently instead of clearing it as completed PCM.
                    deferredTailSample = resumedAt;
                    carryTail(window.size());
                    resetDraft();
                    suspendedPhrase = {};
                    contextEnd = contextRetryUs = 0;
                    resumedAt = -1;
                    hasCommittedOnce = true;
                    return true;
                }
                emitted = true;
            }
            suspendedPhrase = {};
            contextEnd = contextRetryUs = 0;
            resumeDeadline = 0;
            resumedAt = -1;
        } else if (emitted && !external && timedPhrases && !hadCommittedPrefix &&
                   hitWindowLimit && !endedOnPause && !lastSpeakerId && readyQueue.empty() &&
                   std::string_view(lastSplitReason) == "window_limit" &&
                   tvspeech::semantic::needsWindowContinuation(lang, text, lastPauseMs)) {
            constexpr int64_t lookaheadUs = 960000;
            const auto inferenceUs = timing ? timing->inference_us : recognitionMs * int64_t{1000};
            const auto retryUs = tvspeech::semantic::forcedRetryReserve(inferenceUs, recognitionMs, translationMs);
            if (forcedContext && window.size() + lookaheadUs * 16000 / 1000000 <= maxTimedWindow &&
                rightAudioUs >= lookaheadUs && captionClockUs >= 0 &&
                inferenceUs > 0 && lastOnset - captionClockUs >= inferenceUs + retryUs) {
                suspendedPhrase = {text, result[0], result[1], lastOnset, 0, 0, result[2], 1,
                                   lastSplitReason, lastPauseMs, 0, cueGrade, lang};
                resumedAt = window.size();
                contextEnd = output + lookaheadUs * 16000 / 1000000;
                contextRetryUs = retryUs;
                if (timing) timing->asr_reason = "deferred_window_context";
                resetDraft();
                return false;
            }
        } else if (emitted && !hadCommittedPrefix && longClause && endedOnPause && !hitWindowLimit &&
                   plan.spare() && window.size() <= 64000 && readyQueue.empty() &&
                   !lastSpeakerId && ((lang == "en" && suspendedAuxiliary(text)) ||
                       (semanticBoundaries && tvspeech::semantic::needsContinuation(lang, text, {}, lastPauseMs)))) {
            suspendedPhrase.grade = cueGrade;
            suspendedPhrase.text = text;
            suspendedPhrase.startUs = result[0];
            suspendedPhrase.endUs = result[1];
            suspendedPhrase.onsetUs = lastOnset;
            suspendedPhrase.rev = result[2];
            suspendedPhrase.splitReason = lastSplitReason;
            suspendedPhrase.pauseMs = lastPauseMs;
            resumeDeadline = output + 7680;
            if (timing) timing->asr_reason = "deferred_phrase";
            resetDraft();
            return false;
        }
        if (emitted) hasCommittedOnce = true;
        if (final && !endedOnPause && !external) {
            carryTail();
            if (!emitted && !hadCommittedPrefix && lastGateDecision != tvspeech::AcousticGate::Decision::RejectMusicSfx)
                carriedThrough = 0;
        } else if (final) {
            window.clear();
            start = output;
            carriedThrough = 0;
            deferredTailSample = -1;
            lastTrailingVadSize = 0;
            quiet = voiced = glitch = revision = 0;
        }
        if (final) resetDraft();
        return emitted;
    }
};

static TVSpeech *make(whisper_context *ctx, const char *lang) {
    std::unique_ptr<TVSpeech> s(new TVSpeech);
    s->ctx = ctx;
    s->lang = lang;
    s->window.reserve(144000);
    return s.release();
}

static whisper_context_params settings(bool timedPhrases = false, int preset = 0) {
    auto p = whisper_context_default_params();
    p.use_gpu = false;
    p.flash_attn = !timedPhrases;
    p.dtw_token_timestamps = timedPhrases;
    if (timedPhrases) {
        switch (preset) {
            case -1: p.dtw_aheads_preset = WHISPER_AHEADS_TINY; break;
            case 1: p.dtw_aheads_preset = WHISPER_AHEADS_SMALL; break;
            case 2: p.dtw_aheads_preset = WHISPER_AHEADS_LARGE_V3_TURBO; break;
            default: p.dtw_aheads_preset = WHISPER_AHEADS_BASE; break;
        }
    }
    return p;
}

const char *tv_speech_language(const TVSpeech *s) {
    if (!s) return "und";
    return s->lang == "auto" && !s->probeLanguage.empty() ? s->probeLanguage.c_str() : s->lang.c_str();
}

TVSpeech *tv_speech_open_preset(const char *path, const char *language, int timed_phrases, int preset) {
    if (!path || !language) return nullptr;
    auto options = settings(timed_phrases != 0, preset);
#ifndef TVS_ANDROID_DECODER
    const auto trial = speech_trial(preset);
    options.use_gpu = trial == SpeechTrial::Metal || trial == SpeechTrial::Hybrid;
#if defined(__APPLE__) && TARGET_OS_TV && !TARGET_OS_SIMULATOR
    // Use the tvOS Metal backend for Base, Small, and Large-v3-Turbo while
    // retaining the language-specific audio window and DTW alignment.
    if (preset >= 0 && trial == SpeechTrial::Default) options.use_gpu = true;
#endif
#endif
    auto ctx = whisper_init_from_file_with_params(path, options);
    if (!ctx) return nullptr;
    auto *s = make(ctx, language);
    s->timedPhrases = timed_phrases != 0;
#ifndef TVS_ANDROID_DECODER
    s->trial = trial;
    if (trial == SpeechTrial::Silero || trial == SpeechTrial::Default) {
        if (const char *vadPath = std::getenv("IPTV_WHISPER_VAD_FILE")) {
            auto config = whisper_vad_default_context_params();
            config.n_threads = 1;
            config.use_gpu = false;
            s->vad.reset(whisper_vad_init_from_file_with_params(vadPath, config));
        }
    }
#endif
    return s;
}

TVSpeech *tv_speech_open(const char *path, const char *language) {
    return tv_speech_open_preset(path, language, 0, 0);
}
int tv_speech_load_vad_file(TVSpeech *s, const char *path) {
    if (!s || !path || !*path) return 0;
    if (s->vad) return 1;
    auto config = whisper_vad_default_context_params();
    config.n_threads = 1;
    config.use_gpu = false;
    s->vad.reset(whisper_vad_init_from_file_with_params(path, config));
    return s->vad != nullptr ? 1 : 0;
}
int tv_speech_load_gtcrn_file(TVSpeech *s, const char *path) {
    if (!s) return 0;
    s->enhancer = tvspeech::Gtcrn::load(path);
    return s->enhancer ? 1 : 0;
}
int tv_speech_prepare_deep_filter(TVSpeech *s, int wait) {
#ifdef TVS_DEEPFILTER
    return s && s->deepFilter.prepare(wait != 0);
#else
    return 0;
#endif
}
int tv_speech_cue_grade(const TVSpeech *s) { return s ? s->cueGrade : 0; }
TVSpeechScore tv_speech_score(const TVSpeech *s) { return s ? s->lastScore : TVSpeechScore{}; }
const char *tv_speech_enhancement_model(const TVSpeech *s) { return s ? s->enhancementModel : nullptr; }
const char *tv_speech_enhancement(const TVSpeech *s) { return s ? s->enhancement : nullptr; }
int64_t tv_speech_enhancement_us(const TVSpeech *s) { return s ? s->enhancementUs : 0; }

#ifdef __ANDROID__
void tv_speech_attach_audio_assets(TVSpeech *s, AAssetManager *assets) {
    if (!s || !assets) return;
    tv_speech_prepare_deep_filter(s, 0);
    auto open = [&](const char *name) {
        return std::shared_ptr<AAsset>(AAssetManager_open(assets, name, AASSET_MODE_BUFFER),
            [](AAsset *asset) { if (asset) AAsset_close(asset); });
    };
    if (auto gt = open("gtcrn.bin"))
        s->enhancer = tvspeech::Gtcrn::load(AAsset_getBuffer(gt.get()), AAsset_getLength(gt.get()));
#ifdef TVS_YAMNET
    // No Java arrays, decoder locks, or callbacks into the activity during
    // model loading. A channel owns its own worker and its own result.
    auto asset = open("yamnet.onnx");
    if (!asset) return;
    try {
        auto ready = std::async(std::launch::async, [asset] {
            auto model = std::make_unique<tvspeech::Yamnet>();
            if (!model->load(AAsset_getBuffer(asset.get()), AAsset_getLength(asset.get()))) model.reset();
            return model;
        }).share();
        s->acousticGate.classifier = [ready](const float *x, int n, int ms, float *scores) {
            if (ready.wait_for(std::chrono::milliseconds(0)) != std::future_status::ready) return 0;
            try {
                const auto &net = ready.get();
                return net && net->classify(x, n, ms, scores) ? 1 : 0;
            } catch (...) { return 0; }
        };
    } catch (...) { /* Optional classifier. Preserve DSP and ASR. */ }
#endif
}
#elif defined(TVS_YAMNET)
// Synchronous host adapter for deterministic comparisons after model load.
int tv_speech_load_yamnet_file(TVSpeech *s, const char *path) {
    if (!s || !path) return 0;
    std::ifstream file(path, std::ios::binary | std::ios::ate);
    auto size = file.tellg();
    if (!file || size <= 0 || size > 32 * 1024 * 1024) return 0;
    std::vector<char> data(static_cast<size_t>(size));
    auto model = std::make_shared<tvspeech::Yamnet>();
    if (!file.seekg(0).read(data.data(), size) || !model->load(data.data(), data.size())) return 0;
    s->acousticGate.classifier = [model](const float *x, int n, int ms, float *scores) {
        return model->classify(x, n, ms, scores) ? 1 : 0;
    };
    return 1;
}
#endif
void tv_speech_set_caption_context(TVSpeech *s, int64_t clockUs, int64_t rightAudioUs) {
    if (!s) return;
    s->captionClockUs = clockUs;
    s->rightAudioUs = rightAudioUs;
}
void tv_speech_set_forced_context(TVSpeech *s, int enabled) {
    if (s) s->forcedContext = enabled != 0;
}
void tv_speech_set_preroll(TVSpeech *s, int milliseconds) {
    if (s) s->prerollMs = milliseconds;
}
void tv_speech_set_classifier(TVSpeech *s, TVSpeechClassifier classifier) {
    if (s) s->acousticGate.classifier = classifier;
}
const char *tv_speech_schedule(const TVSpeech *s) { return s ? s->schedule : nullptr; }
int tv_speech_attempts(const TVSpeech *s) { return s ? s->attempts : 0; }
const char *tv_speech_gate_reason(const TVSpeech *s) { return s ? s->gateReason : nullptr; }
int64_t tv_speech_review_us(const TVSpeech *s) { return s ? s->reviewUs : 0; }
void tv_speech_set_audio_event(TVSpeech *s, float speech_prob, float music_prob,
        float singing_prob, float sfx_prob, int64_t now_us) {
    if (s) s->acousticGate.setAudioEvent(speech_prob, music_prob, singing_prob, sfx_prob, now_us);
}
void tv_speech_translation_cost(TVSpeech *s, uint64_t generation, int milliseconds) {
    if (s) s->translationCost(generation, milliseconds);
}
void tv_speech_close(TVSpeech *s) { delete s; }
void tv_speech_reset(TVSpeech *s) {
    if (!s) return;
    s->rate = 0;
    s->retryPrepared = false;
    s->prepared.clear();
    s->readyQueue.clear();
}

TVSpeech *tv_speech_open_timed(const char *path, const char *language) {
    return tv_speech_open_preset(path, language, 1, 0);
}

int64_t tv_speech_phrase_onset(const TVSpeech *s) { return s ? s->lastOnset : 0; }
const char *tv_speech_last_split_reason(const TVSpeech *s) { return s && s->lastSplitReason ? s->lastSplitReason : "none"; }
int tv_speech_last_pause_ms(const TVSpeech *s) { return s ? s->lastPauseMs : 0; }
uint64_t tv_speech_last_speaker(const TVSpeech *s) { return s ? s->lastSpeakerId : 0; }
void tv_speech_set_pause_corroboration(TVSpeech *s, int enabled) {
    if (s) s->corroborateHardPauses = enabled != 0;
}
void tv_speech_set_semantic_boundaries(TVSpeech *s, int enabled) {
    if (s) s->semanticBoundaries = enabled != 0;
}

int tv_speech_probe_pauses(const float *pcm, int frames, const char *vad_path,
    int corroborate, TVSpeechPause *out, int capacity) {
    if (!pcm || frames <= 0 || frames > 20 * 16000 || !vad_path || !out || capacity <= 0) return -1;
    auto config = whisper_vad_default_context_params();
    config.n_threads = 1;
    config.use_gpu = false;
    std::unique_ptr<whisper_vad_context, decltype(&whisper_vad_free)> detector(
        whisper_vad_init_from_file_with_params(vad_path, config), whisper_vad_free);
    if (!detector || !whisper_vad_detect_speech(detector.get(), pcm, frames)) return -1;
    const auto *probabilities = whisper_vad_probs(detector.get());
    const int count = whisper_vad_n_probs(detector.get());
    if (!probabilities || count <= 0) return -1;
    const auto gaps = corroborate
        ? tvspeech::detectCorroboratedHardSilences(pcm, frames, .004 * .004,
            std::vector<float>(probabilities, probabilities + count))
        : tvspeech::detectHardSilencesFromVad(probabilities, count, frames);
    const auto copied = std::min(gaps.size(), static_cast<size_t>(capacity));
    for (size_t i = 0; i < copied; ++i) {
        const auto &gap = gaps[i];
        out[i] = {static_cast<int>(gap.startSample / 16), static_cast<int>(gap.endSample / 16),
                  static_cast<int>(gap.corroboration)};
    }
    return static_cast<int>(copied);
}

static bool popReady(TVSpeech *s, int64_t result[4]) {
    if (s->readyQueue.empty()) return false;
    auto next = std::move(s->readyQueue.front());
    s->readyQueue.pop_front();
    s->cueGrade = next.grade;
    if (s->lang == "auto") s->probeLanguage = std::move(next.language);
    s->text = std::move(next.text);
    result[0] = next.startUs;
    s->lastOnset = next.onsetUs;
    result[1] = next.endUs;
    result[2] = next.rev;
    result[3] = next.isFinal;
    s->lastSplitReason = next.splitReason;
    s->lastPauseMs = next.pauseMs;
    s->lastSpeakerId = next.speakerId;
    return true;
}

static void observeFinal(TVSpeech *s, const int64_t result[4]) {
    s->pace.observeCue(s->text, tv_speech_language(s), result[1] - s->lastOnset, s->output);
    if (s->cueGrade == 1 && s->lang == "ja") s->news.observe(s->text, result[1]);
    if (s->cueGrade == 1 && s->lang == "en") {
        const auto word = s->toLowerAscii(s->wordEdge(s->text, false));
        const bool hanging = s->text.size() >= 8 &&
            (word == "i" || word == "we" || word == "he" || word == "she" || word == "they");
        s->hangingSubjectEnd = hanging ? (result[1] - s->origin) * 16000 / 1000000 : -1;
    }
}

const char *tv_speech_pop_ready(TVSpeech *s, int64_t result[4]) {
    // Never advance PCM, retry a rejected window, or publish an unfinished tail.
    if (!s || !result || s->external || s->cancelled.load(std::memory_order_relaxed) ||
        !popReady(s, result)) return nullptr;
    if (result[3] && s->timedPhrases) observeFinal(s, result);
    return s->text.c_str();
}

static void resetDecision(TVSpeech *s) {
    s->gateReason = s->schedule = nullptr;
    s->attempts = 0;
    s->cueGrade = 0;
    s->lastScore = {};
    s->reviewUs = 0;
    s->enhancement = s->enhancementModel = nullptr;
    s->enhancementUs = 0;
}

const char *tv_speech_retry_prepared(TVSpeech *s, int64_t result[4]) {
    if (!s || !result || s->external || !s->retryPrepared ||
        s->cancelled.load(std::memory_order_relaxed)) return nullptr;
    resetDecision(s);
    // retryWindow consumes the flag and restores the live PCM tail, including
    // any samples following the cut in the same packet. No resampling here.
    const bool emitted = s->retryWindow(result);
    s->prepared.clear();
    if (!emitted || s->cancelled.load(std::memory_order_relaxed)) {
        s->cueGrade = 0;
        return nullptr;
    }
    if (result[3] && s->timedPhrases) observeFinal(s, result);
    return s->text.c_str();
}

const char *tv_speech_decode_external_window(
        TVSpeech *s, const float *pcm, int samples,
        int64_t start_us, int64_t onset_us, int pause_ms, int window_limit,
        int64_t result[4]) {
    if (!s || !result || !pcm || samples <= 0 || s->external ||
        s->cancelled.load(std::memory_order_relaxed)) return nullptr;
    resetDecision(s);
    const bool emitted = s->decodeExternalWindow(
        pcm, samples, start_us, onset_us, pause_ms, window_limit != 0, result);
    if (!emitted || s->cancelled.load(std::memory_order_relaxed)) {
        s->cueGrade = 0;
        return nullptr;
    }
    if (result[3] && s->timedPhrases) observeFinal(s, result);
    return s->text.c_str();
}

static constexpr int64_t packetJitterUs = 32000;
// Leave room for a short burst of missing AAC packets at an HLS boundary.
static constexpr int64_t maxBridgedGapUs = 200000;

int tv_speech_packet_requires_reanchor(int64_t gap_us) {
    return gap_us < -packetJitterUs || gap_us > maxBridgedGapUs;
}

const char *tv_speech_push(TVSpeech *s, const void *pcm, int frames, int rate,
        int channels, int float_pcm, int64_t first_us, int64_t backlog_us, int64_t result[4]) {
    if (!s || !pcm || !result || rate < 8000 || rate > 192000 || channels < 1 ||
        channels > 8 || first_us < 0 || first_us > INT64_MAX / 2 || frames <= 0 || frames > rate / 4) return nullptr;
    // Compare adjacent packets. Fractional AAC frames at HLS boundaries
    // otherwise accumulate until a continuous utterance looks like a seek.
    const auto gapUs = first_us - s->expectedPacketUs;
    int missingFrames = 0;
    if (s->rate != rate || s->channels != channels || s->encoding != float_pcm ||
        tv_speech_packet_requires_reanchor(gapUs)) {
        s->begin(rate, channels, float_pcm, first_us);
    } else {
        if (gapUs > packetJitterUs) {
            // A small forward hole can occur between valid HLS audio packets.
            // Fill that time without moving speech across the media clock.
            missingFrames = static_cast<int>((gapUs * rate + 500000) / 1000000);
        }
        if (s->anchoredStart != s->start && !s->revision && !s->committedEnd
#ifdef TVS_ANDROID_DECODER
               && !s->pendingPreview.end
#endif
        ) {
            // Keep the time base stable across revisions of the same phrase.
            s->origin = first_us - (s->input + missingFrames) * 1000000 / rate;
            s->anchoredStart = s->start;
        }
    }
    s->expectedPacketUs = first_us + (int64_t(frames) * 1000000 + rate / 2) / rate;
    s->backlogUs = backlog_us;
    resetDecision(s);
    bool emitted = s->retryPrepared && s->retryWindow(result);
    s->prepared.clear();
    if (!emitted) emitted = popReady(s, result);
#ifdef TVS_ANDROID_DECODER
    if (!emitted && s->previewFrozen) emitted = s->beginPreviewPacket(result);
#endif
    for (int i = -missingFrames; i < frames; ++i) {
        const float sample = i < 0 ? 0.0f : s->acousticGate.downmixSample(pcm, i, channels, float_pcm != 0);
        s->history[s->input++ % 32] = sample;
        while ((s->output+1)*rate <= s->input*16000) {
            float y = 0;
            for (int j=0;j<32;++j) y += s->history[(s->input+j)%32]*s->taps[j];
            if (s->append(y, backlog_us < 600000, !emitted, result)) emitted = true;
        }
    }
    if (emitted && !s->external && result[3] && s->timedPhrases) observeFinal(s, result);
    if (!emitted) s->cueGrade = 0;
    return emitted ? s->text.c_str() : nullptr;
}

const char *tv_speech_push_traced(TVSpeech *s, const void *pcm, int frames, int rate,
        int channels, int float_pcm, int64_t first_us, int64_t backlog_us, int64_t result[4],
        TVSpeechTiming *timing) {
    if (!s || !timing) return nullptr;
    *timing = {};
    timing->vad_peak_milli = timing->asr_no_speech_milli = timing->asr_confidence_milli = -1;
    s->timing = timing;
    const char *text = tv_speech_push(s, pcm, frames, rate, channels, float_pcm, first_us, backlog_us, result);
    s->timing = nullptr;
    return text;
}

void tv_speech_cancel(TVSpeech *s) {
    if (s) s->cancelled.store(true, std::memory_order_relaxed);
}

TVSpeech *tv_speech_frontend(const char *language, int timed_phrases) {
    if (!language) return nullptr;
    auto *s = make(nullptr, language);
    s->timedPhrases = timed_phrases != 0;
    return s;
}

void tv_speech_set_external(TVSpeech *s, int enabled) {
    if (!s) return;
    s->retryPrepared = s->external && !enabled && s->ctx && !s->prepared.empty();
    if (s->external != (enabled != 0)) {
        s->recognitionCount = 0;
        s->recognitionMs = 0;
    }
    s->external = enabled != 0;
    if (!s->retryPrepared) s->prepared.clear();
}

void tv_speech_external_cost(TVSpeech *s, int64_t elapsed_us) {
    if (!s || !s->external || elapsed_us <= 0) return;
    s->recognitionCost(static_cast<int>((std::min<int64_t>(elapsed_us, 10000000)
                                        + s->reviewUs + s->enhancementUs) / 1000));
}

const float *tv_speech_window(const TVSpeech *s, int *count) {
    if (!s || !count || !s->external || s->prepared.empty()) return nullptr;
    *count = static_cast<int>(s->prepared.size());
    return s->prepared.data();
}

#ifdef __ANDROID__
int tv_speech_voiced_ms(const TVSpeech *s) {
    return s && s->rate ? s->voiced * 20 : 0;
}

int tv_speech_load(TVSpeech *s, void *data, size_t size) {
    if (!s || !data || !size || s->cancelled.load(std::memory_order_relaxed)) return 0;
    if (!s->ctx) s->ctx = whisper_init_from_buffer_with_params(data, size, settings(s->timedPhrases, 0));
    return s->ctx != nullptr;
}

#endif

int tv_speech_load_file(TVSpeech *s, const char *path, int preset) {
    if (!s || !path || s->cancelled.load(std::memory_order_relaxed)) return 0;
    if (!s->ctx) {
        std::unique_ptr<TVSpeech> loaded(tv_speech_open_preset(path, s->lang.c_str(), s->timedPhrases, preset));
        if (!loaded) return 0;
        std::swap(s->ctx, loaded->ctx);
#ifndef TVS_ANDROID_DECODER
        s->trial = loaded->trial;
#endif
    }
    return s->ctx != nullptr;
}

int tv_speech_attach_preloaded(TVSpeech *s, TVSpeech *loaded) {
    std::unique_ptr<TVSpeech> guard(loaded);
    if (!s || !guard || !guard->ctx || s->cancelled.load(std::memory_order_relaxed)) return 0;
    if (!s->ctx) {
        std::swap(s->ctx, guard->ctx);
#ifndef TVS_ANDROID_DECODER
        s->trial = guard->trial;
#endif
    }
    return s->ctx != nullptr;
}
