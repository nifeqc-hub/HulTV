#!/bin/bash
set -eu
p=Tests/Android/asr
if [[ $# != 1 || $1 != whisper ]]; then
python3 - "$M" <<'PY'
from pathlib import Path
import sys
out=Path(sys.argv[1])
s=Path('Speech/Recognizer.cpp').read_text()
def part(a,b): return s[s.index(a):s.index(b,s.index(a))]
begin=part('    void begin(', '    void resetDraft()').replace('void begin(', 'void init(')
(out/'front.inc').write_text(
    '    std::string lang, text;\n    int64_t backlogUs = 0;\n'+
    part('    int rate = 0, channels', '    int64_t firstVoice')+
    part('    double noiseFloor', '    ~TVSpeech')+
    begin[:begin.index('        news.reset();')]+
    part('        rate = hz;', '        nextShortProbe = 0;')+
    part('        noiseFloor = .004 * .004;', '        lastVadProbs.clear();')+
    begin[begin.index('        // Low-pass'):]+
    part('    bool speechCandidate(', '    template<class Decode>'))
jni=Path('Speech/Android.cpp').read_text()
push=part('const char *tv_speech_push(', 'const char *tv_speech_push_traced(')
# Alternate decoders share the sample transport, not Whisper's VAD or traces.
jni=jni[jni.index('extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_close'):jni.index('extern "C" JNIEXPORT jboolean JNICALL Java_local_beck_iptv_GgufAsrClient_nativeAvailable')]
jni=jni[:jni.index('extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_SpeechCaptions_setExternal')]+jni[jni.index('static jbyteArray cueBytes('):]
(out/'push.inc').write_text(
    push[:push.index('    s->backlogUs = backlog_us;')]+ '    bool emitted = false;\n'+
    part('    for (int i=0; i<frames; ++i)', '    if (emitted && !s->external && result[3]')+
    push[push.index('    return emitted ? s->text.c_str()'):]+
    jni.replace('pushAudio(env, decision, speech,', 'tv_speech_push(speech,'))
PY
fi
build_whisper() {
    mkdir -p "$M/whisper/lib/arm64-v8a"
    # Reuse the shipping build, including its pinned attention cache fix.
    bash scripts/speech.sh android
    source scripts/ort-android.sh
    cp ".build/speech/android/ort-$onnx_version/jni/arm64-v8a/libonnxruntime.so" "$M/whisper/lib/arm64-v8a/"
    cp .build/speech/android/libspeech.so "$M/whisper/lib/arm64-v8a/"
}
if [[ $# == 0 ]]; then set -- whisper moon zip; fi
for name in "$@";do
    if [[ $name == whisper ]]; then build_whisper; continue; fi
    case $name in
        moon) flags=(-DMOON -lmoonshine) ;;
        zip)
            flags=(-lsherpa-onnx-c-api)
            # Each contrast changes exactly one parameter from the A8 baseline.
            case ${A9_VARIANT:-base} in
                base) ;;
                single) flags+=(-DZIP_THREADS=1) ;;
                tail) flags+=(-DZIP_TAIL_SECONDS=1.2) ;;
                *) exit 2 ;;
            esac
            ;;
        *) exit 2 ;;
    esac
    "$bin/aarch64-linux-android26-clang++" -std=c++17 -O2 -shared -fPIC -static-libstdc++ -Wl,--no-undefined,-z,max-page-size=16384,--exclude-libs,ALL -I"$M" "$p/stream.cpp" -L"$M/$name" "${flags[@]}" -llog -o "$M/$name/libspeech.so"
    "$bin/llvm-strip" --strip-unneeded "$M/$name/libspeech.so"
done
