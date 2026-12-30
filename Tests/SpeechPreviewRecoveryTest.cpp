// Host-only. Link with Whisper as for SpeechCarryTest. No model is required.
#define TVS_ANDROID_REPLAY 1
#include "../Speech/Recognizer.cpp"
#include <cassert>

static void rejected(TVSpeech &s, int samples = 35200) {
    s.begin(16000, 1, 1, 10000000);
    s.timedPhrases = true;
    s.captionClockUs = 8000000;
    s.window.assign(samples, .1f);
    s.output = s.input = samples;
    s.firstVoice = 1600;
    s.voiced = 80;
    s.lastVadPeak = .99f;
    s.lastVadRun = 48;
    s.lastScore = {};
    s.lastScore.rejection = "low_confidence";
    s.recognitionCost(1300);
    s.attempts = 1;
}

static bool loop(const char *words) {
    tvspeech::TranscriptEvidence e;
    e.add(.99f, words, -1);
    e.finish(0, 0, {}, {});
    return PreviewDecode::openingLoop(e);
}

int main() {
    int64_t span[4]{};
    TVSpeech s;
    rejected(s);
    s.lastVadProbs.assign(80, .95f);
    std::fill_n(s.lastVadProbs.begin(), 6, .01f);
    assert(s.phraseOnset(2880, 40000, 5440, true) == 2880);
    assert(s.phraseOnset(0, 40000, 5440, true) == 3072);
    assert(s.phraseOnset(2880, 40000, 5440, false) == 4960);
    assert(s.phraseOnset(2880, 40000, 16000, true) == 15520);
    assert(s.phraseOnset(0, 40000, 10624, true) == 3072);
    s.lastVadProbs[12] = .01f;
    assert(s.phraseOnset(0, 40000, 10624, true) == 10144);
    s.lastVadProbs[12] = .95f;
    s.carriedThrough = 2880;
    assert(s.phraseOnset(2880, 40000, 5440, true) == 4960);
    s.carriedThrough = 0;
    s.lastGateDecision = tvspeech::AcousticGate::Decision::RejectMusicSfx;
    assert(!s.deferPreview(false));
    rejected(s);
    s.committedEnd = 1000;
    assert(!s.deferPreview(false));
    rejected(s);
    s.lastScore.rejection = "no_speech";
    assert(!s.deferPreview(false));
    rejected(s);
    assert(s.deferPreview(false));
    const auto end = s.output;
    const auto overlap = s.pendingPreview.overlap;
    assert(!s.deferPreview(false));
    // Current packet continues after the rejected window. The next push
    // must consume this suffix once, without replaying or losing samples.
    for (int i = 0; i < 640; ++i) assert(!s.append(.25f, false, true, span));
    assert(s.output == end + 640 && s.previewFrozen);
    s.attempts = 0;
    assert(!s.beginPreviewPacket(span));
    assert(s.output == end + 640 && s.start == 0 && s.pendingPreview.end == end);
    s.captionClockUs = 13000000;
    for (int i = 0; i < 320; ++i) assert(!s.append(.35f, false, true, span));
    assert(!s.pendingPreview.end && s.output == end + 960);
    assert(s.window.size() == overlap + 960 && s.start + static_cast<int64_t>(s.window.size()) == s.output);
    assert(s.window[overlap] == .25f && s.window.back() == .35f);

    // At a real pause, even a full window has to run before accepting any
    // new PCM. A missing decoder simulates an unsuccessful recovery.
    rejected(s, 64000);
    assert(s.deferPreview(true));
    for (int i = 0; i < 160; ++i) assert(!s.append(.4f, false, true, span));
    s.attempts = 0;
    assert(!s.beginPreviewPacket(span));
    assert(std::string_view(s.schedule) == "preview_rejected");
    assert(!s.pendingPreview.end && s.window.size() == 160 && s.window[0] == .4f);
    assert(s.start == 64000 && s.output == 64160);

    // Speculative prefix rejected: include the right side once. Failure
    // must leave that entire suffix available to normal recognition.
    rejected(s);
    std::fill(s.window.begin() + 20160, s.window.end(), .5f);
    assert(s.deferPreview(false, 15040));
    assert(s.pendingPreview.end == 20160 && s.previewFrozen == 35200);
    const size_t keep = s.pendingPreview.overlap;
    s.attempts = 0;
    assert(!s.beginPreviewPacket(span));
    assert(s.window.size() == keep + 15040 && s.window[keep] == .5f);
    assert(s.output == 35200 && s.start + static_cast<int64_t>(s.window.size()) == s.output);

    rejected(s, 48320);
    s.recognitionMs = 1812;
    s.recognitionCount = 4;
    s.firstVoice = 5920;
    s.captionClockUs = 10950000;
    assert(s.deferPreview(false));
    s.attempts = 0;
    TVSpeechTiming trace{};
    s.timing = &trace;
    assert(!s.beginPreviewPacket(span));
    assert(trace.trigger_us == 12200000);
    assert(s.output == 48320 && s.window.size() >= 13120);
    s.timing = nullptr;

    tvspeech::TranscriptEvidence e;
    e.add(.9f, "This is our story today", 0);
    e.add(.9f, " is our story today", 3200);
    e.finish(0, 0, std::vector<float>(12, .99f), std::vector<float>(6400, .2f));
    assert(e.stalledSuffix() < e.bytes.size());
    e.units.back().at += 160;
    assert(e.stalledSuffix() == e.bytes.size());

    rejected(s);
    assert(s.deferPreview(false));
    s.begin(48000, 2, 0, 30000000);
    assert(!s.previewFrozen && !s.pendingPreview.end && s.window.empty());
    assert(!s.output && s.origin == 30000000 && !s.previewExpired());
    assert(loop("another line of news another line of news another line of news"));
    assert(!loop("we went to London we went to Paris we went to Rome"));
    assert(!loop("first keep this prefix another line of news another line of news another line of news"));
}
