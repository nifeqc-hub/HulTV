#pragma once

namespace tvspeech {

// Streaming approximation of the speech band for 16 kHz PCM. Analysis only.
class VoiceBand {
public:
    explicit VoiceBand(float first) : input(first) {}

    float push(float sample) {
        high = .906f * (high + sample - input);
        input = sample;
        low += .57f * (high - low);
        return low;
    }

private:
    float input;
    float high = 0;
    float low = 0;
};

} // namespace tvspeech
