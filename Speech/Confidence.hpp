#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace tvspeech {

// All scores describe decoder evidence, not the probability of a correct
// sentence. Keep the legacy mean separate so old captures can be compared.
struct TranscriptEvidence {
    struct Piece { float p; int64_t at; size_t end; };
    struct Unit { float p; int64_t at; size_t byteStart; std::string text; };
    std::vector<Piece> pieces;
    std::vector<Unit> units;
    std::string bytes;
    int all = 0, count = 0, weak = 0, aligned = 0, voiced = 0, silent = 0, longestStall = 0, jumps = 0;
    double total = 0, sum = 0, logs = 0;
    float wordMean = 0, p20 = 0;
    bool valid = true;

    void add(float probability, std::string_view part, int64_t sample) {
        const float p = std::isfinite(probability) ? std::clamp(probability, 0.f, 1.f) : 0.f;
        total += p;
        ++all;
        if (part.empty()) return;
        bytes.append(part);
        pieces.push_back({p, sample, bytes.size()});
    }

    static bool characterUnit(uint32_t c) {
        return (c >= 0x3040 && c <= 0x30ff) || (c >= 0x3400 && c <= 0x9fff) ||
               (c >= 0xac00 && c <= 0xd7af) || (c >= 0xf900 && c <= 0xfaff) ||
               (c >= 0x20000 && c <= 0x323af);
    }

    static bool separator(uint32_t c) {
        if (c < 128) return !(('A' <= c && c <= 'Z') || ('a' <= c && c <= 'z') || ('0' <= c && c <= '9'));
        return c == 0xa0 || c == 0xa1 || c == 0xbf || c == 0xab || c == 0xbb ||
            (c >= 0x2000 && c <= 0x206f) || (c >= 0x3000 && c <= 0x303f) ||
            (c >= 0xff01 && c <= 0xff0f) || (c >= 0xff1a && c <= 0xff20) ||
            (c >= 0xff3b && c <= 0xff40) || (c >= 0xff5b && c <= 0xff65);
    }

