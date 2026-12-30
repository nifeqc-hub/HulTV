// Build as a single host translation unit with the project's Whisper library.
// Optional arguments: Silero model, multilingual Whisper Base model.
// Run from the project root for the real speech fixture.
#include "../Speech/Recognizer.cpp"
#include <cassert>
#include <fstream>
#include <limits>

static VoiceEvidence evidence(std::initializer_list<float> scores, int first = 0) {
    return VoiceEvidence(scores.begin(), first, static_cast<int>(scores.size()));
}

static void scheduleTests() {
    using Plan = tvspeech::RecognitionPlan;
    const auto standard = Plan::make(0, 10000, 800, 500, 3, false);
    const auto fast = Plan::make(0, 10000, 800, 500, 3, true);
    const auto limited = Plan::make(500000, 10000, 800, 500, 3, false);
    const auto busy = Plan::make(1300000, 10000, 800, 500, 3, true);
    assert(standard.spare() && standard.reviewMs() == 100);
    assert(!fast.spare() && fast.reviewMs() == 35);
    assert(!limited.spare() && limited.reviewMs() == 35);
    assert(!busy.spare() && busy.reviewMs() == 0);
    assert(standard.enhancementMs(10000, 4500, 0, 800, 500, 64000) == 420);
    assert(standard.enhancementMs(10000, 8000, 200000, 800, 500, 64000) == 0);
    assert(standard.enhancementMs(0, 2400, 0, 0, 0, 100000) == 0);
    for (auto plan : {fast, limited, busy})
        assert(plan.enhancementMs(10000, 1800, 0, 300, 250, 0) == 0);
    assert(standard.deepFilterMs(10000, 4500, 4500, 0, 800, 500, 64000, 150) == 1200);
    assert(standard.deepFilterMs(10000, 4500, 4500, 0, 800, 500, 64000, 400) == 0);
    assert(standard.deepFilterMs(10000, 8000, 8000, 0, 800, 500, 64000, 150) == 0);
    assert(standard.deepFilterMs(0, 2200, 2200, 0, 0, 0, 0, 150) == 0);
    for (auto plan : {fast, limited, busy})
        assert(plan.deepFilterMs(10000, 4000, 4000, 0, 0, 0, 0, 100) == 0);
    tvspeech::AcousticGate::Result scene;
    scene.dsp.voiceBandRatio = .09f;
    scene.dsp.spectralFlatness = .03f;
    assert(scene.environmentalNoise(true, 2800));
    assert(!scene.environmentalNoise(false, 2800));
    scene.dsp.spectralFlatness = .45f;
    scene.dsp.voiceBandRatio = .5f;
    assert(scene.environmentalNoise(true, 2800));
    scene.musicOrSinging = true;
    assert(!scene.environmentalNoise(true, 2800));
    assert(standard.rescueMs(10000, 8000, 0, 400, 100, 75000) == 420);
    assert(standard.rescueMs(10000, 8000, 0, 850, 500, 75000) == 0);
    assert(fast.rescueMs(10000, 3000, 0, 400, 100, 0) == 0);
    assert(standard.canRetry(10000, 4400, 0, 700, 500));
    assert(!standard.canRetry(8000, 6500, 0, 700, 500));
    assert(!standard.canRetry(10000, 4000, 0, 1000, 500));
    assert(!fast.canRetry(10000, 2000, 0, 300, 300));
    assert(!busy.canRetry(10000, 2000, 0, 300, 300));
    assert(fast.pauseBlocks(34, 63999) == 34 && fast.pauseBlocks(34, 64000) == 16);
    assert(fast.pauseBlocks(15, 96000) == 15);
    TVSpeech s;
    s.begin(16000, 1, 0, 0);
    for (int n = 1; n <= 150; ++n)
        s.pace.observeBlock(.02, .0001, n * 320);
    assert(!s.pace.active(48000));
    for (int n = 151; n <= 250; ++n)
        s.pace.observeBlock(n % 6 ? .001 : .01, .0001, n * 320);
    assert(s.pace.active(80000) && !s.pace.active(140000));
    s.pace.observeCue("The express train is ready to leave from the station.", "en", 2000000, 140000);
    assert(s.pace.active(150000));
    s.begin(16000, 1, 0, 11000000);
    assert(!s.pace.active(0));
    s.pace.observeCue("Wait!", "en", 120000, 2000);
    assert(!s.pace.active(2000));
}

