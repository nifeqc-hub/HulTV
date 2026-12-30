#pragma once

#ifdef TVS_DEEPFILTER
#include "DeepFilter/DeepFilter.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <future>
#include <memory>
#include <vector>

namespace tvspeech {

// Each recognizer owns its recurrent state. Initialization can overlap audio
// collection. A cold model never blocks the decoder waiting for compilation.
class DeepFilter {
    using Clock = std::chrono::steady_clock;
    using Handle = std::unique_ptr<void, decltype(&tv_df_destroy)>;
    std::future<Handle> pending;
    Handle handle{nullptr, tv_df_destroy};

    // Both conversions use the same centered low-pass FIR. 48 kHz is the
    // network's clock; timestamps, Whisper and Silero stay on the 16 kHz grid.
    static constexpr int radius = 48;
    static constexpr int frame = 480, delay = 3 * frame;
    using Kernel = std::array<float, 2 * radius + 1>;
    static const Kernel &filter() {
        static const Kernel coeff = [] {
            Kernel h{};
            constexpr double pi = 3.141592653589793, cutoff = 7500. / 48000.;
            double gain = 0;
            for (int k = -radius; k <= radius; ++k) {
                const double a = pi * k / radius;
                const double weight = .42 + .5 * std::cos(a) + .08 * std::cos(2 * a);
                const double sinc = k ? std::sin(2 * pi * cutoff * k) / (pi * k) : 2 * cutoff;
                h[k + radius] = static_cast<float>(weight * sinc);
                gain += h[k + radius];
            }
            for (float &v : h) v /= gain;
            return h;
        }();
        return coeff;
    }

public:
    bool prepare(bool wait = false) {
        if (handle) return true;
        try {
            if (!pending.valid())
                pending = std::async(std::launch::async, [] { return Handle(tv_df_create(), tv_df_destroy); });
            return !wait || ready(true);
        } catch (...) { return false; }
    }
    bool ready(bool wait = false) {
        if (handle) return true;
        if (!pending.valid() || (!wait && pending.wait_for(std::chrono::milliseconds(0)) != std::future_status::ready))
            return false;
        try { handle = pending.get(); } catch (...) { return false; }
        return handle != nullptr;
    }

    bool enhance(const float *input, int n, std::vector<float> &output, Clock::time_point deadline,
                 const std::atomic<bool> &cancelled) {
        const auto expired = [&] { return cancelled.load(std::memory_order_relaxed) || Clock::now() >= deadline; };
        if (!input || n <= 0 || n > 16 * 16000 || expired() || !ready() || !tv_df_reset(handle.get()))
            return false;
        const auto &h = filter();
        constexpr int guard = radius / 3;
        std::vector<float> source(n + 2 * guard + 160, 0.f);
        std::copy_n(input, n, source.begin() + guard);
        const int end = (n * 3 + radius + delay + frame - 1) / frame * frame;
        std::vector<float> filtered(end + radius, 0.f);
        for (int base = 0; base < end; base += frame) {
            if (expired()) return false;
            std::array<float, frame> up{};
            for (int i = 0; i < frame && base + i < n * 3 + radius; ++i) {
                const int pos = base + i;
                const int phase = pos % 3;
                const float *x = source.data() + pos / 3 + 2 * guard;
                float acc = 0;
                for (int t = phase; t <= 2 * radius; t += 3) acc += x[-(t / 3)] * h[t];
                up[i] = acc * 3;
            }
            if (!tv_df_frame(handle.get(), up.data(), filtered.data() + radius + base)) return false;
        }
        output.resize(n);
        for (int i = 0; i < n; ++i) {
            if ((i & 2047) == 0 && expired()) return false;
            float acc = 0;
            const auto *x = filtered.data() + delay + i * 3;
            for (int t = 0; t <= 2 * radius; ++t) acc += x[t] * h[t];
            if (!std::isfinite(acc)) return false;
            output[i] = acc;
        }
        return !expired();
    }
};

} // namespace tvspeech
#endif
