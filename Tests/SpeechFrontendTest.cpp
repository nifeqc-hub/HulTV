// Host regression. Link with Speech/Recognizer.cpp and whisper.cpp.
// Arguments: Silero VAD path and directory of the 16 kHz mono s16 fixtures.
#include "../Speech/Recognizer.h"
#include <algorithm>
#include <cassert>
#include <fstream>
#include <iostream>
#include <string>
#include <vector>

static std::vector<int16_t> fixture(const std::string &path) {
    std::ifstream file(path, std::ios::binary | std::ios::ate);
    assert(file && file.tellg() > 0 && file.tellg() % 2 == 0);
    auto bytes = file.tellg();
    std::vector<int16_t> data(bytes / 2);
    file.seekg(0);
    file.read(reinterpret_cast<char *>(data.data()), bytes);
    assert(file);
    data.resize((data.size() + 319) / 320 * 320 + 16000);
    return data;
}

static std::vector<int64_t> replay(TVSpeech *s, const std::vector<int16_t> &pcm, int64_t base) {
    std::vector<int64_t> times;
    for (size_t i = 0; i < pcm.size(); i += 320) {
        const auto pts = base + static_cast<int64_t>(i / 320) * 20000;
        int64_t span[4]{};
        tv_speech_set_caption_context(s, std::max<int64_t>(0, pts - base - 3300000) + base, 0);
        auto text = tv_speech_push(s, pcm.data() + i, 320, 16000, 1, 0, pts, 0, span);
        int count = 0;
        auto window = tv_speech_window(s, &count);
        if (!text) { assert(!window); continue; }
        assert(span[3] == 1 && window && count > 0 && count <= 64000);
        assert(span[0] >= base && span[1] <= pts + 20000);
        assert(span[0] <= tv_speech_phrase_onset(s) && tv_speech_phrase_onset(s) < span[1]);
        assert(span[1] - span[0] == count * 1000000LL / 16000);
        assert(times.empty() || times.back() <= span[0] - base);
        times.push_back(span[0] - base);
        times.push_back(span[1] - base);
    }
    return times;
}

int main(int argc, char **argv) {
    if (argc != 3 && argc != 4) return 2;
    if (argc == 4) for (bool immediate : {false, true}) {
        auto data = fixture(std::string(argv[2]) + "/en-dialogue.s16");
        auto *s = tv_speech_frontend("en", 1);
        assert(s && tv_speech_load_vad_file(s, argv[1]));
        tv_speech_set_external(s, 1);
        tv_speech_set_preroll(s, 3300);
        int64_t span[4]{}, failed = -1;
        bool retried = false;
        for (size_t i = 0; i < data.size(); i += 320) {
            TVSpeechTiming timing{};
            auto text = tv_speech_push_traced(s, data.data() + i, 320, 16000, 1, 0, i * 1000000LL / 16000, 0, span, &timing);
            if (failed >= 0) {
                assert(timing.window_start_us == failed && timing.inference_us > 0);
                std::cout << "retry start=" << failed << " cost_us=" << timing.inference_us
                          << " emitted=" << (text != nullptr) << std::endl;
                retried = true;
                break;
            }
            if (!text) continue;
            failed = span[0];
            const auto originalEnd = span[1];
            assert(!tv_speech_retry_prepared(s, span));
            assert(tv_speech_load_file(s, argv[3], 2));
            tv_speech_set_external(s, 0);
            if (immediate) {
                // No next packet is needed, including at end of file. One
                // failed external cut can trigger at most one local pass.
                assert(!tv_speech_retry_prepared(s, nullptr));
                text = tv_speech_retry_prepared(s, span);
                assert(tv_speech_attempts(s) == 1);
                const bool emitted = text != nullptr;
                while (text) {
                    assert(*text && span[3] == 1 && span[0] >= failed && span[1] <= originalEnd);
                    assert(span[0] < span[1]);
                    text = tv_speech_pop_ready(s, span);
                }
                assert(!tv_speech_retry_prepared(s, span));
                assert(!tv_speech_retry_prepared(s, span));
                std::cout << "immediate retry start=" << failed << " emitted=" << emitted << std::endl;
                retried = true;
                // The next real packet must not retry or replay that cut.
                assert(i + 640 <= data.size());
                text = tv_speech_push_traced(s, data.data() + i + 320, 320, 16000, 1, 0,
                    (i + 320) * 1000000LL / 16000, 0, span, &timing);
                assert(!text && timing.inference_us == 0 && tv_speech_attempts(s) == 0);
                break;
            }
        }
        tv_speech_close(s);
        assert(retried);
    }
    for (auto name : {"zh-dialogue", "ja-dialogue", "en-dialogue", "es-dialogue", "en-noise", "en-silence"}) {
        auto audio = fixture(std::string(argv[2]) + "/" + name + ".s16");
        for (int timed : {0, 1}) {
            auto *s = tv_speech_frontend(std::string(name, 2).c_str(), timed);
            assert(s && tv_speech_load_vad_file(s, argv[1]));
            tv_speech_set_external(s, 1);
            tv_speech_set_preroll(s, timed ? 3300 : 0);
            auto times = replay(s, audio, 0);
            assert(times.empty() == (std::string(name).find("dialogue") == std::string::npos));
            // No ASR consumer for 10 seconds. The next packet must re-anchor the timeline.
            auto resumed = replay(s, audio, audio.size() * 1000000LL / 16000 + 10000000);
            assert(times == resumed);
            std::cout << name << " timed=" << timed << " windows=" << times.size() / 2 << std::endl;
            tv_speech_close(s);
        }
    }
}
