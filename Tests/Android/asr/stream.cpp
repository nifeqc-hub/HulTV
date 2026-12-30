// Test-only backend for the synthetic A8 loopback fixture. One runtime per APK.
#include <jni.h>
#include <android/log.h>
#include <atomic>
#include <array>
#include <algorithm>
#include <cmath>
#include <cstring>
#include <string>
#include <vector>
#include <memory>
#include "../../../Speech/AcousticGate.hpp"
#ifdef MOON
#include "moonshine-c-api.h"
#else
#include "c-api.h"
#ifndef ZIP_THREADS
#define ZIP_THREADS 2
#endif
#ifndef ZIP_TAIL_SECONDS
#define ZIP_TAIL_SECONDS 0.5
#endif
#endif

struct TVSpeech {
    std::atomic<bool> cancelled{false};
    tvspeech::AcousticGate acousticGate;
    tvspeech::SpeechPace pace;
    int nearFloorRun = 0;
    int64_t committedEnd = 0;
    int64_t first = -1, last = 0, next = 0;
    // Same resampler, PTS discontinuity checks and activity test as A7.
#include "front.inc"
#ifdef MOON
    int model = -1, stream = -1;
    uint64_t committed = 0;
    ~TVSpeech() {
        if (stream >= 0) moonshine_free_stream(model, stream);
        if (model >= 0) moonshine_free_transcriber(model);
    }
    bool open(const std::string& root) {
        model = moonshine_load_transcriber_from_files(root.c_str(),
            MOONSHINE_MODEL_ARCH_TINY_STREAMING, nullptr, 0, MOONSHINE_HEADER_VERSION);
        if (model < 0) __android_log_print(6,"AudioPath","Moonshine load %d",model);
        return model >= 0;
    }
    bool reset() {
        committed = 0;
        if (stream >= 0) moonshine_free_stream(model, stream);
        stream = moonshine_create_stream(model, 0);
        return stream >= 0 && moonshine_start_stream(model, stream) == 0;
    }
    bool decode(bool &final) {
        if (moonshine_transcribe_add_audio_to_stream(model,stream,window.data(),window.size(),16000,0)) {
            cancelled = true;
            return false;
        }
        if (output < next) return false;
        next = output + 8000;
        transcript_t *t = nullptr;
        if (moonshine_transcribe_stream(model,stream,0,&t) || !t || !t->line_count) return false;
        // The API returns all lines. A single update can finish the previous
        // line and begin another. The short-fixture JNI accepts one cue per
        // packet, so retain the entire uncommitted prefix until it is final.
        bool changed = false;
        std::string pending;
        final = true;
        for (uint64_t i = committed; i < t->line_count; ++i) {
            const auto &line = t->lines[i];
            changed |= line.is_updated != 0;
            final &= line.is_complete != 0;
            if (!line.text || !*line.text) continue;
            if (!pending.empty()) pending += ' ';
            pending += line.text;
        }
        if (!changed || pending.empty()) return false;
        if (t->line_count > committed + 1)
            __android_log_print(4,"AudioPath","pendingLines=%llu",
                                (unsigned long long)(t->line_count - committed));
        if (final) committed = t->line_count;
        text = std::move(pending);
        return true;
    }
#else
    const SherpaOnnxOnlineRecognizer *model = nullptr;
    const SherpaOnnxOnlineStream *stream = nullptr;
    ~TVSpeech() {
        if (stream) SherpaOnnxDestroyOnlineStream(stream);
        if (model) SherpaOnnxDestroyOnlineRecognizer(model);
    }
    bool open(const std::string& root) {
        SherpaOnnxOnlineRecognizerConfig cfg{};
        std::string encoder=root+"/encoder.onnx", decoder=root+"/decoder.onnx",
                    joiner=root+"/joiner.onnx", tokens=root+"/tokens.txt";
        cfg.feat_config.sample_rate=16000;
        cfg.feat_config.feature_dim=80;
        cfg.model_config.transducer.encoder=encoder.c_str();
        cfg.model_config.transducer.decoder=decoder.c_str();
        cfg.model_config.transducer.joiner=joiner.c_str();
        cfg.model_config.tokens=tokens.c_str();
        cfg.model_config.num_threads=ZIP_THREADS;
        cfg.model_config.provider="cpu";
        cfg.decoding_method="greedy_search";
        cfg.enable_endpoint=1;
        cfg.rule1_min_trailing_silence=2.4;
        cfg.rule2_min_trailing_silence=ZIP_TAIL_SECONDS;
        cfg.rule3_min_utterance_length=12;
        model = SherpaOnnxCreateOnlineRecognizer(&cfg);
        return model != nullptr;
    }
    bool reset() {
        if (stream) SherpaOnnxDestroyOnlineStream(stream);
        stream = SherpaOnnxCreateOnlineStream(model);
        return stream != nullptr;
    }
    bool decode(bool &final) {
        SherpaOnnxOnlineStreamAcceptWaveform(stream,16000,window.data(),window.size());
        if (!SherpaOnnxIsOnlineStreamReady(model,stream)) return false;
        do {
            SherpaOnnxDecodeOnlineStream(model,stream);
        } while (!cancelled && SherpaOnnxIsOnlineStreamReady(model,stream));
        const auto *r = SherpaOnnxGetOnlineStreamResult(model,stream);
        text = r && r->text ? r->text : "";
        if (r) SherpaOnnxDestroyOnlineRecognizerResult(r);
        final = SherpaOnnxOnlineStreamIsEndpoint(model,stream);
        if (final) SherpaOnnxOnlineStreamReset(model,stream);
        return !text.empty();
    }
#endif
    void begin(int hz, int count, int type, int64_t us) {
        acousticGate.reset();
        pace = {};
        nearFloorRun = 0;
        first=-1; last=next=0;
        init(hz,count,type,us);
        if (!reset()) cancelled=true;
    }
    bool append(float y, bool, bool outputAvailable, int64_t *span) {
        if (cancelled) return false;
        ++output;
        window.push_back(y);
        if (window.size()<320) return false;
        if (speechCandidate()) {
            if (first<0) first=output-320;
            last=output;
        }
        bool final=false;
        bool changed=decode(final);
        window.clear();
        if (!changed || first<0 || last<=first || cancelled) return false;
        // The fixture JNI returns one cue per input packet.
        if (!outputAvailable) return false;
        span[0]=origin+first*1000000/16000;
        span[1]=origin+last*1000000/16000;
        span[2]=++revision;
        span[3]=final;
        if (final) { first=-1; revision=0; }
        return true;
    }
};
extern "C" JNIEXPORT jlong JNICALL Java_local_beck_iptv_SpeechCaptions_streaming(
        JNIEnv *env, jclass, jstring path) {
    auto s=std::make_unique<TVSpeech>();
    const char *p=env->GetStringUTFChars(path,nullptr);
    if (!p) return 0;
    bool ok=s->open(p);
    env->ReleaseStringUTFChars(path,p);
    return ok ? reinterpret_cast<jlong>(s.release()) : 0;
}
void tv_speech_cancel(TVSpeech* s) { if (s) s->cancelled=true; }
void tv_speech_close(TVSpeech* s) { delete s; }
const char *tv_speech_last_split_reason(const TVSpeech*) { return "stream"; }
int tv_speech_cue_grade(const TVSpeech*) { return 0; }
int64_t tv_speech_phrase_onset(const TVSpeech*) { return 0; }
int tv_speech_last_pause_ms(const TVSpeech*) { return 0; }
uint64_t tv_speech_last_speaker(const TVSpeech*) { return 0; }
extern "C" JNIEXPORT jstring JNICALL Java_local_beck_iptv_SpeechCaptions_detected(
        JNIEnv *env, jclass, jlong) { return env->NewStringUTF("auto"); }
// The streaming fixture exposes one result per call and no committed queue.
const char *tv_speech_retry_prepared(TVSpeech*, int64_t*) { return nullptr; }
const char *tv_speech_pop_ready(TVSpeech*, int64_t*) { return nullptr; }
#include "push.inc"
