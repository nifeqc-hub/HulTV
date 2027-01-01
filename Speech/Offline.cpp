// Local GGUF translation. All calls except cancellation
// are serialized by the host, off both the media thread and the speech tap.
#include "Recognizer.h"
#include "llama.h"
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cstring>
#include <mutex>
#include <new>
#include <string>
#include <string_view>
#include <vector>
#ifdef __ANDROID__
#include <unistd.h>
#endif
#ifdef __APPLE__
#include <TargetConditionals.h>
#endif

using Clock = std::chrono::steady_clock;
struct TVOffline {
    llama_model *model = nullptr;
    llama_context *ctx = nullptr;
    llama_sampler *sampler = nullptr;
    std::atomic<bool> cancelled{false};
    std::atomic<bool> retired{false};
    Clock::time_point deadline;
    std::string result;
    std::string cachedPrefixKey;
    std::vector<llama_token> cachedPrefixTokens;
    bool shortContext = false;
    ~TVOffline() {
        if (sampler) llama_sampler_free(sampler);
        if (ctx) llama_free(ctx);
        if (model) llama_model_free(model);
    }
    static bool stop(void *ptr) {
        auto &self = *static_cast<TVOffline *>(ptr);
        return self.retired.load() || self.cancelled.load() || Clock::now() >= self.deadline;
    }
    bool load(const char *path) {
        if (ctx) return true;
        static std::once_flag once;
        std::call_once(once, [] { llama_backend_init(); });
        if (!model) {
            auto params = llama_model_default_params();
#if defined(__APPLE__) && !TARGET_OS_SIMULATOR
            params.n_gpu_layers = 99;
#else
            params.n_gpu_layers = 0;
#endif
            params.progress_callback = [](float, void *p) { return !stop(p); };
            params.progress_callback_user_data = this;
            model = llama_model_load_from_file(path, params);
            if (!model) return false;
        }
        auto params = llama_context_default_params();
        char architecture[16]{};
        llama_model_meta_val_str(model, "general.architecture", architecture, sizeof(architecture));
        shortContext = std::strcmp(architecture, "qwen2") == 0;
        params.n_ctx = shortContext ? 384 : 512;
        params.n_batch = shortContext ? 384 : 384;
        params.n_ubatch = 64;
        params.type_k = GGML_TYPE_Q8_0;
        params.type_v = GGML_TYPE_Q8_0;
        params.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_AUTO;
#ifdef __ANDROID__
        const long cores = sysconf(_SC_NPROCESSORS_ONLN);
        params.n_threads = params.n_threads_batch = cores >= 6 ? 4 : 2;
#else
        params.n_threads = params.n_threads_batch = 4;
#endif
        params.abort_callback = stop;
        params.abort_callback_data = this;
        ctx = llama_init_from_model(model, params);
        return ctx != nullptr;
    }
    const char *run(const char *path, const char *instruction, const char *text) {
        cancelled.store(false);
        if (!ctx) {
            deadline = Clock::now() + std::chrono::milliseconds(15000);
            if (stop(this) || !load(path) || stop(this)) return nullptr;
        }
        deadline = Clock::now() + std::chrono::milliseconds(4500);
        if (stop(this)) return nullptr;
        auto *vocab = llama_model_get_vocab(model);
        auto *mem = llama_get_memory(ctx);
        if (!sampler) sampler = llama_sampler_init_greedy();
        if (!sampler) return nullptr;
        llama_sampler_reset(sampler);
        constexpr int maxOutput = 192;
        constexpr int minOutputRoom = 64;
        const int maxPromptTokens = shortContext ? 384 - minOutputRoom : 384;
        std::vector<llama_token> prefixIds;
        std::vector<llama_token> suffixIds;
        prefixIds.reserve(160);
        suffixIds.reserve(224);
        auto appendTo = [&](std::vector<llama_token> &dst, const std::string &part, bool special) {
            const int room = maxPromptTokens - static_cast<int>(prefixIds.size() + suffixIds.size());
            if (room <= 0) return false;
            std::vector<llama_token> tmp(room);
            int count = llama_tokenize(vocab, part.data(), (int)part.size(), tmp.data(),
                                       room, false, special);
            if (count <= 0) return false;
            dst.insert(dst.end(), tmp.begin(), tmp.begin() + count);
            return true;
        };
        // Keep the static instruction in prefixIds so KV cache survives dynamic per-cue context.
        std::string_view instrView(instruction);
        const size_t splitAt = instrView.find('\n');
        const std::string staticInstr(splitAt == std::string_view::npos ? instrView : instrView.substr(0, splitAt));
        const std::string dynamicCtx(splitAt == std::string_view::npos ? std::string_view{} : instrView.substr(splitAt + 1));
        const std::string userPayload = dynamicCtx.empty() ? std::string(text) : (dynamicCtx + "\n\n" + text);
        const char *tmpl = llama_model_chat_template(model, nullptr);
        const bool hunyuan = tmpl && std::strstr(tmpl, "hy_User") != nullptr;
        const bool gemma = tmpl && std::strstr(tmpl, "start_of_turn") != nullptr;
        if (hunyuan) {
            if (!appendTo(prefixIds, "<｜hy_begin▁of▁sentence｜><｜hy_User｜>", true)
                || !appendTo(prefixIds, staticInstr + "\n\n", false)
                || !appendTo(suffixIds, userPayload, false)
                || !appendTo(suffixIds, "<｜hy_Assistant｜>", true)) return nullptr;
        } else if (gemma) {
            const llama_token bos = llama_vocab_bos(vocab);
            if (bos != LLAMA_TOKEN_NULL) prefixIds.push_back(bos);
            if (!appendTo(prefixIds, "<start_of_turn>user\n", true)
                || !appendTo(prefixIds, staticInstr + "\n\n", false)
                || !appendTo(suffixIds, userPayload, false)
                || !appendTo(suffixIds, "<end_of_turn>\n<start_of_turn>model\n", true)) return nullptr;
        } else {
            if (!appendTo(prefixIds, std::string("<|im_start|>system\n") + staticInstr +
                        "<|im_end|>\n<|im_start|>user\n", true)
                || !appendTo(suffixIds, userPayload, false)
                || !appendTo(suffixIds, "<|im_end|>\n<|im_start|>assistant\n", true)) return nullptr;
        }
        const int n = static_cast<int>(prefixIds.size() + suffixIds.size());
        const std::string prefixKey = std::string(path) + '\0' + staticInstr;
        bool reusedPrefix = false;
        if (!prefixIds.empty() && cachedPrefixKey == prefixKey && cachedPrefixTokens == prefixIds) {
            reusedPrefix = llama_memory_seq_rm(mem, 0, static_cast<llama_pos>(prefixIds.size()), -1);
        }
        auto decodeTokens = [&](const llama_token *tokens, size_t count, llama_pos startPos, bool needLogits) -> bool {
            if (count == 0) return true;
            llama_batch_ext *b = llama_batch_ext_init(ctx);
            if (!b) return false;
            for (size_t k = 0; k < count; ++k) {
                const int32_t idx = llama_batch_ext_add_token(b, 0, tokens[k]);
                const llama_pos pos = startPos + static_cast<llama_pos>(k);
                if (idx < 0 || !llama_batch_ext_set_pos(b, idx, &pos)) {
                    llama_batch_ext_free(b);
                    return false;
                }
            }
            if (needLogits && !llama_batch_ext_set_output_logits(b, static_cast<int32_t>(count) - 1, true)) {
                llama_batch_ext_free(b);
                return false;
            }
            const int32_t rc = llama_process(ctx, LLAMA_PROCESS_TYPE_DECODE, b);
            llama_batch_ext_free(b);
            return rc == 0;
        };
        llama_pos curPos = reusedPrefix ? static_cast<llama_pos>(prefixIds.size()) : 0;
        if (!reusedPrefix) {
            cachedPrefixKey.clear();
            cachedPrefixTokens.clear();
            llama_memory_clear(mem, true);
            if (!prefixIds.empty()) {
                if (stop(this) || !decodeTokens(prefixIds.data(), prefixIds.size(), 0, false) || stop(this)) {
                    llama_memory_clear(mem, true);
                    return nullptr;
                }
                curPos = static_cast<llama_pos>(prefixIds.size());
                cachedPrefixKey = prefixKey;
                cachedPrefixTokens = prefixIds;
            }
        }
        result.clear();
        llama_token token = 0;
        const int outputLimit = std::min(maxOutput, static_cast<int>(llama_n_ctx(ctx)) - n);
        for (int i = 0; i < outputLimit; ++i) {
            const bool ok = (i == 0)
                ? decodeTokens(suffixIds.data(), suffixIds.size(), curPos, true)
                : decodeTokens(&token, 1, curPos, true);
            if (stop(this) || !ok || stop(this)) return nullptr;
            curPos += (i == 0) ? static_cast<llama_pos>(suffixIds.size()) : 1;
            token = llama_sampler_sample(sampler, ctx, -1);
            if (llama_vocab_is_eog(vocab, token)) return result.empty() ? nullptr : result.c_str();
            char piece[512];
            int len = llama_token_to_piece(vocab, token, piece, sizeof(piece), 0, false);
            if (len <= 0 || len > (int)sizeof(piece) || std::memchr(piece, 0, len)) return nullptr;
            result.append(piece, len);
        }
        // Avoid discarding long complete translations at the token cap unless stuck in a loop.
        if (result.empty()) return nullptr;
        auto hasLoop = [](const std::string &s) {
            if (s.size() < 48) return false;
            const std::string_view tail(s.data() + s.size() - 16, 16);
            size_t count = 0, pos = 0;
            while ((pos = s.find(tail, pos)) != std::string::npos) {
                if (++count >= 3) return true;
                pos += tail.size();
            }
            return false;
        };
        if (hasLoop(result)) return nullptr;
        const size_t minKeep = result.size() / 2;
        static const char *const ends[] = {"\xE3\x80\x82", "\xEF\xBC\x81", "\xEF\xBC\x9F", ".", "!", "?"};
        size_t bestCut = std::string::npos;
        for (const char *end : ends) {
            size_t found = result.rfind(end);
            if (found != std::string::npos && found >= minKeep) {
                size_t cut = found + std::strlen(end);
                if (bestCut == std::string::npos || cut > bestCut) bestCut = cut;
            }
        }
        if (bestCut != std::string::npos) result.resize(bestCut);
        return result.empty() ? nullptr : result.c_str();
    }
};
TVOffline *tv_offline_new() { return new(std::nothrow) TVOffline; }
void tv_offline_prepare(TVOffline *t, const char *path) {
    if (!t || !path) return;
    try {
        t->cancelled.store(false);
        t->deadline = Clock::now() + std::chrono::milliseconds(20000);
        if (!TVOffline::stop(t)) t->load(path);
    } catch (...) {}
}
void tv_offline_cancel(TVOffline *t) { if (t) t->cancelled.store(true); }
void tv_offline_retire(TVOffline *t) { if (t) t->retired.store(true); }
void tv_offline_close(TVOffline *t) { delete t; }
const char *tv_offline_run(TVOffline *t, const char *path, const char *instruction, const char *text) {
    if (!t || !path || !instruction || !text) return nullptr;
    try { return t->run(path, instruction, text); } catch (...) { return nullptr; }
}

