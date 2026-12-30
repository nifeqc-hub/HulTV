// Link the same staticlib as the recognizer. No TV application is required.
#define TVS_DEEPFILTER 1
#include "../Speech/DeepFilter.hpp"
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <fstream>

int main() {
    using Clock = std::chrono::steady_clock;
    tvspeech::DeepFilter filter;
    std::atomic<bool> cancel{false};
    std::ifstream wav("Speech/Diagnostics/es-simple.wav", std::ios::binary);
    wav.seekg(44);
    std::vector<int16_t> pcm(4 * 16000 + 37);
    assert(wav.read(reinterpret_cast<char *>(pcm.data()), pcm.size() * 2));
    std::vector<float> x, y, replay;
    for (auto value : pcm) x.push_back(value / 32768.f);
    auto run = [&](std::vector<float> &out, Clock::time_point limit) {
        return filter.enhance(x.data(), static_cast<int>(x.size()), out, limit, cancel);
    };
    assert(!run(y, Clock::time_point::max()));
    assert(filter.prepare(true));
    assert(!run(y, Clock::now()));
    cancel.store(true);
    assert(!run(y, Clock::time_point::max()));
    cancel.store(false);
    const auto start = Clock::now();
    assert(run(y, Clock::time_point::max()));
    const auto elapsed = std::chrono::duration_cast<std::chrono::milliseconds>(Clock::now() - start);
    assert(y.size() == x.size());
    // Compare against input around zero and both uncompensated 30 ms offsets.
    double best = -1;
    int lag = 0;
    for (int i = -512; i <= 512; ++i) {
        double dot = 0, xx = 0, yy = 0;
        for (int j = 512; j < static_cast<int>(x.size()) - 512; j += 4) {
            dot += x[j] * y[j + i];
            xx += x[j] * x[j];
            yy += y[j + i] * y[j + i];
        }
        const double similarity = dot / std::sqrt(xx * yy);
        if (similarity > best) { best = similarity; lag = i; }
    }
    std::printf("samples=%zu lag=%d corr=%.4f wall_ms=%lld\n",
                x.size(), lag, best, static_cast<long long>(elapsed.count()));
    assert(std::abs(lag) <= 2 && best > .60);
    assert(run(replay, Clock::time_point::max()));
    assert(y == replay);
    std::fill(x.begin(), x.end(), 0.f);
    assert(run(y, Clock::time_point::max()));
    for (float v : y) assert(std::abs(v) < 1e-6f);
}
