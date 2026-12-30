#pragma once

// DNS3 streaming GTCRN, fixed-shape FP32 inference for the two TV targets.
// Adapted from Xiaobin-Rong/gtcrn (MIT, see GTCRN-LICENSE.txt). Shapes and
// weight ordering correspond to scripts/gtcrn_weights.py, not arbitrary ONNX.
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <cmath>
#include <complex>
#include <cstdio>
#include <cstring>
#include <cstdint>
#include <memory>
#include <vector>

namespace tvspeech {
class Gtcrn {
    using Clock = std::chrono::steady_clock;
    using Complex = std::complex<float>;
    template<int I, int O>
    struct Dense {
        float weight[I][O], bias[O];
        void run(const float *input, float *output) const {
            std::copy_n(bias, O, output);
            accumulate(weight, input, output);
        }
    };
    template<int I, int O>
    static void accumulate(const float (&weight)[I][O], const float *input, float *output) {
        for (int i = 0; i < I; ++i)
            for (int j = 0; j < O; ++j) output[j] += input[i] * weight[i][j];
    }
    static float sigmoid(float x) { return 1.f / (1.f + std::exp(-x)); }
    static float prelu(float x, float slope) { return x < 0 ? x * slope : x; }

    // All gates use ONNX order (update, reset, candidate), linear_before_reset.
    template<int H>
    struct Gru {
        float w[8][3 * H], r[H][3 * H], bias[6 * H];
        void step(const float *x, float *h) const {
            float a[3 * H], b[3 * H];
            std::copy_n(bias, 3 * H, a);
            std::copy_n(bias + 3 * H, 3 * H, b);
            accumulate(w, x, a);
            accumulate(r, h, b);
            for (int i = 0; i < H; ++i) {
                const float z = sigmoid(a[i] + b[i]);
                const float reset = sigmoid(a[i + H] + b[i + H]);
                const float next = std::tanh(a[i + 2 * H] + reset * b[i + 2 * H]);
                h[i] = (1.f - z) * next + z * h[i];
            }
        }
    };

    using Band = std::array<float, 16>;
    using Map = std::array<Band, 33>;
    struct Temporal {
        Dense<24, 16> point;
        float slope, depth[3][3][16], bias[16], depthSlope;
        Dense<16, 8> reduce;
        Gru<16> attention;
        Dense<16, 8> gain;
    };
    struct Projection {
        Dense<16, 16> linear;
        Map scale, offset;
        void residual(const Map &input, Map &out) const {
            Map y;
            float mean = 0, var = 0;
            for (int f = 0; f < 33; ++f) {
                linear.run(input[f].data(), y[f].data());
                for (float v : y[f]) mean += v;
            }
            mean /= 528;
            for (const auto &row : y)
                for (float v : row) var += (v - mean) * (v - mean);
            const float norm = 1.f / std::sqrt(var / 528 + 1e-8f);
            for (int f = 0; f < 33; ++f)
                for (int c = 0; c < 16; ++c)
                    out[f][c] += (y[f][c] - mean) * norm * scale[f][c] + offset[f][c];
        }
    };
    struct Dual {
        Gru<4> intra[2][2];
        Projection spatial;
        Gru<8> inter[2];
        Projection temporal;

        void run(Map &x, Map &history) const {
            Map y;
            for (int group = 0; group < 2; ++group) {
                for (int dir = 0; dir < 2; ++dir) {
                    float h[4]{};
                    for (int n = 0; n < 33; ++n) {
                        const int f = dir ? 32 - n : n;
                        intra[group][dir].step(x[f].data() + 8 * group, h);
                        std::copy_n(h, 4, y[f].data() + 8 * group + 4 * dir);
                    }
                }
            }
            spatial.residual(y, x);
            for (int f = 0; f < 33; ++f)
                for (int g = 0; g < 2; ++g)
                    inter[g].step(x[f].data() + 8 * g, history[f].data() + 8 * g);
            temporal.residual(history, x);
        }
    };
    struct Weights {
        float erb[192][64];
        float down1[5][9][16], b1[16], a1;
        float down2[2][5][8][8], b2[16], a2;
        Temporal encoder[3];
        Dual dual[2];
        Temporal decoder[3];
        float up1[2][5][8][8], b3[16], a3;
        float up2[5][16][2], b4[2];
    };
    static_assert(sizeof(Weights) == 141508);
    struct State {
        Map conv[2][16]{}, dual[2]{};
        Band attention[2][3]{};
        int frame = 0;
    };
    Weights w;
    Complex twiddle[256];
    float taper[512];

