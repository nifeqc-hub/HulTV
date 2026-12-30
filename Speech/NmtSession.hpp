#pragma once

#include <ctranslate2/translator.h>
#include <sentencepiece_processor.h>
#include <memory>
#include <stdexcept>
#include <string>
#include <vector>
#ifdef __ANDROID__
#include <unistd.h>
#endif

enum class NmtFamily { Argos, Opus, M2M100 };

class NmtSession {
public:
    NmtSession(const char *modelDir, const char *sourcePath, const char *targetPath, NmtFamily family)
        : family(family) {
        if (!source.Load(sourcePath).ok()) throw std::runtime_error("source tokenizer");
        if (targetPath && targetPath[0]) {
            target = std::make_unique<sentencepiece::SentencePieceProcessor>();
            if (!target->Load(targetPath).ok()) throw std::runtime_error("target tokenizer");
        }
        ctranslate2::ReplicaPoolConfig pool;
#ifdef __APPLE__
        pool.num_threads_per_replica = 2;
#elif defined(__ANDROID__)
        const long cores = sysconf(_SC_NPROCESSORS_ONLN);
        pool.num_threads_per_replica = cores >= 6 ? 4 : 2;
#else
        pool.num_threads_per_replica = 2;
#endif
        translator = std::make_unique<ctranslate2::Translator>(
            modelDir, ctranslate2::Device::CPU, ctranslate2::ComputeType::INT8,
            std::vector<int>{0}, false, pool);
    }

    std::string translate(const std::string &text, const std::string &src, const std::string &dst) {
        std::vector<std::string> pieces;
        if (!source.Encode(text, &pieces).ok() || pieces.empty() || pieces.size() > 256) return {};
        std::vector<std::string> prefix;
        if (family == NmtFamily::Opus) {
            if (dst == "zh" || dst == "zh-hans" || dst == "zh-hant") {
                pieces.insert(pieces.begin(), dst == "zh-hant" ? ">>cmn_Hant<<" : ">>cmn_Hans<<");
            }
            pieces.push_back("</s>");
        } else if (family == NmtFamily::M2M100) {
            if (!supported(src) || !supported(dst) || src == dst) return {};
            pieces.insert(pieces.begin(), "__" + src + "__");
            pieces.push_back("</s>");
            prefix.push_back("__" + dst + "__");
        }
        ctranslate2::TranslationOptions options;
        options.beam_size = 1;
        options.max_decoding_length = 128;
        options.no_repeat_ngram_size = 3;
        const auto decoded = translator->translate_batch({pieces}, {prefix}, options);
        if (decoded.empty() || decoded[0].hypotheses.empty()) return {};
        auto tokens = decoded[0].hypotheses[0];
        if (!prefix.empty()) {
            if (tokens.empty() || tokens.front() != prefix.front()) return {};
            tokens.erase(tokens.begin());
        }
        if (tokens.empty() || tokens.size() >= options.max_decoding_length) return {};
        std::string output;
        if (!(target ? *target : source).Decode(tokens, &output).ok()) return {};
        return output;
    }

private:
    static bool supported(const std::string &language) {
        return language == "en" || language == "ja" || language == "zh" || language == "es";
    }

    const NmtFamily family;
    sentencepiece::SentencePieceProcessor source;
    std::unique_ptr<sentencepiece::SentencePieceProcessor> target;
    std::unique_ptr<ctranslate2::Translator> translator;
};
