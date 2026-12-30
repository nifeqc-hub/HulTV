// Compare the no-speech field to a separate SOT-only pass on the same
// encoder state. The earlier prompt must not supply the current probability.
#include "whisper.h"
#include <algorithm>
#include <cassert>
#include <cmath>
#include <cstdio>
#include <fstream>
#include <vector>

static float score(whisper_context *ctx, const std::vector<float> &audio, bool prompt, bool check) {
    auto p = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    p.n_threads = 2;
    p.language = "es";
    p.no_context = true;
    p.audio_ctx = 480;
    p.single_segment = p.no_timestamps = p.suppress_blank = p.suppress_nst = true;
    p.print_progress = p.print_timestamps = p.print_realtime = p.print_special = false;
    p.temperature_inc = 0;
    p.no_speech_thold = 1.f;
    p.max_tokens = 24;
    p.greedy.best_of = 1;
    std::vector<whisper_token> tokens(8);
    if (prompt) {
        p.prompt_n_tokens = whisper_tokenize(ctx, "test", tokens.data(), (int)tokens.size());
        assert(p.prompt_n_tokens > 0);
        p.prompt_tokens = tokens.data();
    }
    const int status = whisper_full(ctx, p, audio.data(), (int)audio.size());
    assert(!status && whisper_full_n_segments(ctx) == 1);
    const float actual = whisper_full_get_segment_no_speech_prob(ctx, 0);
    std::vector<whisper_token> start;
    if (prompt) {
        start.push_back(whisper_token_prev(ctx));
        start.insert(start.end(), tokens.begin(), tokens.begin() + p.prompt_n_tokens);
    }
    start.push_back(whisper_token_sot(ctx));
    const int decoded = whisper_decode(ctx, start.data(), (int)start.size(), 0, 2);
    assert(decoded == 0);
    const int n = whisper_n_vocab(ctx);
    const float *row = whisper_get_logits(ctx) + n * (start.size() - 1);
    const float high = *std::max_element(row, row + n);
    double sum = 0;
    for (int i = 0; i < n; ++i) sum += std::exp(double(row[i] - high));
    const double expected = std::exp(double(row[whisper_token_nosp(ctx)] - high)) / sum;
    std::printf("prefix=%d observed=%.9g independent=%.9g\n", prompt, actual, expected);
    if (check) assert(std::abs(actual - expected) < 1e-5 + .005 * expected);
    return actual;
}

int main(int argc, char **argv) {
    assert(argc == 2 || argc == 3);
    const bool check = argc == 2;
    auto options = whisper_context_default_params();
    options.use_gpu = options.flash_attn = false;
    auto *ctx = whisper_init_from_file_with_params(argv[1], options);
    assert(ctx);
    std::ifstream wav("Speech/Diagnostics/es-simple.wav", std::ios::binary);
    wav.seekg(44);
    std::vector<int16_t> pcm(5 * 16000);
    assert(wav.read(reinterpret_cast<char *>(pcm.data()), pcm.size() * 2));
    std::vector<float> speech, noise(pcm.size());
    for (auto x : pcm) speech.push_back(x / 32768.f);
    unsigned s = 1849;
    for (auto &x : noise) {
        s = s * 1664525u + 1013904223u;
        x = (int(s >> 16) - 32768) / 327680.f;
    }
    const float a = score(ctx, speech, false, check);
    score(ctx, noise, false, check);
    score(ctx, speech, true, check);
    const float b = score(ctx, speech, false, check);
    if (check) assert(std::abs(a - b) < 1e-5);
    whisper_free(ctx);
}
