#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <vector>

namespace tvspeech {
// Keep pre-roll in the decoder. Only refine an early energy edge if a
// sustained VAD run and a separate rise above the preceding bed agree.
inline int64_t confirmedOnset(const std::vector<float>& pcm, const std::vector<float>& vad,
                              int64_t edge, int64_t end) {
    constexpr int frame = 320; // 20 ms, 16 kHz.
    end = std::min<int64_t>(end, pcm.size());
    if (edge < 0 || end - edge < 11200 || vad.size() < 8) return edge;
    auto first = std::find_if(vad.begin(), vad.end(), [](float p){ return p >= .25f; });
    if (first == vad.end() || vad.end() - first < 6) return edge;
    const int64_t probable = (first - vad.begin()) * 512;
    if (probable - edge < 8000 || probable >= end - 1600 ||
        std::count_if(first, first + 6, [](float p){ return p > .5f; }) < 4) return edge;
    auto energy = [&](int64_t from) {
        double sum = 0;
        for (int k = 0; k < frame; ++k) sum += double(pcm[from+k])*pcm[from+k];
        return sum / frame;
    };
    // Anchor the floor on the opening instead of the upcoming syllable.
    double floor = 0;
    for (int i = 0; i < 12; ++i) floor += energy(edge + i * frame);
    const double threshold = std::max(0.000016, 16 * floor / 12);
    for (auto pos = edge; pos <= probable + 1600 && pos + 3*frame <= end; pos += frame) {
        if (energy(pos) < threshold || energy(pos + frame) < threshold) continue;
        // Never skip an earlier distinct burst to land on a louder word.
        if (pos < probable - 4800 || pos < edge + 6400) return edge;
        return pos - frame;
    }
    return edge;
}
}
