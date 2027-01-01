// Compile this translation unit alone with the project's Whisper headers and
// library. Exercise the streaming front end without loading a model.
#include "../Speech/Recognizer.cpp"
#include <cassert>

static TVSpeech::QueuedCue readyCue(int64_t start, const char *text, const char *language) {
    return {text, start, start + 800000, start + 20000, 0, 0, 2, 1,
            "window_short_pause", 180, 7, 1, language};
}

static void completedCuesDoNotNeedAnotherPacket() {
    TVSpeech s;
    s.begin(16000, 1, 1, 0);
    s.timedPhrases = true;
    s.lang = "auto";
    s.readyQueue.push_back(readyCue(100000, "First.", "en"));
    s.readyQueue.push_back(readyCue(900000, "Segundo.", "es"));
    auto last = readyCue(1700000, "Third.", "en");
    last.grade = 2;
    last.speakerId = 9;
    last.pauseMs = 0;
    last.splitReason = "window_limit";
    s.readyQueue.push_back(last);
    int64_t span[4]{};
    float pcm[320]{};
    const char *first = tv_speech_push(&s, pcm, 320, 16000, 1, 1, 0, 0, span);
    assert(first && std::string_view(first) == "First.");
    const auto samples = s.window;
    const auto input = s.input, output = s.output, nextPacket = s.expectedPacketUs;
    s.lastScore.grade = 1;
    s.lastScore.content_tokens = 13;
    s.attempts = 1;
    s.suspendedPhrase = readyCue(2500000, "Unfinished", "en");
    s.retryPrepared = true;
    assert(!tv_speech_pop_ready(nullptr, span) && !tv_speech_pop_ready(&s, nullptr));
    const char *second = tv_speech_pop_ready(&s, span);
    assert(second && std::string_view(second) == "Segundo.");
    assert(span[0] == 900000 && span[1] == 1700000 && span[2] == 2 && span[3] == 1);
    assert(tv_speech_phrase_onset(&s) == 920000 && tv_speech_cue_grade(&s) == 1);
    assert(std::string_view(tv_speech_language(&s)) == "es");
    assert(tv_speech_last_pause_ms(&s) == 180 && tv_speech_last_speaker(&s) == 7);
    assert(std::string_view(tv_speech_last_split_reason(&s)) == "window_short_pause");
    const char *third = tv_speech_pop_ready(&s, span);
    assert(third && std::string_view(third) == "Third." && span[0] == 1700000);
    assert(std::string_view(tv_speech_language(&s)) == "en" && tv_speech_cue_grade(&s) == 2);
    assert(tv_speech_last_pause_ms(&s) == 0 && tv_speech_last_speaker(&s) == 9);
    assert(std::string_view(tv_speech_last_split_reason(&s)) == "window_limit");
    assert(!tv_speech_pop_ready(&s, span) && !tv_speech_pop_ready(&s, span));
    assert(std::string_view(third) == "Third." && span[0] == 1700000);
    assert(s.input == input && s.output == output && s.expectedPacketUs == nextPacket);
    assert(s.window == samples && s.suspendedPhrase.text == "Unfinished" && s.retryPrepared);
    assert(tv_speech_score(&s).content_tokens == 13 && tv_speech_score(&s).grade == 1);
    assert(tv_speech_attempts(&s) == 1);
    s.retryPrepared = false;
    assert(!tv_speech_push(&s, pcm, 320, 16000, 1, 1, nextPacket, 0, span));

    // Legacy clients can still take one cue per push. A reset or cancellation
    // must not let an old cue reach the next consumer via the new interface.
    s.lang = "en";
    s.readyQueue.push_back(readyCue(2600000, "Now that we", "en"));
    s.readyQueue.push_back(readyCue(3500000, "Finish.", "en"));
    assert(tv_speech_push(&s, pcm, 320, 16000, 1, 1, s.expectedPacketUs, 0, span));
    assert(s.hangingSubjectEnd >= 0);
    assert(tv_speech_pop_ready(&s, span) && s.hangingSubjectEnd == -1);
    s.readyQueue.push_back(last);
    tv_speech_set_external(&s, 1);
    assert(!tv_speech_pop_ready(&s, span) && s.readyQueue.size() == 1);
    tv_speech_set_external(&s, 0);
    tv_speech_reset(&s);
    assert(!tv_speech_pop_ready(&s, span));
    s.readyQueue.push_back(last);
    tv_speech_cancel(&s);
    assert(!tv_speech_pop_ready(&s, span) && s.readyQueue.size() == 1);
}