    // Assemble each scalar first: a BPE boundary can bisect UTF-8, so simply
    // dropping continuation tokens can lose the least likely part of a word.
    void finish(int64_t through, size_t committedBytes, const std::vector<float> &vad,
                const std::vector<float> &pcm) {
        bool join = false;
        size_t part = 0, scored = 0;
        for (size_t i = 0; i < bytes.size();) {
            const size_t begin = i;
            uint32_t c = static_cast<unsigned char>(bytes[i++]);
            const int n = c < 128 ? 0 : c < 0xc2 ? -1 : c < 0xe0 ? 1 : c < 0xf0 ? 2 : c < 0xf5 ? 3 : -1;
            if (n < 0 || i + n > bytes.size()) { valid = false; return; }
            if (n) c &= 0x7f >> (n + 1);
            for (int j = 0; j < n; ++j) {
                const unsigned char next = bytes[i++];
                if ((next & 0xc0) != 0x80) { valid = false; return; }
                c = (c << 6) | (next & 63);
            }
            if ((n == 2 && c < 0x800) || (n == 3 && c < 0x10000) || c > 0x10ffff ||
                (c >= 0xd800 && c <= 0xdfff)) { valid = false; return; }
            while (pieces[part].end <= begin) ++part;
            const auto at = pieces[part].at;
            const bool intraWordApostrophe = join && (c == '\'' || c == 0x2019) && i < bytes.size() &&
                ((bytes[i] >= 'A' && bytes[i] <= 'Z') || (bytes[i] >= 'a' && bytes[i] <= 'z') ||
                 static_cast<unsigned char>(bytes[i]) >= 0xc0);
            if (begin < committedBytes || (at >= 0 && at + 1600 < through) ||
                (!intraWordApostrophe && separator(c))) {
                join = false;
                continue;
            }
            const bool single = characterUnit(c);
            if (!join || single) units.push_back({1.f, at, begin, {}});
            auto &u = units.back();
            for (size_t k = part; ; ++k) {
                const auto p = pieces[k].p;
                u.p = std::min(u.p, p);
                if (k >= scored) {
                    scored = k + 1;
                    ++count;
                    sum += p;
                    logs += std::log(std::max(p, 1e-7f));
                    weak += p < .20f;
                }
                if (pieces[k].end >= i) break;
            }
            if (c >= 'A' && c <= 'Z') u.text += static_cast<char>(c + 32);
            else u.text.append(bytes, begin, i - begin);
            join = !single;
        }
        if (units.empty()) return;
        double wordLogs = 0;
        std::vector<float> scores;
        int stall = 0;
        int64_t prev = -1;
        for (const auto &u : units) {
            scores.push_back(u.p);
            wordLogs += std::log(std::max(u.p, 1e-7f));
            if (u.at < 0 || u.at >= static_cast<int64_t>(pcm.size())) continue;
            ++aligned;
            jumps += prev >= 0 && u.at + 1600 < prev;
            stall = u.at == prev ? stall + 1 : 1;
            longestStall = std::max(longestStall, stall);
            prev = u.at;
            const int frame = static_cast<int>(u.at / 512);
            float peak = 0;
            for (int j = std::max(0, frame - 3); j <= frame + 3 && j < static_cast<int>(vad.size()); ++j)
                peak = std::max(peak, vad[j]);
            voiced += peak >= .30f;
            // Low Silero scores alone never establish silence.
            if (peak < .15f) {
                const int64_t lo = std::max<int64_t>(0, u.at - 1280);
                const int64_t hi = std::min<int64_t>(pcm.size(), u.at + 1280);
                double power = 0;
                for (auto i = lo; i < hi; ++i) power += pcm[i] * pcm[i];
                silent += power < (hi - lo) * .003 * .003;
            }
        }
        wordMean = std::exp(wordLogs / scores.size());
        const auto kth = scores.begin() + (scores.size() - 1) / 5;
        std::nth_element(scores.begin(), kth, scores.end());
        p20 = *kth;
    }
    float mean() const { return count ? sum / count : 0; }
    float geometric() const { return count ? std::exp(logs / count) : 0; }
    bool grounded() const { return aligned >= 2 && voiced * 2 >= aligned && silent * 3 < aligned; }
    // An exact suffix replay with every word pinned to a single alignment
    // frame has no independent duration. Never trim a second spoken copy
    // with advancing timestamps, short answers or a following new word.
    size_t stalledSuffix() const {
        if (!grounded() || longestStall < 4) return bytes.size();
        const auto n = units.size();
        for (size_t width = n / 2; width >= 4; --width) {
            const auto first = n - 2 * width;
            const auto second = n - width;
            const auto at = units[second].at;
            if (at < 0 || units[first].at < 0 || units[first].at >= at) continue;
            size_t i = 0;
            for (; i < width; ++i) {
                if (units[second + i].at != at ||
                    units[first + i].text != units[second + i].text) break;
            }
            if (i == width) return units[second].byteStart;
        }
        return bytes.size();
    }
    bool detached() const {
        return aligned >= 4 && silent * 3 >= aligned * 2 &&
            (longestStall >= 4 || jumps >= 2) && voiced * 4 < aligned;
    }
    // Detect adjacent repeated spans with one changed unit per copy. A
    // genuine isolated repeat, including a pair of short answers, is legal.
    // Returns the byte offset in `bytes` where the second copy begins if a
    // grounded prefix of at least 4 units precedes the loop (0 = no safe trim).
    bool repeated(size_t *trimByteOut = nullptr) const {
        const size_t n = units.size();
        for (size_t width = 4; width <= std::min<size_t>(32, n / 3); ++width) {
            for (size_t start = 0; start + 3 * width <= n; ++start) {
                int diff1 = 0, diff2 = 0;
                for (size_t i = start; i < start + width; ++i) {
                    diff1 += units[i].text != units[i + width].text;
                    diff2 += units[i].text != units[i + 2 * width].text;
                    if (diff1 > 1 || diff2 > 1) break;
                }
                if (diff1 <= 1 && diff2 <= 1 && (diff1 + diff2 == 0 || !grounded() ||
                    longestStall >= 4 || weak * 5 >= count)) {
                    if (trimByteOut) {
                        *trimByteOut = (start >= 4 && grounded())
                            ? units[start + width].byteStart
                            : 0;
                    }
                    return true;
                }
            }
        }
        return false;
    }

    bool unreliable(bool raisedFloor) const {
        if (!count || geometric() < .20f) return true;
        if (units.size() == 1 && wordMean < .30f) return true;
        if (raisedFloor && wordMean < .33f && p20 < .12f) return true;
        if (raisedFloor && geometric() < .33f && p20 < .20f) return true;
        return geometric() < .38f && wordMean < .34f && p20 < .20f && weak * 5 >= count;
    }
    bool strongText() const {
        return count && geometric() >= .60f && wordMean >= .48f && p20 >= .25f;
    }
    // One bad cue can bias several later translations. This stricter test
    // controls context reuse only, never whether a useful line is displayed.
    bool contextEligible() const {
        return grounded() && voiced * 4 >= aligned * 3 && geometric() >= .70f &&
            wordMean >= .75f && p20 >= .50f && weak * 10 <= count;
    }
};

} // namespace tvspeech
