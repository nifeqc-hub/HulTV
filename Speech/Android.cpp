#include "Recognizer.h"
#include "GgufAsr.h"
#include <jni.h>
#include <android/asset_manager_jni.h>
#include <algorithm>
#include <cinttypes>
#include <cstdio>
#include <cstring>
#include <vector>

static const char *speechLanguage(jint language) {
    static const char *languages[] = {"zh", "en", "ja", "es", "ko", "de", "fr", "it", "auto"};
    if (language < 0 || static_cast<size_t>(language) >= sizeof(languages) / sizeof(*languages)) return nullptr;
    return languages[language];
}

extern "C" JNIEXPORT jlong JNICALL Java_local_beck_iptv_SpeechCaptions_frontend(
        JNIEnv *, jclass, jint language, jboolean timed) {
    const char *lang = speechLanguage(language);
    if (!lang) return 0;
    return reinterpret_cast<jlong>(tv_speech_frontend(lang, timed));
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_setPreviewClock(
        JNIEnv *, jclass, jlong handle, jlong clockUs) {
    tv_speech_set_caption_context(reinterpret_cast<TVSpeech *>(handle), clockUs, 0);
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_setPreroll(
        JNIEnv *, jclass, jlong handle, jint milliseconds) {
    tv_speech_set_preroll(reinterpret_cast<TVSpeech *>(handle), milliseconds);
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_attachAudioAssets(
        JNIEnv *env, jclass, jlong handle, jobject manager) {
    if (handle && manager)
        tv_speech_attach_audio_assets(reinterpret_cast<TVSpeech *>(handle), AAssetManager_fromJava(env, manager));
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_translationCost(
        JNIEnv *, jclass, jlong handle, jlong generation, jint milliseconds) {
    tv_speech_translation_cost(reinterpret_cast<TVSpeech *>(handle), generation, milliseconds);
}

extern "C" JNIEXPORT jstring JNICALL Java_local_beck_iptv_SpeechCaptions_detected(
        JNIEnv *env, jclass, jlong handle) {
    return env->NewStringUTF(tv_speech_language(reinterpret_cast<TVSpeech *>(handle)));
}

extern "C" JNIEXPORT jint JNICALL Java_local_beck_iptv_SpeechCaptions_voicedMs(
        JNIEnv *, jclass, jlong handle) {
    return tv_speech_voiced_ms(reinterpret_cast<TVSpeech *>(handle));
}

extern "C" JNIEXPORT jboolean JNICALL Java_local_beck_iptv_SpeechCaptions_loadFile(
        JNIEnv *env, jclass, jlong handle, jbyteArray path, jint preset) {
    if (!handle || !path) return 0;
    std::vector<char> file(env->GetArrayLength(path) + 1, 0);
    env->GetByteArrayRegion(path, 0, file.size() - 1, reinterpret_cast<jbyte *>(file.data()));
    if (env->ExceptionCheck()) return 0;
    return tv_speech_load_file(reinterpret_cast<TVSpeech *>(handle), file.data(), preset) != 0;
}

extern "C" JNIEXPORT jlong JNICALL Java_local_beck_iptv_SpeechCaptions_preloadFile(
        JNIEnv *env, jclass, jbyteArray path, jint language, jboolean timed, jint preset) {
    const char *lang = speechLanguage(language);
    if (!path || !lang) return 0;
    std::vector<char> file(env->GetArrayLength(path) + 1, 0);
    env->GetByteArrayRegion(path, 0, file.size() - 1, reinterpret_cast<jbyte *>(file.data()));
    if (env->ExceptionCheck()) return 0;
    return reinterpret_cast<jlong>(tv_speech_open_preset(
        file.data(), lang, timed ? 1 : 0, preset));
}

extern "C" JNIEXPORT jboolean JNICALL Java_local_beck_iptv_SpeechCaptions_attachPreloaded(
        JNIEnv *, jclass, jlong handle, jlong preloaded) {
    return tv_speech_attach_preloaded(
        reinterpret_cast<TVSpeech *>(handle),
        reinterpret_cast<TVSpeech *>(preloaded)) != 0;
}

extern "C" JNIEXPORT jboolean JNICALL Java_local_beck_iptv_SpeechCaptions_loadVadFile(
        JNIEnv *env, jclass, jlong handle, jbyteArray path) {
    if (!handle || !path) return 0;
    std::vector<char> file(env->GetArrayLength(path) + 1, 0);
    env->GetByteArrayRegion(path, 0, file.size() - 1, reinterpret_cast<jbyte *>(file.data()));
    if (env->ExceptionCheck()) return 0;
    return tv_speech_load_vad_file(reinterpret_cast<TVSpeech *>(handle), file.data()) != 0;
}

// Only summarize windows that reached a decision. Ordinary PCM pushes
// allocate no Java objects. Reasons are fixed native labels, never transcripts.
static const char *pushAudio(JNIEnv *env, jobjectArray decision, TVSpeech *speech, const void *pcm,
        jint frames, jint rate, jint channels, jboolean floating, jlong pts, jlong backlog, int64_t *result) {
    if (!decision) return tv_speech_push(speech, pcm, frames, rate, channels, floating, pts, backlog, result);
    TVSpeechTiming t{};
    auto text = tv_speech_push_traced(speech, pcm, frames, rate, channels, floating, pts, backlog, result, &t);
    if (!t.asr_reason || !env->GetArrayLength(decision)) return text;
    const auto score = tv_speech_score(speech);
    char line[1280];
    std::snprintf(line, sizeof(line),
        "window_start_us=%" PRId64 " trigger_us=%" PRId64 " final_window=%d voiced_ms=%d quiet_ms=%d"
        " vad_reason=%s vad_peak_milli=%d vad_run_frames=%d vad_frames=%d vad_skipped=%d"
        " gate_reason=%s review_us=%" PRId64 " schedule=%s attempts=%d"
        " enhancement_model=%s enhancement=%s enhancement_us=%" PRId64
        " content_tokens=%d weak_tokens=%d content_mean_milli=%d geometric_milli=%d"
        " asr_grade=%d word_units=%d word_geometric_milli=%d word_p20_milli=%d"
        " aligned_units=%d vad_hits=%d max_stall=%d accepted_segments=%d rejected_segments=%d"
        " worst_segment_milli=%d rejection=%s"
        " asr_reason=%s asr_no_speech_milli=%d asr_confidence_milli=%d inference_us=%" PRId64,
        t.window_start_us, t.trigger_us, t.final, t.voiced_ms, t.quiet_ms, t.vad_reason ? t.vad_reason : "-",
        t.vad_peak_milli, t.vad_run_frames, t.vad_frames, t.vad_skipped,
        tv_speech_gate_reason(speech) ? tv_speech_gate_reason(speech) : "-", tv_speech_review_us(speech),
        tv_speech_schedule(speech) ? tv_speech_schedule(speech) : "-", tv_speech_attempts(speech),
        tv_speech_enhancement_model(speech) ? tv_speech_enhancement_model(speech) : "-",
        tv_speech_enhancement(speech) ? tv_speech_enhancement(speech) : "-", tv_speech_enhancement_us(speech),
        score.content_tokens, score.weak_tokens, score.mean_milli, score.geometric_milli,
        score.grade, score.units, score.word_geometric_milli, score.p20_milli,
        score.aligned, score.vad_hits, score.max_stall, score.accepted_segments, score.rejected_segments,
        score.worst_segment_milli, score.rejection ? score.rejection : "-",
        t.asr_reason, t.asr_no_speech_milli, t.asr_confidence_milli, t.inference_us);
    if (auto summary = env->NewStringUTF(line)) env->SetObjectArrayElement(decision, 0, summary);
    return text;
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_close(
        JNIEnv *, jclass, jlong handle) {
    tv_speech_close(reinterpret_cast<TVSpeech *>(handle));
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_cancel(
        JNIEnv *, jclass, jlong handle) {
    tv_speech_cancel(reinterpret_cast<TVSpeech *>(handle));
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_setExternal(
        JNIEnv *, jclass, jlong handle, jboolean enabled) {
    tv_speech_set_external(reinterpret_cast<TVSpeech *>(handle), enabled);
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_externalCost(
        JNIEnv *, jclass, jlong handle, jlong elapsedUs) {
    tv_speech_external_cost(reinterpret_cast<TVSpeech *>(handle), elapsedUs);
}

extern "C" JNIEXPORT jfloatArray JNICALL Java_local_beck_iptv_SpeechCaptions_preparedWindow(
        JNIEnv *env, jclass, jlong handle) {
    int count = 0;
    auto pcm = tv_speech_window(reinterpret_cast<TVSpeech *>(handle), &count);
    if (!pcm) return nullptr;
    auto out = env->NewFloatArray(count);
    if (out) env->SetFloatArrayRegion(out, 0, count, pcm);
    return out;
}

static jbyteArray cueBytes(JNIEnv *env, TVSpeech *speech, jlongArray span,
                           const char *text, const int64_t result[4]) {
    if (!text) return nullptr;
    auto size = std::strlen(text);
    auto out = env->NewByteArray(size);
    if (out) {
        const char *split = tv_speech_last_split_reason(speech);
        const jlong values[] = {result[0], result[1], result[2], result[3],
                tv_speech_phrase_onset(speech), tv_speech_last_pause_ms(speech),
                static_cast<jlong>(tv_speech_last_speaker(speech)), tv_speech_cue_grade(speech),
                std::strcmp(split, "window_short_pause") == 0 ? 2 : std::strcmp(split, "window_limit") == 0};
        const jsize capacity = env->GetArrayLength(span);
        const jsize outLen = std::min(capacity, static_cast<jsize>(sizeof(values) / sizeof(values[0])));
        env->SetLongArrayRegion(span, 0, outLen, values);
        env->SetByteArrayRegion(out, 0, size, reinterpret_cast<const jbyte *>(text));
    }
    return out;
}

extern "C" JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_SpeechCaptions_retryPrepared(
        JNIEnv *env, jclass, jlong handle, jlongArray span) {
    if (!handle || !span || env->GetArrayLength(span) < 5) return nullptr;
    auto speech = reinterpret_cast<TVSpeech *>(handle);
    int64_t result[4]{};
    auto text = tv_speech_retry_prepared(speech, result);
    return cueBytes(env, speech, span, text, result);
}

extern "C" JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_SpeechCaptions_decodeExternalWindow(
        JNIEnv *env, jclass, jlong handle, jfloatArray pcm, jlong startUs, jlong onsetUs,
        jint pauseMs, jboolean windowLimit, jlongArray span) {
    if (!handle || !pcm || !span || env->GetArrayLength(span) < 5) return nullptr;
    const jsize samples = env->GetArrayLength(pcm);
    if (samples <= 0) return nullptr;
    auto *data = env->GetFloatArrayElements(pcm, nullptr);
    if (!data) return nullptr;
    auto speech = reinterpret_cast<TVSpeech *>(handle);
    int64_t result[4]{};
    auto text = tv_speech_decode_external_window(
        speech, data, static_cast<int>(samples),
        static_cast<int64_t>(startUs), static_cast<int64_t>(onsetUs),
        static_cast<int>(pauseMs), windowLimit ? 1 : 0, result);
    env->ReleaseFloatArrayElements(pcm, data, JNI_ABORT);
    return cueBytes(env, speech, span, text, result);
}

extern "C" JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_SpeechCaptions_popReady(
        JNIEnv *env, jclass, jlong handle, jlongArray span) {
    if (!handle || !span || env->GetArrayLength(span) < 5) return nullptr;
    auto speech = reinterpret_cast<TVSpeech *>(handle);
    int64_t result[4]{};
    auto text = tv_speech_pop_ready(speech, result);
    return cueBytes(env, speech, span, text, result);
}

extern "C" JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_SpeechCaptions_push(
        JNIEnv *env, jclass, jlong handle, jbyteArray pcm, jint frames, jint rate, jint channels,
        jboolean floating, jlong pts, jlong backlog, jlongArray span, jobjectArray decision) {
    if (!handle || !pcm || !span || frames < 1 || frames > 48000 || channels < 1 || channels > 8 ||
        pts < 0 || pts > INT64_MAX/2 || env->GetArrayLength(span) < 5 ||
        env->GetArrayLength(pcm) != frames * channels * (floating ? 4 : 2)) return nullptr;
    try {
        // No Java array stays pinned while the acoustic model runs.
        thread_local std::vector<jbyte> block;
        block.resize(static_cast<size_t>(env->GetArrayLength(pcm)));
        env->GetByteArrayRegion(pcm, 0, static_cast<jsize>(block.size()), block.data());
        if (env->ExceptionCheck()) return nullptr;
        int64_t result[4]{};
        auto speech = reinterpret_cast<TVSpeech *>(handle);
        auto text = pushAudio(env, decision, speech, block.data(), frames,
                                   rate, channels, floating, pts, backlog, result);
        return cueBytes(env, speech, span, text, result);
    } catch (...) {
        return nullptr;
    }
}

extern "C" JNIEXPORT jboolean JNICALL Java_local_beck_iptv_GgufAsrClient_nativeAvailable(
        JNIEnv *, jclass) {
    return tv_gguf_asr_available() != 0;
}

extern "C" JNIEXPORT jlong JNICALL Java_local_beck_iptv_GgufAsrClient_nativeOpen(
        JNIEnv *env, jclass, jstring modelPath, jstring mmprojPath, jint nThreads) {
    if (!modelPath || !mmprojPath) return 0;
    const char *m = env->GetStringUTFChars(modelPath, nullptr);
    const char *p = env->GetStringUTFChars(mmprojPath, nullptr);
    TVGgufAsr *handle = (m && p) ? tv_gguf_asr_open(m, p, nThreads) : nullptr;
    if (m) env->ReleaseStringUTFChars(modelPath, m);
    if (p) env->ReleaseStringUTFChars(mmprojPath, p);
    return reinterpret_cast<jlong>(handle);
}

extern "C" JNIEXPORT jstring JNICALL Java_local_beck_iptv_GgufAsrClient_nativeTranscribe(
        JNIEnv *env, jclass, jlong handle, jfloatArray pcm16k, jint nSamples,
        jstring languageHint, jint timeoutMs) {
    if (!handle || !pcm16k || nSamples <= 0) return nullptr;
    const jsize arrLen = env->GetArrayLength(pcm16k);
    if (nSamples > arrLen) return nullptr;
    try {
        std::vector<float> buf(static_cast<size_t>(nSamples));
        env->GetFloatArrayRegion(pcm16k, 0, nSamples, buf.data());
        if (env->ExceptionCheck()) return nullptr;
        const char *lang = languageHint ? env->GetStringUTFChars(languageHint, nullptr) : nullptr;
        const char *res = tv_gguf_asr_transcribe(
                reinterpret_cast<TVGgufAsr *>(handle), buf.data(), nSamples, lang, timeoutMs);
        if (lang) env->ReleaseStringUTFChars(languageHint, lang);
        return res ? env->NewStringUTF(res) : nullptr;
    } catch (...) {
        return nullptr;
    }
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_GgufAsrClient_nativeCancel(
        JNIEnv *, jclass, jlong handle) {
    tv_gguf_asr_cancel(reinterpret_cast<TVGgufAsr *>(handle));
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_GgufAsrClient_nativeClose(
        JNIEnv *, jclass, jlong handle) {
    tv_gguf_asr_close(reinterpret_cast<TVGgufAsr *>(handle));
}