static void publicationTests() {
    TranscriptEvidence content;
    content.add(.99f, ".", 0);
    content.add(.98f, "?", 0);
    content.add(.95f, "prefix", 100);
    content.add(.08f, " uncertain", 2300);
    content.finish(2600, 0, {}, {});
    assert(content.count == 1 && content.mean() < .1f && content.unreliable(false));
    TranscriptEvidence masked;
    masked.add(.99f, "prefix", -1);
    masked.add(.20f, " new", -1);
    masked.finish(0, 6, {}, {});
    assert(masked.count == 1 && masked.mean() == .20f);
    TranscriptEvidence noisy;
    for (float p : {.15f, .30f, .13f, .21f, .84f, .10f, .42f, .79f})
        noisy.add(p, " token", -1);
    noisy.finish(0, 0, {}, {});
    assert(noisy.count == 8 && noisy.weak == 3 && noisy.geometric() < .30f);
    assert(noisy.unreliable(true));
    TranscriptEvidence reply;
    reply.add(.69f, "Yes", 0);
    reply.add(.01f, "!", 0);
    reply.finish(0, 0, {}, {});
    assert(!reply.unreliable(true) && reply.mean() > .65f);
    TranscriptEvidence solid;
    for (float p : {.90f, .98f, .08f, .87f, .99f, .99f})
        solid.add(p, " word", -1);
    solid.finish(0, 0, {}, {});
    assert(!solid.unreliable(true));
    TranscriptEvidence split;
    const auto character = speech_vocab::kZhTrailingConnectors[0];
    split.add(.25f, character.substr(0, 1), 0);
    split.add(.99f, character.substr(1), 0);
    split.add(.87f, speech_vocab::kCjkPunctMarks[0], 0);
    split.finish(0, 0, {}, {});
    assert(split.valid && split.units.size() == 1 && split.wordMean == .25f);
    assert(split.unreliable(false) && !split.contextEligible());
    TranscriptEvidence history;
    for (int i = 0; i < 6; ++i) history.add(.94f, " Yes", 3200 + 1600 * i);
    history.finish(0, 0, std::vector<float>(40, .98f), std::vector<float>(16000, .02f));
    assert(history.contextEligible());
    TranscriptEvidence broken;
    broken.add(.99f, character.substr(0, 1), 0);
    broken.finish(0, 0, {}, {});
    assert(!broken.valid);
    TranscriptEvidence loop;
    loop.add(.95f, "We will try again We could try again We will try once", 200);
    loop.finish(0, 0, std::vector<float>(40), std::vector<float>(16000));
    assert(loop.detached() && loop.repeated());
    TranscriptEvidence speech;
    for (int i = 0; i < 6; ++i) speech.add(.95f, " go", 800);
    speech.finish(0, 0, std::vector<float>(40), std::vector<float>(16000, .02f));
    assert(!speech.detached() && !speech.repeated());
    SpeechSummary summary;
    summary.add(split, .1f, 2);
    summary.add(reply, .05f, 1);
    TVSpeechTiming summaryTiming{};
    auto aggregate = summary.finish(&summaryTiming);
    assert(aggregate.content_tokens == 3 && aggregate.mean_milli == 643);
    assert(aggregate.worst_segment_milli == 497 && summaryTiming.asr_no_speech_milli == 100);
    assert(aggregate.grade == 2);
    for (bool cautious : {false, true}) {
        for (auto raw : {"[background music].", "(applause)", " :: -- ", "www.example.com",
                         "HTTPS://example.com", "Subtitles by Example", "Captions by Team",
                         "Thanks for watching! Thanks for watching!", "GO, go! Go, go...",
                         "<|nospeech|>"})
            assert(TVSpeech::isLikelyHallucination(raw, cautious));
        for (auto raw : {"Wait. Wait!", "Thank you for your time.", "11111111",
                         "The music stops here.", "We use subtitles by default."})
            assert(!TVSpeech::isLikelyHallucination(raw, cautious));
    }
    assert(!TVSpeech::isLikelyHallucination("Thanks for watching!", false));
    assert(TVSpeech::isLikelyHallucination("Thanks for watching!", true));
    TVSpeech s;
    s.lastGateDecision = tvspeech::AcousticGate::Decision::PassUncertain;
    assert(s.needsTextConfirmation());
    s.lastVadPeak = .97f;
    s.lastVadRun = 24;
    assert(!s.needsTextConfirmation());
    s.weakSpeech = true;
    assert(s.needsTextConfirmation());
    s.weakSpeech = false;
    s.timedPhrases = true;
    s.activity.activeMs = 500;
    assert(!s.credibleProbe("A long phrase and another short reply.", "en", .02f, .89f));
    s.committedEnd = 48000;
    assert(s.credibleProbe("A long phrase and another short reply.", "en", .02f, .89f));
    assert(!s.credibleProbe("This is a real sentence.", "en", .1f, .44f));
    s.lastGateDecision = tvspeech::AcousticGate::Decision::PassClean;
    assert(!s.needsTextConfirmation());
    assert(s.credibleProbe("This is a real sentence.", "en", .63f, .56f, true));
    assert(!s.credibleProbe("This is a real sentence.", "en", .63f, .56f, false));
}