    // Rearrange the three neighboring subbands in channel-major order.
    template<int N, typename Rows>
    static void unfold(const Rows &x, int rows, int f, float *y) {
        for (int i = 0; i < N; ++i) {
            y[i * 3] = f ? x[f - 1][i] : 0;
            y[i * 3 + 1] = x[f][i];
            y[i * 3 + 2] = f + 1 < rows ? x[f + 1][i] : 0;
        }
    }

    static void temporal(const Temporal &t, Map &x, State &state, int side, int block) {
        const int index = side ? 2 - block : block;
        constexpr int delays[]{1, 2, 5}, starts[]{0, 2, 6};
        const int delay = delays[index];
        auto *ring = state.conv[side] + starts[index];
        Map current;
        for (int f = 0; f < 33; ++f) {
            float neighbors[24];
            unfold<8>(x, 33, f, neighbors);
            t.point.run(neighbors, current[f].data());
            for (auto &v : current[f]) v = prelu(v, t.slope);
        }
        const int slot = state.frame % (delay * 2);
        const Map *frames[] = {&ring[slot], &ring[(slot + delay) % (2 * delay)], &current};
        float reduced[33][8], power[8]{};
        for (int f = 0; f < 33; ++f) {
            float row[16];
            std::copy_n(t.bias, 16, row);
            for (int j = 0; j < 3; ++j)
                for (int k = 0; k < 3; ++k) {
                    int freq = f + k - 1;
                    if (freq < 0 || freq >= 33) continue;
                    const auto &v = (*frames[j])[freq];
                    for (int c = 0; c < 16; ++c) row[c] += t.depth[j][k][c] * v[c];
                }
            for (float &v : row) v = prelu(v, t.depthSlope);
            t.reduce.run(row, reduced[f]);
            for (int c = 0; c < 8; ++c) power[c] += reduced[f][c] * reduced[f][c];
        }
        ring[slot] = current;
        for (float &v : power) v /= 33;
        auto &hidden = state.attention[side][block];
        t.attention.step(power, hidden.data());
        float gain[8];
        t.gain.run(hidden.data(), gain);
        for (float &v : gain) v = sigmoid(v);
        for (int f = 0; f < 33; ++f)
            for (int c = 0; c < 8; ++c) {
                x[f][2 * c] = reduced[f][c] * gain[c];
                x[f][2 * c + 1] = x[f][8 + c];
            }
    }

    void spectrum(Complex *bins, State &state) const {
        float bands[129][3]{}, neighbors[129][9];
        for (int i = 0; i < 257; ++i) {
            const float values[] = {std::sqrt(std::norm(bins[i]) + 1e-12f), bins[i].real(), bins[i].imag()};
            if (i < 65) std::copy_n(values, 3, bands[i]);
            else for (int j = 0; j < 64; ++j) {
                const float mix = w.erb[i - 65][j];
                if (mix) for (int c = 0; c < 3; ++c) bands[65 + j][c] += values[c] * mix;
            }
        }
        for (int f = 0; f < 129; ++f) unfold<3>(bands, 129, f, neighbors[f]);
        float wide[65][16];
        for (int f = 0; f < 65; ++f) {
            std::copy_n(w.b1, 16, wide[f]);
            for (int k = 0; k < 5; ++k) {
                const int n = f * 2 + k - 2;
                if (n >= 0 && n < 129) accumulate(w.down1[k], neighbors[n], wide[f]);
            }
            for (auto &v : wide[f]) v = prelu(v, w.a1);
        }
        Map x, skip[4];
        for (int f = 0; f < 33; ++f) {
            std::copy_n(w.b2, 16, x[f].data());
            for (int k = 0; k < 5; ++k) {
                const int n = f * 2 + k - 2;
                if (n < 0 || n >= 65) continue;
                for (int g = 0; g < 2; ++g)
                    accumulate(w.down2[g][k], wide[n] + 8 * g, x[f].data() + 8 * g);
            }
            for (auto &v : x[f]) v = prelu(v, w.a2);
        }
        skip[0] = x;
        for (int i = 0; i < 3; ++i) {
            temporal(w.encoder[i], x, state, 0, i);
            skip[1 + i] = x;
        }
        for (int i = 0; i < 2; ++i) w.dual[i].run(x, state.dual[i]);
        for (int i = 0; i < 4; ++i) {
            for (int f = 0; f < 33; ++f)
                for (int c = 0; c < 16; ++c) x[f][c] += skip[3 - i][f][c];
            if (i < 3) temporal(w.decoder[i], x, state, 1, i);
        }

        float mask[129][2];
        for (auto &row : mask) std::copy_n(w.b4, 2, row);
        for (int f = 0; f < 65; ++f) {
            float row[16];
            std::copy_n(w.b3, 16, row);
            for (int k = f % 2; k < 5; k += 2) {
                const int n = (f + 2 - k) / 2;
                if (n < 0 || n >= 33) continue;
                for (int g = 0; g < 2; ++g)
                    accumulate(w.up1[g][k], x[n].data() + 8 * g, row + 8 * g);
            }
            for (int c = 0; c < 16; ++c) row[c] = prelu(row[c], w.a3) + wide[f][c];
            for (int k = 0; k < 5; ++k) {
                const int n = 2 * f + k - 2;
                if (n >= 0 && n < 129) accumulate(w.up2[k], row, mask[n]);
            }
        }
        for (auto &row : mask) for (float &v : row) v = std::tanh(v);
        for (int i = 0; i < 257; ++i) {
            Complex ratio{};
            if (i < 65) ratio = {mask[i][0], mask[i][1]};
            else for (int j = 0; j < 64; ++j) {
                const float gain = w.erb[i - 65][j];
                if (gain) ratio += gain * Complex(mask[j + 65][0], mask[j + 65][1]);
            }
            bins[i] *= ratio;
        }
        ++state.frame;
    }

