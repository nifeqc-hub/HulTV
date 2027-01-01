// Local GGUF multimodal audio ASR (Rumble 2 Flash / Qwen3-ASR 0.6B via llama.cpp libmtmd).
// Serialized by the caller; on tvOS callers must also hold AIMetalGate when sharing GPU.
#include "GgufAsr.h"

#ifdef TVS_GGUF_ASR
#include "llama.h"
#include "mtmd.h"
#include "mtmd-helper.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstring>
#include <mutex>
#include <new>
#include <string>
#include <vector>
#ifdef __APPLE__
#include <TargetConditionals.h>
#endif

using GgufClock = std::chrono::steady_clock;

struct TVGgufAsr {
    llama_model *model = nullptr;
    llama_context *ctx = nullptr;
    mtmd_context *mtmd = nullptr;
    llama_sampler *sampler = nullptr;
    std::atomic<bool> cancelled{false};
    GgufClock::time_point deadline = GgufClock::time_point::max();
    std::string output;

    ~TVGgufAsr() {
        if (sampler) llama_sampler_free(sampler);
        if (mtmd) mtmd_free(mtmd);
        if (ctx) llama_free(ctx);
        if (model) llama_model_free(model);
    }

    static bool abortCb(void *ptr) {
        auto &self = *static_cast<TVGgufAsr *>(ptr);
        return self.cancelled.load() || GgufClock::now() >= self.deadline;
    }

    bool open(const char *modelPath, const char *mmprojPath, int nThreads) {
        if (!modelPath || !mmprojPath) return false;
        static std::once_flag once;
        std::call_once(once, [] { llama_backend_init(); });

        auto mparams = llama_model_default_params();
#if defined(__APPLE__) && !TARGET_OS_SIMULATOR
        mparams.n_gpu_layers = 99;
#else
        mparams.n_gpu_layers = 0;
#endif
        model = llama_model_load_from_file(modelPath, mparams);
        if (!model) return false;

        auto cparams = llama_context_default_params();
        cparams.n_ctx = 1024;
        cparams.n_batch = 512;
        cparams.n_ubatch = 128;
        cparams.type_k = GGML_TYPE_Q8_0;
        cparams.type_v = GGML_TYPE_Q8_0;
        cparams.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_AUTO;
        cparams.n_threads = cparams.n_threads_batch = std::max(1, std::min(6, nThreads));
        cparams.abort_callback = abortCb;
        cparams.abort_callback_data = this;
        ctx = llama_init_from_model(model, cparams);
        if (!ctx) return false;

        auto aparams = mtmd_context_params_default();
#if defined(__APPLE__) && !TARGET_OS_SIMULATOR
        aparams.use_gpu = true;
#else
        aparams.use_gpu = false;
#endif
        aparams.n_threads = cparams.n_threads;
        aparams.print_timings = false;
        aparams.warmup = false;
        mtmd = mtmd_init_from_file(mmprojPath, model, aparams);
        if (!mtmd || !mtmd_support_audio(mtmd)) return false;

        sampler = llama_sampler_init_greedy();
        return sampler != nullptr;
    }