static void failedFallbackDoesNotReplayOrConsumePcm() {
    TVSpeech s;
    s.begin(16000, 1, 1, 1000000);
    s.input = s.output = 5120;
    s.expectedPacketUs = 1320000;
    s.window.assign(320, .12f);
    const auto tail = s.window;
    s.prepared.assign(4800, .25f);
    s.retryPrepared = true;
    int64_t span[4]{};
    assert(!tv_speech_retry_prepared(nullptr, span));
    assert(!tv_speech_retry_prepared(&s, nullptr) && s.retryPrepared);
    // No context simulates a failed fallback. That failure still consumes
    // the retry, never the right-hand PCM or the next packet's timestamp.
    assert(!tv_speech_retry_prepared(&s, span));
    assert(!s.retryPrepared && s.prepared.empty());
    assert(!tv_speech_retry_prepared(&s, span));
    assert(s.input == 5120 && s.output == 5120 && s.expectedPacketUs == 1320000);
    assert(s.window == tail);
    s.retryPrepared = true;
    s.prepared.assign(4800, .25f);
    tv_speech_reset(&s);
    assert(!s.retryPrepared && s.prepared.empty() && !tv_speech_retry_prepared(&s, span));
}

static void shortHlsAudioGapPreservesTheSpeechWindow() {
    TVSpeech speech;
    int64_t result[4]{};
    float pcm[320]{};
    const int64_t start = 4000000;
    const int64_t next = start + 20000 + 55656;
    const int64_t afterSegmentBoundary = next + 20000 + 165334;
    assert(!tv_speech_packet_requires_reanchor(55656));
    assert(!tv_speech_packet_requires_reanchor(165334));
    assert(tv_speech_packet_requires_reanchor(200001));
    assert(tv_speech_packet_requires_reanchor(-32001));
    tv_speech_push(&speech, pcm, 320, 16000, 1, 1, start, 0, result);
    tv_speech_push(&speech, pcm, 320, 16000, 1, 1, next, 0, result);
    assert(speech.origin == start);
    assert(speech.input == 320 + 890 + 320);
    assert(speech.expectedPacketUs == next + 20000);
    tv_speech_push(&speech, pcm, 320, 16000, 1, 1, afterSegmentBoundary, 0, result);
    assert(speech.origin == start && speech.input == 320 + 890 + 320 + 2645 + 320);
    assert(speech.expectedPacketUs == afterSegmentBoundary + 20000);
    const auto discontinuity = afterSegmentBoundary + 20000 + 240000;
    tv_speech_push(&speech, pcm, 320, 16000, 1, 1, discontinuity, 0, result);
    assert(speech.origin == discontinuity && speech.input == 320);
}