    void fft(Complex *x, bool inverse) const {
        for (int i = 1, j = 0; i < 512; ++i) {
            int bit = 256;
            while (j & bit) { j ^= bit; bit >>= 1; }
            j ^= bit;
            if (i < j) std::swap(x[i], x[j]);
        }
        for (int step = 1; step < 512; step *= 2)
            for (int base = 0; base < 512; base += step * 2)
                for (int k = 0; k < step; ++k) {
                    const auto a = x[base + k], t = twiddle[k * (256 / step)];
                    const auto b = x[base + k + step] * (inverse ? std::conj(t) : t);
                    x[base + k] = a + b;
                    x[base + k + step] = a - b;
                }
    }

public:
    static std::unique_ptr<Gtcrn> load(const char *path) {
        if (!path) return {};
        std::unique_ptr<std::FILE, decltype(&std::fclose)> file(std::fopen(path, "rb"), std::fclose);
        std::vector<unsigned char> data(sizeof(Weights) + 8);
        if (!file || std::fread(data.data(), 1, data.size(), file.get()) != data.size() ||
            std::fgetc(file.get()) != EOF) return {};
        return load(data.data(), data.size());
    }

    static std::unique_ptr<Gtcrn> load(const void *data, size_t size) {
        if (!data || size != sizeof(Weights) + 8 || std::memcmp(data, "GTCRN01", 8)) return {};
        auto net = std::make_unique<Gtcrn>();
        std::memcpy(&net->w, static_cast<const unsigned char *>(data) + 8, sizeof(Weights));
        // Catch stale or truncated assets even when the layout did not change.
        uint32_t checksum = 2166136261u;
        auto bytes = reinterpret_cast<const unsigned char *>(&net->w);
        for (size_t i = 0; i < sizeof(Weights); ++i) checksum = (checksum ^ bytes[i]) * 16777619u;
        if (checksum != 0x10ae42adu) return {};
        constexpr double pi = 3.14159265358979323846;
        for (int i = 0; i < 512; ++i) {
            net->taper[i] = static_cast<float>(std::sin(pi * i / 512));
            if (i < 256) net->twiddle[i] = std::polar(1.f, static_cast<float>(-pi * i / 256));
        }
        return net;
    }

    // One isolated window, one local recurrent state. Center padding plus
    // square-root Hann overlap-add keeps the original sample origin and tail.
    bool enhance(const float *pcm, int count, std::vector<float> &out, Clock::time_point until,
                 const std::atomic<bool> &cancelled) const {
        out.clear();
        if (!pcm || count < 256 || count > 16000 * 12 || cancelled.load() || Clock::now() >= until)
            return false;
        auto state = std::make_unique<State>();
        std::vector<float> audio(count, 0.f);
        Complex bins[512];
        for (int start = -256; start < count; start += 256) {
            if (cancelled.load(std::memory_order_relaxed) || Clock::now() >= until) return false;
            for (int i = 0; i < 512; ++i) {
                const int pos = start + i;
                bins[i] = pos >= 0 && pos < count ? pcm[pos] * taper[i] : 0.f;
            }
            fft(bins, false);
            spectrum(bins, *state);
            for (int i = 1; i < 256; ++i) bins[512 - i] = std::conj(bins[i]);
            fft(bins, true);
            for (int i = std::max(0, -start); i < std::min(512, count - start); ++i)
                audio[start + i] += bins[i].real() * (taper[i] / 512);
        }
        if (Clock::now() >= until || cancelled.load()) return false;
        for (float v : audio) if (!std::isfinite(v)) return false;
        out.swap(audio);
        return true;
    }
};
} // namespace tvspeech
