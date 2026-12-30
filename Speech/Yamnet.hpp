#pragma once

#include <onnxruntime_cxx_api.h>
#include <algorithm>
#include <array>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <memory>
#include <mutex>
#include <thread>
#include <vector>

namespace tvspeech {

// YAMNet v1 uses 96 log-mel frames (25 ms analysis, 10 ms stride) per
// prediction. Spread the minimum number of full patches evenly over the
// window, instead of evaluating every 480 ms on a constrained CPU. A
// window shorter than one patch is padded by the model itself.
struct YamnetEvents {
    using Levels = std::array<float, 4>;
    static constexpr int patch = 15600, classes = 521;
    static int frames(int n) { return (n + patch - 1) / patch; }
    static int offset(int n, int i) { return n <= patch ? 0 : i * (n - patch) / (frames(n) - 1); }

    // AudioSet indices from yamnet_class_map.csv of the pinned ONNX model.
    // Chatter and crowd babble are ambiguous. Neither can veto a phrase.
    static Levels group(const float *row) {
        return {
            std::max({row[0], row[1], row[2], row[3], row[5], row[6], row[9], row[10], row[12]}),
            *std::max_element(row + 132, row + 277), // music and instruments
            *std::max_element(row + 24, row + 33),   // singing, choir, rap, humming
            std::max({row[13], row[58], row[61], row[62], row[64],
                      row[281], row[337], row[390], row[421], row[426]})
        };
    }

    // Match the Apple contract. A speech peak anywhere protects the window.
    // A non-speech veto requires positive evidence in every active patch.
    static bool aggregate(const std::vector<float> &audio, const float *rows,
                          int64_t count, Levels &result) {
        const int n = static_cast<int>(audio.size());
        if (!rows || n <= 0 || count != frames(n)) return false;
        Levels peaks{};
        bool active = false, allNonSpeech = true;
        for (int i = 0; i < count; ++i) {
            const auto *row = rows + i * classes;
            // ORT's vectorized sigmoid can round a saturation value just
            // below zero on ARM. Reject malformed results, allow FP error.
            if (!std::all_of(row, row + classes, [](float v) { return v >= -1e-6f && v <= 1.000001f; }))
                return false;
            const auto frame = group(row);
            peaks[0] = std::max(peaks[0], frame[0]);
            const int start = offset(n, i), end = std::min(n, start + patch);
            double energy = 0;
            for (int j = start; j < end; ++j) energy += audio[j] * audio[j];
            if (energy <= (end - start) * .0025 * .0025) continue;
            active = true;
            for (int k = 1; k < 4; ++k) peaks[k] = std::max(peaks[k], frame[k]);
            if (std::max({frame[1], frame[2], frame[3]}) < .85f) allNonSpeech = false;
        }
        if (!active || (peaks[0] < .15f && !allNonSpeech)) return false;
        for (float &p : peaks) p = std::clamp(p, 0.f, 1.f);
        result = peaks;
        return true;
    }
};

// One session and one in-flight window. The recognizer never waits for a
// previous inference to drain and a late reply cannot affect a later window.
class Yamnet {
    using Clock = std::chrono::steady_clock;
    struct Job {
        std::vector<float> audio;
        Ort::RunOptions options;
        Clock::time_point deadline;
        YamnetEvents::Levels levels{};
        bool done = false, valid = false;

        Job(const float *pcm, int count, Clock::time_point limit)
            : audio(pcm, pcm + count), deadline(limit) {}

        void cancel() noexcept {
            // SetTerminate is safe during Run. The wait deadline still
            // applies if a kernel cannot be interrupted immediately.
            try { options.SetTerminate(); } catch (...) {}
        }
    };

    Ort::Env env{nullptr};
    Ort::Session session{nullptr};
    std::mutex mutex;
    std::condition_variable changed;
    std::shared_ptr<Job> active;
    bool stopping = false;
    std::thread worker;

    bool infer(Job &job) {
        const int n = static_cast<int>(job.audio.size());
        const int count = YamnetEvents::frames(n);
        const int64_t length = std::min(n, YamnetEvents::patch);
        std::vector<float> rows(count * YamnetEvents::classes);
        auto info = Ort::MemoryInfo::CreateCpu(OrtArenaAllocator, OrtMemTypeDefault);
        const char *inputName = "waveform", *outputName = "output_0";
        constexpr int64_t shape[]{1, YamnetEvents::classes};
        for (int i = 0; i < count; ++i) {
            if (Clock::now() >= job.deadline) return false;
            auto input = Ort::Value::CreateTensor<float>(
                info, job.audio.data() + YamnetEvents::offset(n, i), length, &length, 1);
            auto output = Ort::Value::CreateTensor<float>(
                info, rows.data() + i * YamnetEvents::classes, YamnetEvents::classes, shape, 2);
            session.Run(job.options, &inputName, &input, 1, &outputName, &output, 1);
        }
        return Clock::now() < job.deadline &&
               YamnetEvents::aggregate(job.audio, rows.data(), count, job.levels);
    }

    void run() {
        std::unique_lock<std::mutex> lock(mutex);
        for (;;) {
            changed.wait(lock, [&] { return stopping || active; });
            if (stopping) return;
            auto job = active;
            lock.unlock();
            bool valid = false;
            try { valid = infer(*job); } catch (...) {}
            lock.lock();
            job->valid = valid;
            job->done = true;
            active.reset();
            changed.notify_all();
        }
    }

public:
    // Load once before installing the callback. ORT owns its parsed graph
    // after this call, so the caller can close the Android asset immediately.
    bool load(const void *data, size_t size) noexcept {
        if (!data || !size || worker.joinable()) return false;
        try {
            env = Ort::Env(ORT_LOGGING_LEVEL_WARNING, "yamnet");
            Ort::SessionOptions options;
            options.SetIntraOpNumThreads(1).SetInterOpNumThreads(1);
            session = Ort::Session(env, data, size, options);
            worker = std::thread(&Yamnet::run, this);
            return true;
        } catch (...) {
            session = Ort::Session(nullptr);
            env = Ort::Env(nullptr);
            return false;
        }
    }

    bool classify(const float *pcm, int count, int timeoutMs, float *scores) noexcept {
        if (!pcm || !scores || count < 6400 || count > 8 * 16000 || timeoutMs <= 0) return false;
        const auto deadline = Clock::now() + std::chrono::milliseconds(timeoutMs);
        try {
            std::unique_lock<std::mutex> lock(mutex);
            if (!worker.joinable() || active || stopping) return false;
            auto job = std::make_shared<Job>(pcm, count, deadline);
            active = job;
            changed.notify_all();
            if (!changed.wait_until(lock, deadline, [&] { return job->done; })) {
                job->cancel();
                return false;
            }
            if (!job->valid || Clock::now() >= deadline) return false;
            std::copy(job->levels.begin(), job->levels.end(), scores);
            return true;
        } catch (...) {
            return false;
        }
    }

    ~Yamnet() {
        if (!worker.joinable()) return;
        {
            std::lock_guard<std::mutex> lock(mutex);
            stopping = true;
            if (active) active->cancel();
            changed.notify_all();
        }
        worker.join();
    }
};

} // namespace tvspeech