#ifdef __ANDROID__
#include <jni.h>
extern "C" JNIEXPORT jlong JNICALL Java_local_beck_iptv_OfflineTranslator_create(JNIEnv *, jclass) {
    return reinterpret_cast<jlong>(tv_offline_new());
}
extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_OfflineTranslator_prepareNative(
        JNIEnv *env, jclass, jlong ptr, jbyteArray path) {
    if (!ptr || !path) return;
    try {
        const jsize length = env->GetArrayLength(path);
        std::vector<char> file(static_cast<size_t>(length) + 1, 0);
        env->GetByteArrayRegion(path, 0, length, reinterpret_cast<jbyte *>(file.data()));
        if (!env->ExceptionCheck()) tv_offline_prepare(reinterpret_cast<TVOffline *>(ptr), file.data());
    } catch (...) {}
}
extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_OfflineTranslator_stop(JNIEnv *, jclass, jlong ptr) {
    tv_offline_cancel(reinterpret_cast<TVOffline *>(ptr));
}
extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_OfflineTranslator_retireNative(JNIEnv *, jclass, jlong ptr) {
    tv_offline_retire(reinterpret_cast<TVOffline *>(ptr));
}
extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_OfflineTranslator_destroy(JNIEnv *, jclass, jlong ptr) {
    tv_offline_close(reinterpret_cast<TVOffline *>(ptr));
}
extern "C" JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_OfflineTranslator_run(
        JNIEnv *env, jclass, jlong ptr, jbyteArray path, jbyteArray instruction, jbyteArray text) {
    if (!ptr || !path || !instruction || !text) return nullptr;
    try {
        auto read = [&](jbyteArray v) {
            const jsize n = env->GetArrayLength(v);
            std::vector<char> bytes(static_cast<size_t>(n > 0 ? n : 0) + 1, 0);
            if (n > 0) env->GetByteArrayRegion(v, 0, n, reinterpret_cast<jbyte *>(bytes.data()));
            return bytes;
        };
        auto file = read(path), prompt = read(instruction), line = read(text);
        if (env->ExceptionCheck()) return nullptr;
        auto *out = tv_offline_run(reinterpret_cast<TVOffline *>(ptr), file.data(), prompt.data(), line.data());
        if (!out) return nullptr;
        auto len = (jsize)std::strlen(out);
        jbyteArray data = env->NewByteArray(len);
        if (data) env->SetByteArrayRegion(data, 0, len, reinterpret_cast<const jbyte *>(out));
        return data;
    } catch (...) {
        return nullptr;
    }
}
#endif
