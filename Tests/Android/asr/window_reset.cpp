// Feed mono 48 kHz S16 from the A10 fixtures through a single model.
// A long window must not change what the next shorter utterance says.
#include "../../../Speech/Recognizer.h"
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

static std::vector<std::string> transcribe(TVSpeech *model, const char *path) {
    std::FILE *input = std::fopen(path, "rb");
    if (!input) std::exit(2);
    tv_speech_reset(model);
    std::vector<std::string> finals;
    int16_t samples[1024];
    int64_t offset = 0, result[4] = {};
    while (auto frames = std::fread(samples, sizeof(int16_t), 1024, input)) {
        const char *text = tv_speech_push(model, samples, static_cast<int>(frames),
                48000, 1, 0, offset * 1000000 / 48000, 700000, result);
        if (text && result[3]) finals.emplace_back(text);
        offset += frames;
    }
    if (std::ferror(input)) std::exit(2);
    std::fclose(input);
    return finals;
}

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    TVSpeech *model = tv_speech_open(argv[1], "zh");
    if (!model) return 2;
    auto before = transcribe(model, argv[2]);
    auto longer = transcribe(model, argv[3]);
    auto after = transcribe(model, argv[2]);
    tv_speech_close(model);
    bool ok = before.size() == 2 && longer.size() == 1 && before == after;
    std::printf("%s short / long / short (%zu / %zu / %zu finals)\n",
            ok ? "PASS" : "FAIL", before.size(), longer.size(), after.size());
    return ok ? 0 : 1;
}
