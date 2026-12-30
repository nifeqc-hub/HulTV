// Standalone host probe. Pass the model and 16 kHz mono signed-16 English
// fixture (Samantha) with one second of trailing silence. No live input.
#include "../../Speech/Recognizer.h"
#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>
#ifdef __ANDROID__
#include <unistd.h>
#endif

static void require(bool condition, const char *label) {
    if (!condition) {
        std::fprintf(stderr, "FAIL %s\n", label);
        std::exit(1);
    }
}

int main(int argc, char **argv) {
    require(argc == 3, "arguments");
    FILE *input = std::fopen(argv[2], "rb");
    require(input, "fixture");
    std::vector<int16_t> voice(16000 * 8);
    voice.resize(std::fread(voice.data(), sizeof(int16_t), voice.size(), input));
    std::fclose(input);
    require(voice.size() > 48000, "speech and trailing silence");
#ifdef __ANDROID__
    auto model = tv_speech_frontend("en");
    bool loaded = false;
#else
    auto model = tv_speech_open(argv[1], "en");
#endif
    require(model, "load");
    int64_t result[4] = {};
    int16_t tone[320] = {};
    for (int block = 0; block < 300; ++block) {
        if (block >= 100) {
            for (int i=0; i<320; ++i)
                tone[i] = int16_t(4096 * std::sin((320*block+i) * 425 * 6.283185307179586 / 16000));
        }
        require(!tv_speech_push(model, tone, 320, 16000, 1, 0, block*20000LL, 0, result), "silence or tone");
    }
    // Break an unfinished phrase without a reset signal. The next utterance
    // must anchor at the new PTS and cannot confirm the earlier partial.
#ifdef __ANDROID__
    require(tv_speech_voiced_ms(model) < 120, "silence and tone must not start the model");
#endif
    for (int i=0; i<80; ++i)
        tv_speech_push(model, &voice[i*320], 320, 16000, 1, 0, 6000000+i*20000LL, 0, result);
    for (int channels : {1, 2, 6}) {
        int rate = channels == 1 ? 16000 : 48000;
        std::vector<float> pcm(rate/50 * channels);
        int64_t anchor = 10000000LL * channels;
        int finals = 0;
        for (size_t block = 0; (block+1)*320 <= voice.size(); ++block) {
            int64_t pts = anchor + block*20000;
            auto raw = voice.data()+block*320;
            for (size_t j=0; j<pcm.size(); ++j)
                pcm[j] = raw[j*320/pcm.size()]/32768.f;
            const void *data = channels == 1 ? (void*)raw : (void*)pcm.data();
            auto text = tv_speech_push(model, data, rate/50, rate, channels, channels != 1, pts, channels == 6 ? 750000 : 0, result);
#ifdef __ANDROID__
            if (!loaded && tv_speech_voiced_ms(model) >= 240) {
                FILE *file = std::fopen(argv[1], "rb");
                require(file && !std::fseek(file, 0, SEEK_END), "model file");
                long size = std::ftell(file);
                require(size > 0 && size <= 128 * 1024 * 1024, "test model size");
                std::rewind(file);
                std::vector<unsigned char> bytes(size);
                require(std::fread(bytes.data(), 1, bytes.size(), file) == bytes.size(), "model bytes");
                std::fclose(file);
                require(tv_speech_load(model, bytes.data(), bytes.size()), "delayed model load");
                loaded = true;
            }
#endif
            if (!text) continue;
            require(result[0] >= anchor && result[1] <= pts+20000 && result[0] < result[1], "PTS");
            require(channels != 6 || result[3], "skip interim under load");
#ifdef __ANDROID__
            if (channels == 1 && sysconf(_SC_NPROCESSORS_ONLN) <= 4 && pts + 20000 - anchor < 3000000)
                require(result[3], "short clauses reserve the first pass for the final");
#endif
            if (result[3]) {
                require(std::string(text).find("news") != std::string::npos, "English final");
#ifdef __ANDROID__
                // Samantha has about two seconds of voiced audio. The short
                // clause hold must not shift the reported acoustic endpoint.
                require(pts+20000-result[1] == 460000, "short phrase endpoint");
#else
                require(pts+20000-result[1] <= 300000, "endpoint");
#endif
                ++finals;
            }
        }
        require(finals == 1, "one utterance");
    }
#ifdef __ANDROID__
    // Stopping a generation is terminal, even if queued PCM has a new PTS.
    tv_speech_cancel(model);
    for (size_t block = 0; (block+1)*320 <= voice.size(); ++block) {
        require(!tv_speech_push(model, voice.data()+block*320, 320, 16000, 1, 0,
                90000000LL + block*20000, 0, result), "no output after cancellation");
    }
#endif
    tv_speech_close(model);
    std::puts("PASS silence, tone, gap, mono S16, stereo and 6-channel float, PTS and endpoint");
}
