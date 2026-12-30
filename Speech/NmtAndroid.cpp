#include "NmtSession.hpp"
#include <jni.h>

namespace {
std::string read_bytes(JNIEnv *env, jbyteArray array) {
    if (!array) return {};
    const jsize size = env->GetArrayLength(array);
    std::string value(static_cast<size_t>(size), '\0');
    if (size > 0) env->GetByteArrayRegion(array, 0, size, reinterpret_cast<jbyte *>(value.data()));
    return value;
}
}

extern "C" JNIEXPORT jlong JNICALL Java_local_beck_iptv_NmtTranslator_create(
        JNIEnv *env, jclass, jbyteArray modelDir, jbyteArray sourceSp, jbyteArray targetSp, jint family) {
    if (!modelDir || !sourceSp || family < 0 || family > 2) return 0;
    try {
        const auto dir = read_bytes(env, modelDir);
        const auto source = read_bytes(env, sourceSp);
        const auto target = read_bytes(env, targetSp);
        return reinterpret_cast<jlong>(
            new NmtSession(dir.c_str(), source.c_str(), target.c_str(), static_cast<NmtFamily>(family)));
    } catch (...) {
        return 0;
    }
}

extern "C" JNIEXPORT jbyteArray JNICALL Java_local_beck_iptv_NmtTranslator_translateNative(
        JNIEnv *env, jclass, jlong ptr, jbyteArray text, jbyteArray source, jbyteArray target) {
    if (!ptr || !text) return nullptr;
    try {
        const auto output = reinterpret_cast<NmtSession *>(ptr)->translate(
            read_bytes(env, text), read_bytes(env, source), read_bytes(env, target));
        if (output.empty()) return nullptr;
        const auto size = static_cast<jsize>(output.size());
        jbyteArray result = env->NewByteArray(size);
        if (result) env->SetByteArrayRegion(result, 0, size, reinterpret_cast<const jbyte *>(output.data()));
        return result;
    } catch (...) {
        return nullptr;
    }
}

extern "C" JNIEXPORT void JNICALL Java_local_beck_iptv_NmtTranslator_destroy(JNIEnv *, jclass, jlong ptr) {
    delete reinterpret_cast<NmtSession *>(ptr);
}