int main() {
    shortHlsAudioGapPreservesTheSpeechWindow();
    completedCuesDoNotNeedAnotherPacket();
    failedFallbackDoesNotReplayOrConsumePcm();
    // Six-second HLS segments at 48 kHz can carry 281 AAC packets.
    // The 5333 us rounding remainder must not erase the pending sentence.
    TVSpeech clock;
    clock.timedPhrases = true;
    float pcm[1024]{};
    int64_t span[4]{};
    int64_t segment = 2208335700;
    int64_t total = 0;
    for (int block = 0; block < 4; ++block) {
        for (int packet = 0; packet < 281; ++packet) {
            if (block == 1 && packet == 200) {
                for (int i = 0; i < 1024; ++i)
                    pcm[i] = .15f * sin(.08f*i) + .1f * sin(.25f*i);
            }
            const auto pts = segment + packet * 1024000000LL / 48000;
            tv_speech_push(&clock, pcm, 1024, 48000, 1, 1, pts, 0, span);
            total += 1024;
            assert(clock.input == total);
            if (block == 2 && packet == 0) {
                assert(clock.window.size() > 16000 && clock.voiced > 50);
            }
        }
        segment += 6000000;
    }
    tv_speech_push(&clock, pcm, 1024, 48000, 1, 1, segment + 1000000, 0, span);
    assert(clock.input == 1024 && clock.origin == segment + 1000000);

    const std::string en = " Our next bulletin begins at noon.";
    const std::string ja = "今日の天気は曇りの予報です。";
    std::vector<float> sparse(250, .01f);
    std::fill_n(sparse.begin(), 6, .92f);
    assert(tvspeech::sparseSentence(en, "en", sparse, 0));
    assert(tvspeech::sparseSentence(ja, "ja", sparse, 0));
    assert(!tvspeech::sparseSentence("Really?", "en", sparse, 0));
    assert(!tvspeech::sparseSentence("本当ですか", "ja", sparse, 0));
    assert(!tvspeech::sparseSentence(en, "en", sparse, 110));
    assert(!tvspeech::sparseSentence(ja, "ja", {}, 0));
    for (const char *language : {"de", "es", "it", "fr"}) {
        assert(tvspeech::sparseSentence(en, language, sparse, 0));
        assert(!tvspeech::sparseSentence("OK", language, sparse, 0));
    }
    assert(!tvspeech::sparseSentence(en, "und", sparse, 0));
    std::fill_n(sparse.begin(), 40, .95f);
    assert(!tvspeech::sparseSentence(ja, "ja", sparse, 0));
    assert(tvspeech::sparseSentence(ja, "ja", sparse, 40));
    using tvspeech::singleCopyBytes;
    assert(singleCopyBytes(en + en, "en", 32000) == en.size());
    assert(singleCopyBytes(ja + ja, "ja", 24000) == ja.size());
    assert(singleCopyBytes(ja + ja, "ja", 96000) == 2 * ja.size());
    assert(singleCopyBytes(en + en + " Later.", "en", 32000) == 2 * en.size() + 7);
    assert(singleCopyBytes("Take your time. Take your time.", "en", 9600) == 15);
    assert(singleCopyBytes("Take your time. Take your time.", "en", 32000) == 31);
    assert(singleCopyBytes("Very important! Very important!", "en", 9600) == 31);
    assert(singleCopyBytes("Yes. Yes.", "en", 3200) == 9);
    assert(singleCopyBytes("はいはい", "ja", 1600) == 12);
    TVSpeech budget;
    budget.timedPhrases = true;
    budget.lang = "en";
    tv_speech_set_preroll(&budget, 10000);
    for (int ms : {4900, 600, 700}) tv_speech_translation_cost(&budget, 1, ms);
    assert(budget.translationMs == 0);
    tv_speech_translation_cost(&budget, 1, 900);
    assert(budget.translationMs == 900);
    for (int i = 0; i < 8; ++i) tv_speech_translation_cost(&budget, 1, 3000);
    assert(budget.windowLimit() == 4000 * 16);
    for (int ms : {8000, 1400, 1400, 1500}) budget.recognitionCost(ms);
    assert(budget.windowLimit() == 4000 * 16);
    for (int i = 0; i < 8; ++i) budget.recognitionCost(3500);
    tv_speech_set_preroll(&budget, 8500);
    assert(budget.windowLimit() == 1750 * 16);
    for (int i = 0; i < 8; ++i) tv_speech_translation_cost(&budget, 1, 80);
    assert(budget.windowLimit() == 4000 * 16);
    tv_speech_translation_cost(&budget, 2, 0);
    assert(budget.translationMs == 0 && budget.costCount == 0);
    TVSpeech s;
    s.timedPhrases = true;
    s.begin(16000, 1, 0, 0);
    s.lang = "ja";
    assert(s.windowLimit() == 35200);
    tv_speech_set_preroll(&s, 8000);
    assert(s.windowLimit() == 4000 * 16);
    s.lang = "en";
    tv_speech_set_preroll(&s, 15000);
    assert(s.windowLimit() == 4000 * 16);
    s.timedPhrases = false;
    assert(s.windowLimit() == 44800);
    s.timedPhrases = true;
    for (const char *language : {"auto", "en", "ja", "es", "de", "fr", "it", "ko", "zh", "pt"}) {
        s.lang = language;
        tv_speech_set_preroll(&s, 0);
        assert(s.windowLimit() == 35200 && !s.longBufferedSpeech());
        tv_speech_set_preroll(&s, 8000);
        assert(s.windowLimit() == 4000 * 16 && !s.longBufferedSpeech());
        tv_speech_set_preroll(&s, 10000);
        assert(s.windowLimit() == 4000 * 16 && s.longBufferedSpeech());
    }
    s.lang = "en";
    tv_speech_set_preroll(&s, 6000);
    s.hasCommittedOnce = true;
    assert(s.windowLimit() == 4000 * 16);
    s.start = 32000;
    s.window.resize(80000);
    s.output = s.start + s.window.size();
    s.deferredTailSample = 64000;
    s.quiet = 4;
    s.carryTail();
    assert(s.firstVoice == 96000);
    assert(s.window.size() == 16000 + 2560);
    assert(s.voiced == 46 && s.quiet == 4);
    assert(s.carriedThrough == 0);
    int64_t result[4]{};
    for (int i = 0; i < 320; ++i) s.append(0, false, true, result);
    assert(s.window.size() == 16000 + 2560 + 320);
    assert(s.firstVoice == 96000 && s.quiet == 5);

    assert(s.firstUnpublishedVadFrame(100) == 0);
    // A published overlap must stay context-only.
    s.carryTail();
    assert(s.carriedThrough > 0 && s.voiced == 0);
    assert(s.firstUnpublishedVadFrame(100) == s.carriedThrough / 512);
    s.committedEnd = 16384 + 32;
    assert(s.firstUnpublishedVadFrame(100) == 32);
    assert(s.firstUnpublishedVadFrame(0) == 0);
    s.begin(48000, 2, 0, 10000000);
    assert(!s.hasCommittedOnce && s.window.empty() && !s.carriedThrough);
    assert(s.deferredTailSample == -1 && !s.voiced && !s.quiet);

    // Use a real carryTail minimum. After 10 ms of silence the first
    // partial overlap must shrink, and after a longer gap it must expire.
    for (int tail : {800, 10400, 20000}) {
        s.begin(16000, 1, 0, 0);
        s.window.assign(128000, .004f);
        std::fill_n(s.window.end() - tail - 800, 1600, 0.f);
        s.output = static_cast<int64_t>(s.window.size());
        s.carryTail();
        assert(s.carriedThrough == tail);
        for (int i = 0; i < 160; ++i) s.append(0, false, true, result);
        const int remaining = std::min(tail, 2720);
        assert(s.carriedThrough == remaining);
        assert(s.start + s.carriedThrough == 128000);
        assert(s.firstUnpublishedVadFrame(100) == remaining / 512);
        for (int i = 160; i < 10080; ++i) s.append(0, false, true, result);
        assert(s.start > 128000 && s.carriedThrough == 0);
        assert(s.firstUnpublishedVadFrame(100) == 0);
        for (int i = 0; i < 320; ++i)
            s.append(i % 3 == 0 ? .1f : -.1f, false, true, result);
        assert(s.voiced == 1 && s.firstVoice == 138080);
    }

    // A VAD split needs at least 800 ms of new speech on the left and
    // 1280 ms on the right. Previously published sound must not count.
    std::vector<float> activity(250, .01f);
    std::fill_n(activity.begin(), 80, .9f);
    std::fill_n(activity.begin() + 120, 64, .9f);
    const tvspeech::HardSilenceGap gap{80 * 512, 120 * 512, 1280, true};
    assert(TVSpeech::canReframe(activity, 0, gap));
    assert(!TVSpeech::canReframe(activity, 60 * 512, gap));
    assert(!TVSpeech::canReframe(activity, 0, {80 * 512, 120 * 512, 1280, false}));
    assert(!TVSpeech::canReframe(activity, 0, {80 * 512, 100 * 512, 640, true}));
    std::fill(activity.begin() + 135, activity.end(), .01f);
    assert(!TVSpeech::canReframe(activity, 0, gap));
    for (bool success : {true, false}) {
        s.begin(16000, 1, 0, 0);
        s.window.assign(128000, .01f);
        s.window[60000] = .36f;
        s.output = 128000;
        s.clausePause = 46080;
        s.clauseQuiet = 16;
        s.quiet = 2;
        assert(s.finishAtBreath([&] { return success; }, 60000) == success);
        assert(s.start == (success ? 60000 : 0));
        assert(s.output == 128000 && s.window.size() == static_cast<size_t>(128000 - s.start));
        assert(s.window[60000 - s.start] == .36f && s.quiet == 2);
    }

    assert(TVSpeech::suspendedAuxiliary("I was hoping they'd..."));
    assert(TVSpeech::suspendedAuxiliary("He told me she’ll..."));
    assert(!TVSpeech::suspendedAuxiliary("The weather today..."));
    assert(!TVSpeech::suspendedAuxiliary("It's what they'd do."));
    s.begin(16000, 1, 0, 0);
    tv_speech_set_preroll(&s, 10000);
    s.window.assign(32000, 0);
    s.output = 32000;
    s.voiced = 66;
    s.quiet = 34;
    s.suspendedPhrase.text = "I was hoping they'd...";
    s.suspendedPhrase.startUs = 0;
    s.suspendedPhrase.endUs = 1320000;
    s.resumeDeadline = 32000 + 7680;
    for (int i = 1; i <= 7680; ++i)
        assert(s.append(0, false, true, result) == (i == 7680));
    assert(s.text == "I was hoping they'd..." && result[1] == 1320000);
    assert(!s.resumeDeadline && s.window.empty() && s.suspendedPhrase.text.empty());
    s.suspendedPhrase.text = "This should not survive";
    s.resumeDeadline = 100000;
    s.hangingSubjectEnd = 123;
    s.begin(16000, 1, 0, 10000000);
    assert(!s.resumeDeadline && s.suspendedPhrase.text.empty() && s.hangingSubjectEnd < 0);
    // Simulate an unsuccessful combined recognition with no model loaded.
    // The saved words can be released once, but the new audio is still due.
    s.window.assign(112000, 0.f);
    s.output = 112000;
    s.voiced = 300;
    s.quiet = 14;
    s.suspendedPhrase.text = "It seems they'll...";
    s.suspendedPhrase.endUs = 11600000;
    s.resumedAt = 40000;
    s.window[40000] = .12f;
    for (int i = 1; i <= 320; ++i)
        assert(s.append(0, false, true, result) == (i == 320));
    assert(result[1] == 11600000 && s.text == "It seems they'll...");
    assert(s.start == 40000 - 2560 && s.firstVoice == 40000);
    assert(s.window[2560] == .12f && s.window.size() == 112320 - 37440);
    assert(!s.carriedThrough && s.resumedAt == -1 && s.suspendedPhrase.text.empty());

    // A moved playback clock must release the saved forced-window cue once.
    // Keep the newly received samples for the next recognition window.
    s.begin(16000, 1, 0, 3000000);
    s.window.assign(35200, .12f);
    s.output = 35200;
    s.voiced = 100;
    s.suspendedPhrase = {"It depends on how.", 3000000, 5100000, 3070000,
                         0, 0, 7, 1, "window_limit", 0, 0, 2, "en"};
    s.resumedAt = 35000;
    s.contextEnd = 50560;
    s.contextRetryUs = 1750000;
    tv_speech_set_caption_context(&s, 2900000, 1300000);
    for (int i = 1; i <= 320; ++i)
        assert(s.append(0, false, true, result) == (i == 320));
    assert(s.text == "It depends on how." && s.lastOnset == 3070000);
    assert(result[0] == 3000000 && result[1] == 5100000 && result[2] == 7);
    assert(std::string_view(s.lastSplitReason) == "window_limit");
    assert(s.firstVoice == 35000 && s.window[2560] == .12f && s.contextEnd == 0);
    assert(s.suspendedPhrase.text.empty() && s.resumedAt == -1);

    for (bool success : {true, false}) {
        s.begin(16000, 1, 0, 0);
        s.window.assign(128000, 0.0f);
        s.window[104000] = .25f;
        s.start = 16000;
        s.output = s.start + s.window.size();
        s.clausePause = 104000;
        s.clauseQuiet = 17;
        s.quiet = 3;
        const bool emitted = s.finishAtBreath([&] {
            assert(s.output == 120000 && s.window.size() == 104000 && s.quiet == 17);
            return success;
        });
        assert(emitted == success && s.hasCommittedOnce == success);
        assert(s.output == 144000 && s.start == 120000 && s.firstVoice == s.start);
        assert(s.window.size() == 24000 && s.window.front() == .25f);
        assert(s.quiet == 3 && s.voiced == 72 && s.clausePause == 0);
        assert(!s.carriedThrough && s.deferredTailSample == -1);
    }

    // Sustained speech cannot grow past the audio budget even with long preroll.
    TVSpeech limited;
    limited.timedPhrases = true;
    limited.hasCommittedOnce = true;
    assert(limited.windowLimit() == 35200);
    limited.prerollMs = 3300;
    assert(limited.windowLimit() == 25600);
    limited.prerollMs = 10000;
    assert(limited.windowLimit() == 4000 * 16);
    limited.translationMs = 9000;
    assert(limited.windowLimit() == 25600);

    // Grounded repetition prefix trims the loop instead of dropping the whole window.
    tvspeech::TranscriptEvidence repEv;
    std::vector<float> repVad(200, 0.9f);
    std::vector<float> repPcm(100000, 0.05f);
    int64_t repSample = 1000;
    for (const char *w : {"Sintra ", "is ", "a ", "beautiful ", "historic ", "town ",
                          "in ", "the ", "hills ", "now ",
                          "in ", "the ", "hills ", "now ",
                          "in ", "the ", "hills ", "now"}) {
        repEv.add(0.92f, w, repSample);
        repSample += 3200;
    }
    repEv.finish(0, 0, repVad, repPcm);
    size_t repTrim = 0;
    assert(repEv.repeated(&repTrim) && repTrim > 0 && repTrim < repEv.bytes.size());
    assert(repEv.bytes.substr(0, repTrim).find("Sintra is a beautiful historic town in the hills now") == 0);
}
