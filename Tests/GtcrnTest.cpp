// Reads bounded little-endian FP32 mono PCM on stdin, writes enhanced PCM.
#include "../Speech/Gtcrn.hpp"
#include <cassert>

int main(int argc, char **argv) {
    using Clock = std::chrono::steady_clock;
    assert(argc == 2 && !tvspeech::Gtcrn::load(nullptr));
    assert(!tvspeech::Gtcrn::load("Speech/GTCRN-LICENSE.txt"));
    auto net = tvspeech::Gtcrn::load(argv[1]);
    assert(net);
    std::vector<float> x(16000 * 12), out;
    x.resize(std::fread(x.data(), sizeof(float), x.size(), stdin));
    assert(x.size() >= 256);
    std::atomic<bool> cancel{false};
    assert(!net->enhance(x.data(), x.size(), out, Clock::now(), cancel) && out.empty());
    cancel = true;
    assert(!net->enhance(x.data(), x.size(), out, Clock::time_point::max(), cancel) && out.empty());
    cancel = false;
    auto begin = Clock::now();
    assert(net->enhance(x.data(), x.size(), out, Clock::time_point::max(), cancel));
    auto elapsed = std::chrono::duration<double>(Clock::now() - begin).count();
    std::fprintf(stderr, "GTCRN %.2f ms, RTF %.4f\n", elapsed * 1000, elapsed * 16000 / x.size());
    std::vector<float> second;
    assert(net->enhance(x.data(), x.size(), second, Clock::time_point::max(), cancel));
    assert(out.size() == x.size() && second == out);
    assert(std::fwrite(out.data(), sizeof(float), out.size(), stdout) == out.size());
}