    const char *transcribe(const float *pcm16k, int nSamples, const char *languageHint, int timeoutMs) {
        if (!ctx || !mtmd || !sampler || !pcm16k || nSamples <= 0) return nullptr;
        cancelled.store(false);
        deadline = GgufClock::now() + std::chrono::milliseconds(std::max(1000, timeoutMs));
        output.clear();

        llama_memory_clear(llama_get_memory(ctx), true);
        llama_sampler_reset(sampler);

        mtmd_bitmap *bitmap = mtmd_bitmap_init_from_audio(static_cast<size_t>(nSamples), pcm16k);
        if (!bitmap) return nullptr;

        char archBuf[32]{};
        llama_model_meta_val_str(model, "general.architecture", archBuf, sizeof(archBuf));
        const bool isQwen = std::strncmp(archBuf, "qwen", 4) == 0;
        const bool isMistral = std::strstr(archBuf, "mistral") != nullptr || std::strstr(archBuf, "voxtral") != nullptr;

        std::string prompt;
        if (isQwen) {
            prompt = "<|im_start|>user\n";
            prompt += mtmd_default_marker();
            prompt += "<|im_end|>\n<|im_start|>assistant\n";
            if (languageHint && languageHint[0] && std::strcmp(languageHint, "auto") != 0) {
                prompt += "language ";
                if (std::strncmp(languageHint, "zh", 2) == 0) prompt += "Chinese";
                else if (std::strcmp(languageHint, "en") == 0) prompt += "English";
                else if (std::strcmp(languageHint, "ja") == 0) prompt += "Japanese";
                else if (std::strcmp(languageHint, "es") == 0) prompt += "Spanish";
                else if (std::strcmp(languageHint, "ko") == 0) prompt += "Korean";
                else if (std::strcmp(languageHint, "fr") == 0) prompt += "French";
                else if (std::strcmp(languageHint, "de") == 0) prompt += "German";
                else if (std::strcmp(languageHint, "it") == 0) prompt += "Italian";
                else prompt += languageHint;
                prompt += "<asr_text>";
            }
        } else if (isMistral) {
            prompt = "[INST]";
            prompt += mtmd_default_marker();
            prompt += "Transcribe the audio.[/INST]";
        } else {
            prompt = "<|im_start|>user\n";
            prompt += mtmd_default_marker();
            prompt += "\nTranscribe the audio.<|im_end|>\n<|im_start|>assistant\n";
        }

        mtmd_input_text text{};
        text.text = prompt.c_str();
        text.text_len = prompt.size();
        text.add_special = true;
        text.parse_special = true;

        mtmd_input_chunks *chunks = mtmd_input_chunks_init();
        if (!chunks) {
            mtmd_bitmap_free(bitmap);
            return nullptr;
        }
        const mtmd_bitmap *bitmaps[1] = { bitmap };
        int32_t tokRes = mtmd_tokenize(mtmd, chunks, &text, bitmaps, 1);
        mtmd_bitmap_free(bitmap);
        if (tokRes != 0) {
            mtmd_input_chunks_free(chunks);
            return nullptr;
        }

        llama_pos nPast = 0;
        int32_t evalRes = mtmd_helper_eval_chunks(mtmd, ctx, chunks, nPast, 0, 512, true, &nPast);
        mtmd_input_chunks_free(chunks);
        if (evalRes != 0 || abortCb(this)) return nullptr;

        const auto *vocab = llama_model_get_vocab(model);
        constexpr int maxTokens = 128;
        char pieceBuf[128];
        llama_batch_ext *batch = llama_batch_ext_init(ctx);
        if (!batch) return nullptr;
        for (int step = 0; step < maxTokens; ++step) {
            if (abortCb(this)) { llama_batch_ext_free(batch); return nullptr; }
            llama_token tok = llama_sampler_sample(sampler, ctx, -1);
            if (llama_vocab_is_eog(vocab, tok)) break;
            int n = llama_token_to_piece(vocab, tok, pieceBuf, sizeof(pieceBuf), 0, true);
            if (n > 0) output.append(pieceBuf, static_cast<size_t>(n));
            llama_batch_ext_clear(batch);
            const int32_t idx = llama_batch_ext_add_token(batch, 0, tok);
            if (idx < 0
                || !llama_batch_ext_set_pos(batch, idx, &nPast)
                || !llama_batch_ext_set_output_logits(batch, idx, true)
                || llama_process(ctx, LLAMA_PROCESS_TYPE_DECODE, batch) != 0) {
                llama_batch_ext_free(batch);
                return nullptr;
            }
            nPast += 1;
        }
        llama_batch_ext_free(batch);
        return output.c_str();
    }
};

extern "C" {
int tv_gguf_asr_available(void) { return 1; }

TVGgufAsr *tv_gguf_asr_open(const char *model_path, const char *mmproj_path, int n_threads) {
    try {
        auto *s = new (std::nothrow) TVGgufAsr();
        if (!s) return nullptr;
        if (!s->open(model_path, mmproj_path, n_threads)) {
            delete s;
            return nullptr;
        }
        return s;
    } catch (...) {
        return nullptr;
    }
}

const char *tv_gguf_asr_transcribe(TVGgufAsr *s, const float *pcm16k, int n_samples,
                                   const char *language_hint, int timeout_ms) {
    if (!s) return nullptr;
    try {
        return s->transcribe(pcm16k, n_samples, language_hint, timeout_ms);
    } catch (...) {
        return nullptr;
    }
}

void tv_gguf_asr_cancel(TVGgufAsr *s) {
    if (s) s->cancelled.store(true);
}

void tv_gguf_asr_close(TVGgufAsr *s) { delete s; }
}

#else

struct TVGgufAsr {};

extern "C" {
int tv_gguf_asr_available(void) { return 0; }
TVGgufAsr *tv_gguf_asr_open(const char *, const char *, int) { return nullptr; }
const char *tv_gguf_asr_transcribe(TVGgufAsr *, const float *, int, const char *, int) { return nullptr; }
void tv_gguf_asr_cancel(TVGgufAsr *) {}
void tv_gguf_asr_close(TVGgufAsr *) {}
}

#endif
