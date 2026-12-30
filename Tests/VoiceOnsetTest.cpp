#include "../Speech/VoiceOnset.hpp"
#include <cassert>
int main() {
    using tvspeech::confirmedOnset;
    std::vector<float> pcm(32000, .001f), vad(63, 0.f);
    const auto onset = [&] { return confirmedOnset(pcm, vad, 0, 32000); };
    assert(onset() == 0);
    std::fill(vad.begin() + 33, vad.end(), .95f);
    assert(onset() == 0);
    std::fill(pcm.begin() + 16000, pcm.begin() + 16320, .1f);
    assert(onset() == 0);
    std::fill(pcm.begin() + 16000, pcm.end(), .08f);
    assert(onset() == 15680);
    assert(confirmedOnset(pcm, vad, 0, 14000) == 0);
    assert(confirmedOnset(pcm, vad, 16000, 32000) == 16000);
    vad[6] = .35f;
    assert(onset() == 0);
    vad[6] = 0;
    std::fill(pcm.begin() + 6400, pcm.begin() + 7680, .03f);
    assert(onset() == 0);
}
