#pragma once

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>

namespace tvspeech::semantic {
#include "vocab/semantic-boundary.inc"

inline std::string_view trim(std::string_view text) {
    const auto begin = text.find_first_not_of(" \t\r\n");
    if (begin == std::string_view::npos) return {};
    return text.substr(begin, text.find_last_not_of(" \t\r\n") - begin + 1);
}

inline bool punctuation(char c) {
    return c == '.' || c == ',' || c == ':' || c == ';' || c == '?' || c == '!';
}

inline std::string_view bareEnding(std::string_view text) {
    text = trim(text);
    for (;;) {
        if (text.empty()) return text;
        if (punctuation(text.back())) {
            text.remove_suffix(1);
        } else {
            bool popped = false;
            for (const std::string_view mark : {"\u3002", "\uff0c", "\u3001", "\uff1f", "\uff01", "\u2026"}) {
                if (text.size() >= mark.size() && text.substr(text.size() - mark.size()) == mark) {
                    text.remove_suffix(mark.size());
                    popped = true;
                    break;
                }
            }
            if (!popped) return text;
        }
        text = trim(text);
    }
}

inline std::string lowerAscii(std::string_view text) {
    std::string out(text);
    for (char &c : out) if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
    return out;
}

template<std::size_t N>
bool dependent(std::string_view text, const std::string_view (&tails)[N], bool spaced) {
    for (auto ending : tails) {
        if (text.size() <= ending.size()) continue; // A standalone reply is not a trailing connector.
        const auto index = text.size() - ending.size();
        if (text.substr(index) != ending) continue;
        if (!spaced || text[index - 1] == ' ' || text[index - 1] == '\t') return true;
    }
    return false;
}

template<std::size_t N>
bool startsNewThought(std::string_view right, const std::string_view (&heads)[N], bool spaced) {
    for (auto word : heads) {
        if (right.substr(0, word.size()) == word &&
            (!spaced || right.size() == word.size() || punctuation(right[word.size()]) ||
             right[word.size()] == ' ')) return true;
    }
    return false;
}

// Guard weak pauses with evidence from both text sides. A new topic can
// release a hanging utterance. Speaker and hard-gap cuts are handled first.
inline bool needsContinuation(std::string_view lang, std::string_view left,
                              std::string_view following, int pauseMs) {
    if (pauseMs >= 800) return false;
    left = bareEnding(left);
    following = trim(following);
    if (lang == "zh") return dependent(left, zhTail, false) && !startsNewThought(following, zhNewThought, false);
    if (lang == "ja") return dependent(left, jaTail, false) && !startsNewThought(following, jaNewThought, false);
    if (lang != "en" && lang != "es") return false;
    const auto a = lowerAscii(left), b = lowerAscii(following);
    if (lang == "en") return dependent(a, enTail, true) && !startsNewThought(b, enNewThought, true);
    return dependent(a, esTail, true) && !startsNewThought(b, esNewThought, true);
}
inline bool needsWindowContinuation(std::string_view lang, std::string_view text, int pauseMs) {
    if (needsContinuation(lang, text, {}, pauseMs)) return true;
    return lang == "en" && pauseMs < 800 && dependent(lowerAscii(bareEnding(text)), enWindowTail, true);
}

inline int64_t forcedRetryReserve(int64_t inferenceUs, int recognitionMs, int translationMs) {
    return std::max({int64_t{850000}, inferenceUs, int64_t{recognitionMs} * 1000}) +
           std::max(int64_t{650000}, int64_t{translationMs} * 1000) + 250000;
}
} // namespace tvspeech::semantic
