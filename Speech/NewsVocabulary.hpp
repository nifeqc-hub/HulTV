#pragma once

#include <cstdint>
#include <initializer_list>
#include <string_view>

namespace tvspeech {

namespace news_vocab {
#include "vocab/news_ja.inc"
} // namespace news_vocab

// Per recognizer, Japanese only. Observe published cues, never a draft or a
// rejected decode. Both times are media PTS, including the decode trigger.
class NewsVocabulary {
public:
    const char* prompt(int64_t nowUs) const {
        if (!confirmed || !recent(nowUs, lastUs, maxGapUs) ||
            !recent(nowUs, dietUs, maxTopicUs)) return nullptr;
        return news_vocab::kNewsPrompt;
    }

    void observe(std::string_view published, int64_t endUs) {
        if (endUs < 0 || endUs < lastUs) {
            reset();
            return;
        }
        if (endUs == lastUs) return;
        if (!recent(endUs, lastUs, maxGapUs) ||
            (dietUs >= 0 && !recent(endUs, dietUs, maxTopicUs))) reset();

        // Do not let a recited word list or a new story in the same cue
        // re-arm the prompt. A place name alone is not a Diet report.
        if (!has(published, news_vocab::kJaFunctionWords) ||
            has(published, news_vocab::kTopicResetTerms)) {
            reset();
            return;
        }

        // Two successive, distinct signals, including a named institution.
        // A city council budget or party commentary cannot start a topic.
        unsigned signals = 0;
        if (has(published, news_vocab::kLowerHouseTerms)) signals |= lowerHouse;
        if (has(published, news_vocab::kUpperHouseTerms)) signals |= upperHouse;
        if (has(published, news_vocab::kDietTerms)) signals |= diet;
        if (has(published, news_vocab::kPartiesTerms)) signals |= parties;
        if (has(published, news_vocab::kMotionTerms)) signals |= motion;
        if (has(published, news_vocab::kVoteTerms)) signals |= vote;
        if (!signals) {
            // A quoted vote may bridge one cue but cannot renew the
            // institutional reference or establish a topic on its own.
            if (confirmed && !quoted && has(published, news_vocab::kQuotedVoteTerms)) {
                quoted = true;
                lastUs = endUs;
                return;
            }
            reset();
            return;
        }
        if (signals & (diet | lowerHouse | upperHouse)) dietUs = endUs;
        if (previous && previous != signals && dietUs >= 0) confirmed = true;
        previous = signals;
        lastUs = endUs;
        quoted = false;
    }

    void reset() {
        lastUs = dietUs = -1;
        previous = 0;
        confirmed = quoted = false;
    }

private:
    static bool has(std::string_view text, std::initializer_list<std::string_view> terms) {
        for (auto term : terms)
            if (text.find(term) != std::string_view::npos) return true;
        return false;
    }

    static bool recent(int64_t now, int64_t then, int64_t limit) {
        return then >= 0 && now >= then && now - then <= limit;
    }

    // An eight-second decode may include a short pause between speakers.
    // Without a fresh institutional reference, stop after four windows.
    static constexpr int64_t maxGapUs = 10'000'000;
    static constexpr int64_t maxTopicUs = 32'000'000;
    enum : unsigned { diet = 1, lowerHouse = 2, upperHouse = 4, parties = 8, motion = 16, vote = 32 };
    int64_t lastUs = -1;
    int64_t dietUs = -1;
    unsigned previous = 0;
    bool confirmed = false;
    bool quoted = false;
};

} // namespace tvspeech