static void sustainedAudioTests() {
    // Reproduce the reported duration and VAD peak using synthetic PCM.
    // No speech content or audio recording is required.
    std::vector<float> pcm(8 * 16000);
    for (int i = 0; i < 384 * 320; ++i)
        pcm[i] = .07f * std::sin((i / 320 % 2 ? .14f : .37f) * i);
    std::vector<float> scores(250, .01f);
    scores[50] = .193f;
    const VoiceEvidence isolated(scores.data(), 0, 250);
    // A sustained bed alone must not open the gate. Exercise its separate
    // faint-speech path with two adjacent frames, including a 0.25 peak.
    scores[51] = .25f;
    const VoiceEvidence low(scores.data(), 0, 250);
    assert(!low.permits(false) && !low.sustainedSpeech());
    TVSpeech s;
    s.activity = measureActivity(pcm, 0);
    assert(s.activity.activeMs == 7680 && s.activity.sustained && !s.activity.stationary);
    auto padded = pcm;
    padded.resize(10 * 16000);
    assert(measureActivity(padded, 0).lowContrast);
    for (auto code : {"auto", "zh", "en", "ja", "ko", "es", "de", "fr", "it", "pt"}) {
        s.lang = code;
        for (bool timed : {false, true}) {
            s.timedPhrases = timed;
            s.prerollMs = timed ? 10000 : 0;
            s.backlogUs = 2500000;
            assert(!s.acceptWindow(isolated, false, true));
            assert(!s.acceptWindow(low, false, false));
            assert(!s.acceptWindow(low, true, true));
            assert(s.acceptWindow(low, false, true) && s.weakSpeech);
            assert(s.credibleProbe("Please wait for the next train.", code, .03f, .83f));
            assert(!s.credibleProbe("Please wait.", code, .45f, .90f));
            assert(!s.credibleProbe("Please wait.", code, .03f, .25f));
            for (auto noise : {"[background music]", "(applause)", "Thanks for watching!",
                               "Thanks for watching! Thanks for watching!", "Subtitles by Example",
                               "www.example.org", "...", "Gracias por ver el video!"})
                assert(!s.credibleProbe(noise, code, .01f, .97f));
            assert(s.acceptWindow(evidence({.91f, .80f}), false, true) && !s.weakSpeech);
        }
    }
    // An ambiguous, shorter utterance is still eligible for review.
    s.activity = measureActivity(pcm, 370 * 320);
    assert(!s.activity.sustained && !s.acceptWindow(low, false, true));
    assert(s.acceptWindow(evidence({.25f, .23f, .2f, .21f}), false, true));
    assert(!s.acceptWindow(evidence({.02f, .01f}), false, true));

    // A continuous sound below the adaptive gate keeps its original onset.
    TVSpeech quiet;
    quiet.begin(16000, 1, 1, 0);
    int64_t span[4]{};
    for (int i = 0; i < 20 * 320; ++i)
        quiet.append(i % 3 ? .005f : -.005f, false, true, span);
    assert(quiet.voiced == 20 && quiet.firstVoice == 0 && quiet.window.size() == 6400);
    quiet.begin(16000, 1, 1, 2000000);
    assert(quiet.nearFloorRun == 0 && !quiet.voiced);

    // Published overlap must not qualify the next silent window.
    s.activity = measureActivity(pcm, 384 * 320);
    assert(!s.activity.sustained && !s.acceptWindow(low, false, true));
    s.activity = measureActivity(pcm, 365 * 320);
    assert(!s.activity.sustained);
    s.activity = measureActivity(pcm, 364 * 320);
    assert(s.activity.sustained && !s.credibleProbe("This cannot be spoken in that short a time.", "en", .01f, .99f));

    // The original low peak was accompanied by 1.984 seconds of backlog.
    // Skip extra inference under load, never discard uncertain dialogue.
    using Gate = tvspeech::AcousticGate;
    using Decision = Gate::Decision;
    s.window = pcm;
    s.output = pcm.size();
    s.voiced = 384;
    s.activity = measureActivity(pcm, 0);
    s.lastVadPeak = low.peak;
    s.backlogUs = 1984000;
    static int calls, duration, timeout;
    tv_speech_set_classifier(&s, [](const float *, int n, int budget, float *) {
        ++calls;
        timeout = budget;
        duration = n;
        return 0;
    });
    for (auto code : {"auto", "zh", "en", "ja", "ko", "es", "de", "fr", "it"}) {
        s.lang = code;
        assert(s.acceptWindow(low, false, true));
        assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech) && s.weakSpeech);
        assert(std::string_view(tv_speech_gate_reason(&s)) == "review_no_budget" && !calls);
    }

    // Only review the unpublished suffix, once, with a bounded budget.
    s.carriedThrough = 16000;
    s.backlogUs = 500000;
    assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    assert(calls == 1 && duration == 112000 && timeout == 35);
    s.carriedThrough = 0;
    s.backlogUs = 0;
    assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    assert(calls == 2 && duration == 128000 && timeout == 100);
    assert(s.lastGateDecision == Decision::PassUncertain);
    assert(std::string_view(s.gateReason) == "review_unavailable");
    assert(!s.shouldDecode(false, TVSpeech::WindowCheck::Speech) && calls == 2);
    assert(tvspeech::RecognitionPlan::make(0, 8000, 1000, 6900, 3, false).budget == Gate::BudgetTier::Red);

    // A stale, incomplete or mixed event cannot veto the current window.
    s.acousticGate.setAudioEvent(.1f, .92f, .1f, .2f, 7900000);
    assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech) && calls == 3);
    s.acousticGate.setAudioEvent(-1, .92f, .1f, .2f, 8000000);
    assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    s.acousticGate.setAudioEvent(.4f, .92f, .1f, .2f, 8000000);
    assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    assert(s.lastGateDecision == Decision::PassOverBgm);
    s.acousticGate.setAudioEvent(.1f, .55f, .1f, .2f, 8000000);
    assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    assert(s.lastGateDecision == Decision::PassUncertain);
    // Confirmed music must win even if the original sound is sustained.
    tv_speech_set_classifier(&s, [](const float *, int, int, float *scores) {
        ++calls;
        scores[0] = .05f; scores[1] = .92f; scores[2] = .02f; scores[3] = .10f;
        return 1;
    });
    assert(!s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    assert(s.lastGateDecision == Decision::RejectMusicSfx && calls == 4);
    s.output += 16000;
    assert(!s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    assert(s.acousticGate.currentScene() == Gate::SceneState::MusicOrSfxHold && calls == 5);
    s.output += 8000;
    assert(s.shouldDecode(true, TVSpeech::WindowCheck::Speech) && calls == 5);
    // Clear speech exits the hold without asking the music classifier.
    for (size_t i = 0; i < pcm.size(); ++i)
        pcm[i] = (i / 1600 % 2 ? .08f : .01f) * std::sin(.35f * i);
    auto clear = s.acousticGate.decide(pcm, 0, .98f, true, false, true, 9600000, {Gate::BudgetTier::Green, false});
    assert(clear.decision == Decision::PassClean && calls == 5);
    assert(s.acousticGate.currentScene() == Gate::SceneState::CleanSpeech);
    tv_speech_set_classifier(&s, nullptr);

    // A fixed tone can produce confident fabricated text. Its level can
    // change without any independent spectral evidence for speech.
    s.window.resize(8 * 16000);
    for (size_t i = 0; i < s.window.size(); ++i) {
        const double phase = i * 530 * 6.283185307179586 / 16000;
        s.window[i] = .2 * (std::sin(phase) + .45 * std::sin(2 * phase));
    }
    s.activity = measureActivity(s.window, 0);
    assert(s.activity.stationary && s.activity.lowContrast && s.activity.sustained);
    assert(s.acceptWindow(low, false, true));
    assert(!s.shouldDecode(true, TVSpeech::WindowCheck::Speech));
    assert(std::string_view(s.gateReason) == "fixed_tone");
    for (size_t i = 32000; i < 64000; ++i) s.window[i] *= 2;
    assert(isFixedTone(s.window, 0));
    assert(measureActivity(s.window, 0).lowContrast); // 6 dB
    for (size_t i = 32000; i < 64000; ++i) s.window[i] *= 1.5;
    assert(isFixedTone(s.window, 0));
    assert(!measureActivity(s.window, 0).lowContrast); // 9.5 dB
}

static void enhancementTests(const char *vad) {
    TVSpeech s;
    s.begin(16000, 1, 1, 0);
    s.timedPhrases = true;
    s.prerollMs = 10000;
    assert(tv_speech_load_vad_file(&s, vad));
    assert(tv_speech_load_gtcrn_file(&s, "Speech/Models/gtcrn.bin"));
    std::ifstream input("Speech/Diagnostics/es-simple.wav", std::ios::binary);
    input.seekg(44);
    std::vector<int16_t> samples(16000 * 3);
    assert(input.read(reinterpret_cast<char *>(samples.data()), samples.size() * sizeof(int16_t)));
    for (auto v : samples) s.window.push_back(v / 32768.f);
    s.voiced = 150;
    s.output = s.window.size();
    s.carriedThrough = 3200;
    assert(s.speechInWindow(false, true) && s.strongRawTrack());
    const auto original = s.window;
    const auto scores = s.lastVadProbs;
    s.lastGateDecision = tvspeech::AcousticGate::Decision::PassOverBgm;
    std::vector<float> mixed;
    assert(s.selectAudio(true, mixed) == s.window.data() && !s.enhancementUs);
    assert(std::string_view(s.enhancement) == "original_first");
    s.backlogUs = 600000;
    assert(s.selectAudio(true, mixed, 3000) == s.window.data() && !s.enhancementUs);
    s.backlogUs = 0;
    assert(s.selectAudio(false, mixed) == s.window.data() && !s.enhancementUs);
    assert(s.selectAudio(true, mixed, 3000) != s.window.data());
    assert(std::string_view(s.enhancement) == "mixed" && s.enhancementUs > 0);
    assert(s.window == original && s.lastVadProbs == scores);
    assert(mixed.size() == original.size() && mixed != original);
    assert(std::equal(original.begin(), original.begin() + s.carriedThrough, mixed.begin()));
    s.enhanceAfter = s.output + 64000;
    s.begin(48000, 2, 0, 4000000);
    assert(!s.enhanceAfter && s.enhancer);
}

static void speechUnderHum(const char *vad, const char *model) {
    // Fixed project fixture: mono 16 kHz signed PCM, canonical 44-byte WAV header.
    std::ifstream input("Speech/Diagnostics/es-simple.wav", std::ios::binary);
    assert(input);
    input.seekg(44);
    std::vector<int16_t> samples(8 * 16000);
    input.read(reinterpret_cast<char *>(samples.data()), samples.size() * sizeof(int16_t));
    const size_t count = input.gcount() / sizeof(int16_t);
    assert(count > 6 * 16000 && count < samples.size());
    samples.resize((count + 319) / 320 * 320);
    std::vector<double> hum(samples.size());
    double voicePower = 0, humPower = 0;
    for (size_t i = 0; i < samples.size(); ++i) {
        const double phase = i * 60 * 6.283185307179586 / 16000;
        hum[i] = std::sin(phase) + .45 * std::sin(2 * phase);
        humPower += hum[i] * hum[i];
        voicePower += double(samples[i]) * samples[i];
    }
    const double gain = std::sqrt(voicePower / humPower) * std::pow(10., 27. / 20.);
    double peak = 32768;
    for (size_t i = 0; i < samples.size(); ++i)
        peak = std::max(peak, std::abs(samples[i] + gain * hum[i]));
    for (size_t i = 0; i < samples.size(); ++i)
        samples[i] = std::lround((samples[i] + gain * hum[i]) * 32767 / peak);
    samples.resize(samples.size() + 16000);
    std::unique_ptr<TVSpeech> s(tv_speech_open_timed(model, "auto"));
    assert(s && tv_speech_load_vad_file(s.get(), vad));
    assert(!tv_speech_load_gtcrn_file(s.get(), "Speech/Models/missing.bin"));
    assert(tv_speech_load_gtcrn_file(s.get(), "Speech/Models/gtcrn.bin"));
    tv_speech_set_preroll(s.get(), 10000);
    bool recovered = false;
    for (size_t i = 0; i < samples.size(); i += 320) {
        int64_t span[4]{};
        TVSpeechTiming trace{};
        const auto *text = tv_speech_push_traced(s.get(), samples.data() + i, 320, 16000,
            1, 0, 1000000 + i * 1000000 / 16000, 0, span, &trace);
        if (!text) continue;
        assert(std::string_view(tv_speech_language(s.get())) == "es");
        assert(s->lang == "auto");
        if (trace.vad_reason && std::string_view(trace.vad_reason) == "sustained_audio" &&
            trace.vad_peak_milli < 450 && std::string_view(text).find("Luna") != std::string_view::npos)
            recovered = true;
    }
    assert(recovered);
}

int main(int argc, char **argv) {
    scheduleTests();
    publicationTests();
    sustainedAudioTests();
    if (argc > 1) enhancementTests(argv[1]);
    if (argc > 2) speechUnderHum(argv[1], argv[2]);
    const float missing = std::numeric_limits<float>::quiet_NaN();
    assert(probabilityMilli(missing) == -1 && probabilityMilli(.909f) == 909);
    // Preserve normal speech criteria, including the existing no-model fallback.
    const auto quiet = evidence({.31f, .32f, .41f, .33f, .35f, .32f, .33f, .34f});
    assert(quiet.sustainedSpeech() && !quiet.permits(false));
    assert(!evidence({.41f, .32f, .32f, missing, .38f, .36f, .32f, .32f}).sustainedSpeech());
    assert(!evidence({.31f, .32f, .32f, .32f, .33f, .33f, .32f, .32f}).sustainedSpeech());
    assert(evidence({}).permits(false));
    assert(!evidence({missing, missing}).permits(true));
    assert(!evidence({.9f}).permits(false));
    assert(!evidence({.5f, .5f}).permits(false));
    assert(evidence({.7f, .45f}).permits(false));
    assert(evidence({.45f, .45f, .45f}).permits(false));
    assert(!evidence({.9f, .9f, .9f, .1f}, 3).permits(false));
    assert(!evidence({.99f, .8f, missing, .91f, .8f}).permits(true));
    assert(!evidence({.99f, .05f, .8f, .8f, .8f, .8f}).permits(true));
    assert(!evidence({.9f, .95f, .8f, .8f}, 1).permits(true));
    assert(evidence({.7f, .7f, .7f, .9f}).permits(true));
    assert(evidence({.9f, .7f, .7f, .7f}).permits(true));

    assert(TVSpeech::plausibleShortReply("Yes.", .08f, .68f));
    assert(!TVSpeech::plausibleShortReply("Yes.", .60f, .9f));
    assert(!TVSpeech::plausibleShortReply("Yes.", .05f, .20f));
    assert(!TVSpeech::plausibleShortReply("[music]", .05f, .99f));
    assert(!TVSpeech::plausibleShortReply("...", .05f, .99f));
    assert(!TVSpeech::plausibleShortReply("Many unrelated words.", .05f, .99f));

    TVSpeech s;
    TVSpeechTiming trace{};
    s.timing = &trace;
    s.timedPhrases = true;
    s.begin(16000, 1, 1, 123000);
    s.window.resize(16000);
    s.output = 16000;
    s.voiced = 8;
    s.quiet = 30;
    tv_speech_set_preroll(&s, 8000);
    s.lang = "auto";
    assert(!s.shortReplyCandidate(true));
    s.lang = "ja";
    assert(s.shortReplyCandidate(true) && !s.shortReplyCandidate(false));
    // Without Silero the previous 240 ms floor stays in force.
    assert(!s.shouldDecode(true));
    assert(std::string_view(trace.vad_reason) == "short_no_vad");
    assert(trace.window_start_us == 123000 && trace.trigger_us == 1123000);
    assert(trace.quiet_ms == 600 && trace.voiced_ms == 160 && trace.final);
    assert(trace.vad_peak_milli == -1 && !trace.vad_skipped && !trace.inference_us);
    s.voiced = 12;
    assert(!s.shouldDecode(true));
    assert(std::string_view(trace.vad_reason) == "silence" && !trace.vad_us);
    for (int i = 0; i < 12 * 320; ++i) s.window[i] = .03f * std::sin(.37f * i);
    assert(s.shouldDecode(true));
    trace = {};
    s.voiced = 5;
    assert(!s.shortReplyCandidate(true));
    s.voiced = 6;
    assert(s.shortReplyCandidate(true));
    s.voiced = 11;
    assert(s.shortReplyCandidate(true));
    s.backlogUs = 600000;
    assert(!s.shortReplyCandidate(true));
    s.backlogUs = 0;
    tv_speech_set_preroll(&s, 0);
    assert(s.shortReplyCandidate(true));
    tv_speech_set_preroll(&s, 10000);
    s.carriedThrough = 512;
    assert(!s.shortReplyCandidate(true));
    s.carriedThrough = 0;
    s.committedEnd = 512;
    assert(!s.shortReplyCandidate(true));
    s.committedEnd = 0;
    s.quiet = 29;
    assert(!s.shortReplyCandidate(true));
    s.quiet = 34;
    if (argc > 1) {
        assert(tv_speech_load_vad_file(&s, argv[1]));
        // A brief tone should be rejected by the short reply probe.
        std::fill(s.window.begin() + 8 * 320, s.window.end(), 0.f);
        assert(!s.shouldDecode(true));
        assert(std::string_view(trace.vad_reason) == "short_weak");
        assert(trace.vad_frames > 0 && trace.vad_skipped == 1 && trace.vad_peak_milli >= 0);
        assert(s.nextShortProbe == 0);
        s.nextShortProbe = s.output + 8000;
        assert(!s.shouldDecode(true));
        assert(std::string_view(trace.vad_reason) == "short_cooldown");
        assert(trace.vad_skipped == 1 && trace.inference_us == 0);
        s.voiced = 12;
        // A Japanese hard-gap probe and a full-window decision share a
        // single Silero call. It must still report the original scores.
        auto check = TVSpeech::WindowCheck::Unchecked;
        int64_t span[4]{};
        assert(!s.recoverAtSilence(span, check));
        assert(check == TVSpeech::WindowCheck::Rejected);
        auto cost = trace.vad_us;
        assert(!s.shouldDecode(true, check));
        assert(trace.vad_us == cost && trace.vad_frames > 0);
        assert(std::string_view(trace.vad_reason) == "below_threshold");
        assert(trace.vad_skipped == 2);
    }
    s.begin(16000, 1, 1, 9000000);
    assert(!s.nextShortProbe);
    float silence[320]{};
    int64_t result[4]{};
    assert(!tv_speech_push_traced(&s, silence, 320, 16000, 1, 1, 9000000, 0, result, &trace));
    assert(!trace.vad_reason && !trace.asr_reason && !trace.vad_skipped);
    assert(trace.vad_peak_milli == -1 && trace.asr_confidence_milli == -1 && !s.timing);
}
