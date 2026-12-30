// Host-only, whole-clip ASR. No application VAD, prompt, caption gate or DTW.
#include "whisper.h"
#include <cstdint>
#include <string>
#include <vector>

extern "C" whisper_context *clip_open(const char *model, int layers, bool metal) {
    auto o = whisper_context_default_params();
    o.use_gpu = metal;
    o.flash_attn = true;
    auto *ctx = whisper_init_from_file_with_params(model, o);
    if (ctx && (whisper_model_n_text_layer(ctx) != layers ||
                whisper_model_n_mels(ctx) != 128 || whisper_model_n_audio_layer(ctx) != 32)) {
        whisper_free(ctx);
        return nullptr;
    }
    return ctx;
}

extern "C" const char *clip_decode(whisper_context *ctx, const int16_t *pcm, int count,
                                   const char *language, float *no_speech, const char **detected) {
    if (!ctx || !pcm || count <= 0 || count > 30 * 16000) return nullptr;
    std::vector<float> audio(count);
    for (int i = 0; i < count; ++i) audio[i] = pcm[i] / 32768.f;
    auto p = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    p.n_threads = 4;
    p.greedy.best_of = 1;
    p.temperature = p.temperature_inc = 0;
    p.no_context = p.single_segment = p.no_timestamps = true;
    p.suppress_blank = p.suppress_nst = true;
    p.translate = false;
    p.print_realtime = p.print_progress = p.print_timestamps = p.print_special = false;
    p.language = language;
    // Keep raw outputs, including false positives on non-speech. Do not
    // substitute these rates for false captions produced by the full app.
    p.no_speech_thold = 1.f;
    p.max_tokens = 128;
    if (whisper_full(ctx, p, audio.data(), count)) return nullptr;
    const int id = whisper_full_lang_id(ctx);
    *detected = id < 0 ? nullptr : whisper_lang_str(id);
    *no_speech = -1;
    static thread_local std::string text;
    text.clear();
    for (int i = 0; i < whisper_full_n_segments(ctx); ++i) {
        text += whisper_full_get_segment_text(ctx, i);
        if (!i) *no_speech = whisper_full_get_segment_no_speech_prob(ctx, i);
    }
    return text.c_str();
}

extern "C" void clip_close(whisper_context *ctx) { whisper_free(ctx); }
